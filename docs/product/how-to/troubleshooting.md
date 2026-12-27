# Troubleshooting

This guide maps the symptoms you'll see in the wild to their fixes. If your symptom isn't here, the audit log at `/_/admin/diagnostics/audit` and the structured logs (`tracing`) almost always show the real error. See [How to trace and audit requests](trace-requests.md).

## Client gets 403 AccessDenied

**Check the audit log first.** `/_/admin/diagnostics/audit` shows every IAM denial with the user, action, bucket, and path. The most common causes:

1. **Wrong prefix.** The user has `Allow read on releases/public/*` but tried `releases/private/foo.zip`. Prefix ABAC is exact, so a trailing `/` matters.
2. **User disabled.** Open **Access → Users** (`/_/admin/access/users`), select the user, and check that its **Enabled** switch is on.
3. **Deny rule wins.** Any matching Deny rule in the user's permissions (or any group they're in) wins over an Allow. Search the permissions of the user and of its groups.
4. **`iam_mode: declarative`**, and you try to mutate IAM through the admin API. This is expected behaviour: the API returns `403 { "error": "iam_declarative" }`. Edit the YAML and apply the document.
5. **Stale `${username}` template.** A permission resource written as `${username}` instead of `${iam:username}` is not substituted, so it matches nothing and the user is denied. Fix the template; the save-time config advisories flag this.

If the audit log is **empty** and you still see 403, the denial is in SigV4 verification, not IAM:

- Check `/_/metrics` for `deltaglider_auth_failures_total{reason="signature_rejected"}`.
- Is the client's system clock within `DGP_CLOCK_SKEW_SECONDS` (default 900 s) of the server? Look for `RequestTimeTooSkewed` in the client error.
- Is the access key typo'd? The proxy returns a generic AccessDenied, so the answer does not reveal whether the key exists.

## Intermittent 403s / one client locks out everyone

Symptom: requests succeed most of the time but fail intermittently, and the failures cluster. When one client is busy, *other* clients start to fail too. This is a rate-limit lockout from a shared rate-limit bucket, not an auth problem.

Cause: the proxy is behind a reverse proxy (Coolify, Traefik, nginx, ALB) but `DGP_TRUST_PROXY_HEADERS` is `false`, so every request looks like it comes from the proxy's IP. All clients share one rate-limit bucket; one client that keeps sending a wrong secret exhausts it, and the rest get throttled. The successful requests of the other clients do not clear the bucket.

Tells:
- Throttling returns `503 SlowDown`, but a client retry that re-sends auth can show up as `403`.
- The auth and lockout log lines include `bucket_key=` and `trust_proxy=`. If `bucket_key` is your reverse proxy's IP for unrelated clients, this is the cause.
- The save-time config advisories flag the rate-limit-on + trust-off combination.

Fix: set `DGP_TRUST_PROXY_HEADERS=true` and `DGP_TRUSTED_PROXY_CIDRS` to the reverse proxy's network (only behind a trusted proxy that injects `X-Forwarded-For`/`X-Real-IP`). See [Rate limits](../reference/rate-limits.md#ip-extraction).

## Admin login fails with the right password

The bootstrap password verification uses bcrypt. Usually one of:

1. **Stale `DGP_BOOTSTRAP_PASSWORD_HASH`.** When this variable is set, it sets the admin password at every start, so a password that you changed in the admin UI is replaced by the hash in the environment on the next restart. Put the hash of the current password in the variable, or remove the variable. The password hash does not encrypt the config DB, so a wrong hash never locks the database.

2. **Rate limiter lockout.** The limit is 100 failed attempts per IP in a 5-minute window, followed by a 10-minute lockout, and 10 failed logins per account in one hour lock that account for one hour. During a lockout, the right password is refused too. The sign-in form says "Too many sign-in attempts. Try again in N min.", and the admin API answers `429` with a `Retry-After` header. The counter is `deltaglider_auth_failures_total` on `/_/metrics`. Wait until the lockout ends, or see [Rate limits](../reference/rate-limits.md) for the knobs.

3. **Session IP binding.** If you log in from one IP and the admin cookie ends up used from a different IP (NAT flip, VPN change), the session is rejected. Log in again. Behind a reverse proxy, the binding uses the client address that the proxy names in `X-Forwarded-For`, and only when the proxy's network is in `DGP_TRUSTED_PROXY_CIDRS`.

## Startup fails: `xattr` support missing

Log line: `Data directory does not support extended attributes`.

The filesystem backend stores object metadata as `user.dg.metadata` xattrs on the data file's inode. The proxy validates this at startup and refuses to start otherwise.

Filesystems that support xattrs: ext4, XFS, Btrfs, ZFS, APFS.
Filesystems that don't: tmpfs, FAT32, exFAT, NFS-without-acl-over-xattr mount, some overlay2 configurations.

Fix: mount `DGP_DATA_DIR` on a supporting filesystem, or switch to the S3 backend.

## The config DB is locked: `The config DB key ... does not open the config DB`

No key that the proxy has opens `deltaglider_config.db`. The proxy moves the database aside as `deltaglider_config.db.bak`, starts with an empty database, and answers every S3 request with `503` until the right key is back. Usually one of these happened:

1. `DGP_CONFIG_DB_KEY` changed, or an instance got a different value than its peers. Set the value that encrypted the database and restart.
2. The key file `deltaglider_config.db.key` was lost, for example because a volume was recreated without it. Restore the file from a backup and restart. On the next start, the proxy moves the preserved database back into place.
3. You copied a database snapshot to another instance without its key. Start that instance with the same `DGP_CONFIG_DB_KEY`, or copy the key file along with the database.

The admin GUI shows a recovery wizard while the database is locked. In Kubernetes, `/_/ready` answers `503` in this state, so the Service sends no traffic to the pod. Reach the wizard through `kubectl port-forward pod/<name> 9000:9000` (or the container port directly) and open `http://localhost:9000/_/admin`. It sends the candidate to `POST /_/api/admin/recover-db`, which tests it against the preserved database. When the key opens it, the proxy keeps the key in `deltaglider_config.db.recovery-key` (mode `0600`) and asks you to restart. At the next start the proxy moves the preserved database back into place, encrypts it with the current key and removes the file. This works also when the wrong key is still set. With `config_sync_bucket` set, the proxy keeps no key: set `DGP_CONFIG_DB_KEY` to the key that the wizard found on this instance and restart. The endpoint is public but rate-limited.

While the database is locked, the proxy can only read the empty database that it made in place of the original (the placeholder): a change of users, groups, providers or mapping rules answers `503`. When the proxy moves the database aside, it first writes a park record, `deltaglider_config.db.park`. The record holds the random salt at the start of the backup file and the salt of the placeholder file, so it ties the two files together. On a later start, the proxy moves `deltaglider_config.db.bak` back into place only when a key opens the backup and the park record shows that the live database is the placeholder of that same park. The number of users in either file does not count, so a copy of an older database never replaces a working one. Every start that does not lock removes the park record, so the record exists only while the placeholder is the locked live database. The proxy keeps the swapped-out live file as `deltaglider_config.db.discarded` (or `deltaglider_config.db.discarded-<n>`). Remove that file when the proxy works again.

A `deltaglider_config.db.bak` that no park record ties to the live database is a stray backup, for example a manual copy or a backup from an earlier incident, or the backup of a release before the park record. The proxy never uses it and never deletes it. It writes a warning to the log and the audit entry `config_db_stray_backup`, and `/_/ready` shows `"config_db_backup": "stray"`. When the live database holds IAM rows, the proxy uses it as usual. When the live database holds no IAM rows, or no key opens it, the S3 API stays locked, because that live database can be the placeholder of an older release; the wizard answers `409` in that state. To use the stray backup, stop the proxy, move `deltaglider_config.db` to another name, move `deltaglider_config.db.bak` to `deltaglider_config.db`, and start the proxy with the key that opens it. Otherwise remove the stray backup and restart.

While a `.db.bak` exists, the proxy never removes the sync merge base (`deltaglider_config.db.sync-base`), even when no key that it has opens the base. The base can be under the key of the backup. After the recovery, the start re-encrypts the base with the current key, so the next sync merge still applies the deletes that other instances made during the incident.

## Startup fails: `the bootstrap hash is still under its old name`

The proxy no longer reads the environment variable `DGP_ADMIN_PASSWORD_HASH` or the file `.deltaglider_admin_hash`. If the variable is set, or the file exists and there is no new hash, the proxy refuses to start, because it would otherwise use a different admin password without a message. Remove the old variable and set `DGP_BOOTSTRAP_PASSWORD_HASH` to the same value, or rename the file to `.deltaglider_bootstrap_hash`, and start again. A YAML file with the key `admin_password_hash` fails to load in the same way; rename the key to `advanced.bootstrap_password_hash`.

## Startup fails: `config_sync_bucket is set, but DGP_CONFIG_DB_KEY is not`

All instances that share a sync bucket share one encrypted database, so they need one key. Set `DGP_CONFIG_DB_KEY` to the same value on every instance (at least 32 characters, for example from `openssl rand -hex 32`) and restart. See [How to run multiple instances](run-multiple-instances.md).

## Startup fails: `another DeltaGlider Proxy process already uses the state directory`

The proxy takes a lock on its state directory, which is the folder of `deltaglider_config.db`, because two processes on one directory would corrupt the job state and the usage counters. A starting process that finds the lock held logs one warning and waits up to `DGP_STATE_LOCK_WAIT_SECS` (default 60 seconds) for the other process to stop. When the lock is still held after the wait, the proxy exits with this error, and the error names the directory and the lock file.

Usually one of these happened:

1. A rolling update started the new process while the old one still ran on the same volume. The error names the holder when it is known: the process id (the one inside the holder's own container, often 1), the host name (the container id in a container) and the start time. A deploy must stop the old process first. On Kubernetes, use `updateStrategy.type: Recreate` for a deployment with one shared volume (the Helm chart does), or give each replica its own volume (the operator does). With Docker Compose, run `docker compose down` before `up`, or let `up -d` recreate the container. On a platform that starts the new container before it removes the old one, the overlap must stay shorter than `DGP_STATE_LOCK_WAIT_SECS`: raise the wait, or make the platform stop the old container first.
2. The old process takes longer to stop than the wait, for example because `DGP_SHUTDOWN_TIMEOUT_SECS` is raised, or because `DGP_STATE_LOCK_WAIT_SECS` is below about 45 seconds (a stop takes up to 45 seconds). Stop the old process first, or raise `DGP_STATE_LOCK_WAIT_SECS`.
3. Two proxies point at the same directory by mistake. Give each one its own directory with `DGP_CONFIG`.

## Startup fails: the spool directory is not private

The error names `DGP_SPOOL_DIR` and says that another user owns the directory, or that other users can write to it. The spool holds plaintext upload bodies and delta files, also for buckets that the proxy encrypts, so the proxy uses only a directory that no other user can write to. It creates a new directory with mode `0700`, and it sets an existing directory that only its group can write to to `0700`. It does not change a directory that all users can write to, such as `/tmp` itself, because that would break the other users of the directory. Give `DGP_SPOOL_DIR` a directory of its own, for example `/tmp/dgp-spool` (the default) or `/data/spool`, or run `chmod 700` on the directory.

## 502 Bad Gateway / 504 Gateway Timeout on large uploads

Symptom: multipart uploads of files >50 MB fail with `502` (Traefik) or `504` (Caddy / nginx). The embedded UI shows "Upload object … failed (502): Gateway returned 502 Bad Gateway." The proxy logs show `tower_http::trace::on_response: finished processing request latency=60000 ms status=400` (latency is exactly 60 000 ms).

Cause: the default request read-timeout of a reverse proxy is 60 seconds. A 16 MB multipart part over a typical home upload link (1 to 5 MB/s, shared between concurrent parts) takes longer than that. The reverse proxy closes the upstream connection in the middle of the body. The proxy then fails to read the rest of the body, and it answers the request with a `400` error because it did not receive the whole body. The reverse proxy translates the broken upstream response into a 502 or 504 for the client.

Fix: extend the reverse-proxy read-timeout. A table of settings per reverse proxy, with examples, is in [How to serve TLS](serve-tls.md#raise-the-reverse-proxy-read-timeout--mandatory-for-large-uploads).

For Coolify users specifically:

```bash
# On the Coolify host:
sudo $EDITOR /data/coolify/proxy/docker-compose.yml
# Add to the traefik service `command:` block:
#   - '--entrypoints.https.transport.respondingTimeouts.readTimeout=30m'
#   - '--entrypoints.https.transport.respondingTimeouts.writeTimeout=30m'
sudo docker compose -f /data/coolify/proxy/docker-compose.yml up -d
```

Mitigation without operator access: the embedded uploader uploads one file at a time, so that each part gets a fair share of the upload link. For typical workloads, each part then completes within the default 60 s window. For very slow links or larger parts, you must still raise the reverse-proxy timeout.

## A refused upload shows as a connection reset behind a reverse proxy

A proxy such as Traefik can report "connection reset" instead of `403 AccessDenied` for a large upload that DeltaGlider Proxy refuses, for example a `PUT` to a `replication_target_only` bucket. The reason is that the refusal comes before the proxy reads the body, and the connection closes with the body unread.

For a request whose signature the proxy verified, the proxy now reads up to 64 MiB of the body, for at most 30 seconds, before it sends the error response. It does not read the body of an anonymous request, of a presigned request, of a request that declares more than 64 MiB, of a request with `Expect: 100-continue`, of a request that an IAM policy denies, or of a request that a request rule refuses. A client that still sees a reset in these cases must read the response before it sends the whole body, or must send `Expect: 100-continue`.

## Uploads fail with 411 MissingContentLength

The proxy reserves memory or spool space for an upload body before it reads the body, so the request must declare the length of its body. A `PutObject` request declares it in `Content-Length`, or in `x-amz-decoded-content-length` for an aws-chunked body. A request that sends its body with plain `Transfer-Encoding: chunked` declares neither, so it gets `411 MissingContentLength`, as on S3. A browser form upload must send `Content-Length` too. The AWS SDKs and the usual S3 tools always send the length, so check the client that sends the request, for example a script that streams from a pipe without a known size.

## Uploads fail with 400 EntityTooLarge that names a spool setting

The message of the error names the limit and how to raise it:

- **`DGP_SPOOL_MAX_BYTES`.** The declared size of the upload is larger than the whole spool budget, so the proxy could never hold the body in a spool file. In a bucket that the proxy encrypts, the body and its encrypted copy must fit together, so the largest upload there is about half of the budget, and the message names the encryption. The message says whether the budget is auto-derived and from what (for example `auto: 50% of 46 GiB free on /var/spool/dgp at boot`). Raise `DGP_SPOOL_MAX_BYTES`, and make sure that `DGP_SPOOL_DIR` has that much free space. With `auto`, free disk space and restart the proxy, or move `DGP_SPOOL_DIR` to a larger disk.
- **`DGP_SPOOL_RELAY_UPLOAD_MAX_BYTES`.** A multipart upload went past the spool space that one upload may hold, which is half of the effective spool budget by default. The message says whether the limit is auto-derived. Raise `DGP_SPOOL_MAX_BYTES`, or set `DGP_SPOOL_RELAY_UPLOAD_MAX_BYTES`.

A `400 EntityTooLarge` without such a name comes from `max_object_size`, or from the S3 part limit of 5 GiB for one multipart part.

## 503 SlowDown on PUT

A `503 SlowDown` comes either from the upstream S3 backend, when it throttles the proxy, or from the proxy itself. SDKs retry it. The message of the error says which limit refused the request. The proxy answers `503 SlowDown` in these cases:

1. **All delta codec slots are busy** (`all delta codec slots busy — try again later`). A PUT that needs a delta encode does not wait for a slot: it fails at once, because a waiting PUT would keep its body, in memory or in a spool file, for as long as it waits. (A delta GET waits up to 60 seconds for a slot.) Check `/_/metrics` → `deltaglider_codec_semaphore_available` (`0` = saturated) and `deltaglider_delta_encode_duration_seconds`. If the codec is saturated, raise **Codec concurrency** in the **Caches** card of **System → System** (`advanced.codec_concurrency`, or `DGP_CODEC_CONCURRENCY`). The new limit applies at once, without a restart.
2. **The spool budget is used up** (`spool budget exhausted; retry shortly`). A request that holds no spool space waits for it, up to `DGP_SPOOL_ACQUIRE_TIMEOUT_SECS` (default 120). A request that already holds spool space and needs more fails at once. Raise `DGP_SPOOL_MAX_BYTES` if this happens often.
3. **Too many multipart uploads** (`Too many concurrent multipart uploads`), limited by `DGP_MAX_MULTIPART_UPLOADS` (default 1000), or too many multipart bytes in flight (`Multipart in-flight bytes cap reached`), limited by `DGP_MAX_TOTAL_MULTIPART_BYTES`.
4. **A maintenance job gates the bucket** (see the next entry).
5. **Another instance changed the baseline of a delta prefix during the write.** This happens only with a `config_sync_bucket`.
6. **Another writer holds the object, or the copy source changed during the copy.** The message is "Another request changed or holds this object; please retry." A retry succeeds when the other request ends.

The proxy answers `503 ServiceUnavailable` (not `SlowDown`) when the cause is a condition that you must clear first, or a fault inside the proxy:

- **Uploads are paused because the disk is full** ("Uploads are paused because the server's disk is full. Retry later.", with the response header `x-deltaglider-reason: uploads-paused`). The proxy refuses new writes while the disk of the spool directory or of a filesystem backend is nearly full. The text names no path: the proxy warning `[disk] level …` (or `[disk] the spool budget …` where the spool disk size is unknown) names the directory and the free space. Free space on that disk, as the next entry describes.
- **The disk is full** ("The storage backend is out of space"). Free space on the disk of the filesystem backend or of the spool directory. The log line "disk full answered 503" names the cause.
- **The storage quota of the backend is used up** ("storage cap or quota is used up"). This is the `507`, `QuotaExceeded` or `cap_exceeded` answer of a backend such as Backblaze B2. Raise the cap or free space on the backend.
- **The delta codec timed out.** Check the load of the host and `DGP_CODEC_*_SECS`.

A `503 ServiceUnavailable` that names a backend is a different case: see [How to diagnose a backend that isn't serving](diagnose-backend-connectivity.md).

## Uploads are paused because the disk is full

The proxy measures the free space of its disks every 30 seconds ([Disk watermarks](../reference/capacity-planning.md#disk-watermarks)). When the disk of the spool directory or the disk of a filesystem backend is nearly full, the proxy refuses new uploads, so that a full disk does not break the uploads that are already running. The refused request gets `503 ServiceUnavailable` with the text "Uploads are paused because the server's disk is full. Retry later." and the header `x-deltaglider-reason: uploads-paused`. The file browser shows "Uploads are paused. The server's disk is full. Try again later." Reads and deletes still work, so you can free space while the pause lasts.

To find the full disk and free space on it:

1. Sign in to the admin UI as an administrator. While a disk is filling up or uploads are paused, every admin page shows a banner with an **Open Storage** link. Click **Open Storage**, or open **System → System** (`/_/admin/system`).
2. Read the **Storage** card at the top of the page. Its title says what is wrong, and its text names each full disk and the free space on it:
   - **The disk is filling up**: the spool disk is at level low, or a filesystem backend disk is at level high. Nothing is refused yet. Uploads pause when the disk is full.
   - **Large uploads are paused**: the spool disk is at level high or critical, or running requests reserved nearly all of the spool budget. A single upload that is not larger than `DGP_SPOOL_THRESHOLD_BYTES` (16 MiB by default) still passes, because the proxy keeps its body in memory. A new multipart upload of any size is refused, because every part goes to a spool file.
   - **Uploads are paused**: the disk of a filesystem backend is at level critical. The proxy refuses every write that stores bytes into the buckets of that backend.
3. Free space on the disk that the card names. When the disk is the spool disk, the card can clean up for you. **Remove N unfinished uploads** deletes the multipart uploads that no client touched for one hour and that have no part in flight. **Clear cached files** deletes the cached reconstructions and reference files that no request is reading. Each button shows how much space it frees, and a message tells you how much it freed. A button that has nothing to do is not shown. For any other disk, delete objects that you do not need, move the spool directory (`DGP_SPOOL_DIR`) to a larger disk, or make the disk larger.

Uploads resume by themselves. A level falls one step at each measure after the free space is 2 percentage points above the threshold of the level (`DGP_DISK_RECOVER_POINTS`), so the pause can last up to a minute after you free the space. A pause by the use of the spool budget ends as soon as the running requests release their reservations.

The same status is available to scripts at `GET /_/api/admin/storage/status` ([Admin API](../reference/admin-api.md)). A session of a user who is not an administrator gets only the largest file size and `uploads_paused`.

## A request returns 503 ServiceUnavailable that names no backend

The message of this error is "The storage backend failed while it served this request. A retry can succeed." The S3 backend answered the proxy, but it failed while it served the request: it answered with a `500`, `502` or `504` after the SDK's own retries, it answered `RequestTimeout` or `OperationAborted` (whatever the status code), or it stopped sending the body of an object. The proxy answers `503` with a `Retry-After` header, because a retry of the same request can succeed. SDKs and `curl --retry` retry it.

When the backend stops sending the body of an object, the proxy first tries to recover by itself. It requests the rest of the object again, starting at the first byte that it did not receive. The proxy asks for the same version of the object, so it never joins two versions. The client gets the error only when these new requests fail too. A passthrough object is the exception: the proxy streams it to the client as the bytes arrive, so the `200` headers are already sent, and the response ends before its last byte instead.

The proxy log has one line for each such error: `transient storage fault answered 503, cause: …`. The cause names what failed. A cause with `minimum throughput was specified at 1 B/s, but throughput of 0 B/s was observed` means that the backend sent no bytes for the stall grace period. This period is `DGP_S3_STALL_GRACE_SECS` (default 20 seconds). A backend that often pauses for longer than this needs a larger value. A cause with `status=502` or `status=504` comes from the backend or from a load balancer in front of it.

## Writes to one bucket return 503 SlowDown

A maintenance job (re-encryption, migration, or metadata backfill) is running on that bucket. The proxy intentionally refuses writes while the job rewrites objects. A re-encryption refuses them only when the backend does not enforce conditional writes: on other backends its rewrites are conditional, and writes pass. SDKs retry automatically and succeed when the job finishes. Reads are unaffected. Check **Storage → Jobs** (`/_/admin/jobs`, or `GET /_/api/admin/jobs/runs?status=active`) for the job's progress. If the job should not run, cancel it with **Cancel…** in the "⋯" menu of its row. A job survives restarts by design, so if a job is stuck, cancel it through `POST /_/api/admin/jobs/maintenance:<id>/cancel` rather than restarting the proxy. See [Jobs reference](../reference/jobs.md).

## Writes to one bucket return 400 InvalidRequest that names a key fingerprint

The message says that the bucket `holds objects that are encrypted with key fp-…, which this proxy does not have`. Another proxy, or this proxy with an earlier configuration, encrypted objects in the bucket with that key, or claimed the bucket for it. The proxy refuses the write because the proxy that holds the key could not read what this proxy writes. Reads of objects that this proxy can open, and deletes, still work. A GET of an object that needs the key fails with `400 InvalidRequest` too. The log of the proxy names the real bucket and the object or claim where the proxy found the key.

To find the key, compare the fingerprint in the message with the key ids on **Storage → Backends**: a key without a `key_id` has the id `fp-<fingerprint>`. Then either add the key to the encryption config of the bucket (as `key` to write with it, or as `legacy_key` to read only), or send the writes through the proxy that holds the key. See [Buckets that another proxy encrypts](../reference/encryption.md#buckets-that-another-proxy-encrypts).

## Cache miss storm on GET

Symptom: a sudden latency spike on GETs, and `deltaglider_cache_miss_rate_ratio` jumps above 0.5.

Most common cause: a restart with a cold cache against a hot-read workload. This is expected for about 5 minutes, while the LRU fills again.

A restart affects fewer buckets on an S3 backend. For a bucket there that cannot hold an object that the proxy encrypted, the proxy keeps verified reference files in the reference cache on the spool disk, also across a restart. A delta GET that finds its reference there counts as a hit and sends no request for the reference to the backend. If such buckets still show the storm after a restart, check that the start-up `[limits]` line does not say `reference cache off`, and that the spool directory keeps its files across the restart. A tmpfs is empty after a reboot, and a new container starts with an empty spool unless the spool directory is on a volume.

Less common: `DGP_CACHE_MB` is undersized. The startup log warns `[cache] In-memory reference cache is only 100 MB — recommend ≥1024 MB for production`. Raise it.

Very rare: a write burst pushes new references into the cache and evicts the hot set. Check `deltaglider_delta_decisions_total{decision="reference"}` rate. If you're creating many new deltaspaces quickly, consider segregating write-heavy and read-heavy workloads onto separate buckets (different LRU scope) or different instances.

## Public prefix returns 403

```yaml
# validate
storage:
  buckets:
    downloads:
      public_prefixes:
        - public/        # note the trailing /
```

Checks in order:

1. **Trailing slash on the prefix.** `public/` matches `public/foo.zip` but **not** `publicish/bar.zip`. Always end prefixes with `/`.
2. **Bucket policy applied.** `/_/api/admin/config/section/storage` should show the `public_prefixes` array. If it is empty, the YAML was not applied. Check the `config apply` response again.
3. **Reverse proxy stripping the path.** If Traefik / Caddy is rewriting the URL (e.g. `/downloads/public/*` → `/public/*`), the proxy sees a different bucket than the client intends. Point the reverse proxy at the proxy 1:1.

Confirm which layer denies the request with a synthetic trace. See [How to trace and audit requests](trace-requests.md).

## Object goes to the wrong backend

Per-bucket backend routing lives in `storage.buckets[name].backend`. The quickest check:

```bash
# Confirm the per-bucket routing
curl -b cookies "https://s3.acme.example/_/api/admin/config/section/storage?format=yaml"
```

If the routing looks right but the object still went somewhere unexpected:

- Did the PUT hit the proxy or the backend directly? Traefik/ALB misrouting can skip the proxy entirely.
- Was the request signed? An unauthenticated request (no auth configured) hits whatever the default backend is.
- `alias:` in effect? The UI shows the virtual bucket name; the real name on the backend is the alias.

### Startup error: "bucket 'X' routes to undefined backend 'Y'"

The full message is `FATAL config error: bucket 'X' routes to undefined backend 'Y' — define the backend under storage.backends or remove the route (available: [...])`. The route `storage.buckets[X].backend` names a backend that is not in the `storage.backends` list, for example because a backend was renamed or removed. The proxy refuses to start with such a config, `config lint` refuses it with exit code 6, and an admin apply refuses it too. Define the backend again, or change or remove the route. The objects on the old backend are not affected.

## Every request to one S3 backend fails with `SSRF guard: … resolved only to refused address(es)`

The endpoint name of the backend resolves only to addresses that the proxy refuses. The proxy checks the resolved address of each connection, so a name that points at a refused address is refused like the address itself. A loopback address, such as an `https` endpoint that reaches a TLS sidecar or a tunnel through `/etc/hosts` or `hostAliases`, is allowed only with `allow_local: true` on that backend. When such a backend is the only backend, the proxy does not start, because the boot backend probe (`DGP_BOOT_BACKEND_PROBE`, default `enforce`) finds no backend that answers; the startup error then names this message. Link-local addresses (169.254.0.0/16, fe80::/10) and the cloud metadata and credential endpoints are refused in every case, also with `allow_local: true`, so point the DNS name of the endpoint at the real address of the storage server. Private (RFC 1918) addresses stay allowed for storage behind internal DNS.

## S3 config sync ETag mismatch

Log line: `Config DB sync (...): CAS conflict — merging peer state before retry`.

Each upload of the config DB is conditional on the copy that the instance saw last. When another instance uploaded in between, the sync bucket refuses the upload, and the instance downloads the new copy, merges it with its own changes, and uploads again. This is expected when two instances change IAM at about the same time, and no change is lost. It is a problem only if it happens continuously, or if the log also says `upload retries exhausted`.

To see whether the sync of an instance works, send a request to `GET /_/api/admin/config/sync`, or watch the `deltaglider_config_sync_healthy` gauge on `/_/metrics`. An `iam_sync_conflict` audit entry means that two instances changed the same column of the same row, and the merge kept the more recent change. See [How to run multiple instances](run-multiple-instances.md).

## Audit ring is empty after a restart

The audit ring is in memory only. By design, it resets to empty on every restart. For a persistent audit, the authoritative source is the stdout `tracing::info!` output. Collect it into your log pipeline.

For operational (non-audit) logs, such as the rate-limit, S3-error, and replication lines, use **Observability → System logs** for a live, filterable tail without SSH; see [View live logs](view-live-logs.md). For retention, ship the `DGP_LOG_FORMAT=json` stdout stream to your aggregator.

Increase `DGP_AUDIT_RING_SIZE` (default 500, at most 100000) if you want a larger in-memory window for the admin UI view. The value is the size of each of the two rings, `record` and `traffic`.

## Delta compression not kicking in

**Check the decision.** `/_/metrics` → `deltaglider_delta_decisions_total` broken out by `decision` label (`delta` / `passthrough` / `reference`).

If everything is `passthrough`, usually:

1. **Bucket has `compression: false`.** Check `/_/api/admin/config/section/storage`.
2. **File extension isn't in the delta allow-list.** By design, images, video, and already-compressed archives skip delta entirely. See [Delta compression](../explanation/delta-compression.md).
3. **`max_delta_ratio`** too strict. Default 0.75. Lowering it (0.5, 0.3) rejects more deltas; raising it (0.9) accepts more. The default balances the two.
4. **The first upload in a deltaspace** is always the `reference`, so there is no delta yet. Only the second and subsequent uploads in the same prefix generate deltas.

## Encryption at rest: symptoms and fixes

Background and mode mechanics: [Encryption at rest](../explanation/encryption-at-rest.md) and the [encryption reference](../reference/encryption.md).

Every read failure below is `500 InternalError` for the client, and the proxy log has a line with the full message. The proxy never answers `404 NoSuchKey` for an object that it refuses, and it never serves ciphertext or an unauthenticated object.

### Reads return 500 with "was encrypted with a key that this backend does not have (fingerprint …)"

The object carries the fingerprint of a key that the keyring of the backend does not hold. The keyring holds the `key` and `legacy_key` of the backend and of each bucket on it. The usual causes are these:

- A key was removed before the re-encrypt job converted every object, for example a cleared `legacy_key` or a mode changed to `none` without `legacy_key`.
- The bucket is routed to the wrong backend.
- The key in the environment variable is not the key that wrote the object.

Restore the old key as `legacy_key`, with any `legacy_key_id`, so that the object reads again. Then run the re-encrypt job. To find which key you hold has the fingerprint in the message, compute the fingerprint of each candidate key as the [encryption reference](../reference/encryption.md#key-ids) shows. If the key is lost, the object is unrecoverable.

### Reads return 500 with "is not encrypted, but the bucket encrypts"

The full message is "object '…' in bucket '…' is not encrypted, but the bucket encrypts: the proxy refuses it, because a writer with access to the backend could have planted it (for example another proxy that does not have the bucket's key). Plaintext is served only while a conversion of the bucket is open, and only for objects that the backend stored before the conversion's cutoff: this object is newer, or no conversion is open. A re-encrypt job converts it." The bucket encrypts, and the object has no encryption at all. The counter `deltaglider_plaintext_reads_total{outcome="refused"}` counts these reads.

A bucket that encrypts serves an object without encryption only while its conversion window is open, and only when the backend stored the object before the cutoff of the conversion, plus 300 seconds ([the read rule](../reference/encryption.md#the-read-rule)). To find out which case applies, look at `effective_encryption.conversion` of the bucket in `GET /_/api/admin/buckets`, or at the state line of the bucket on **Storage → Buckets**:

- **No `conversion`.** The bucket has no conversion window. This happens when the bucket started to encrypt through a restart from an edited file and the restart did not start the conversion (the bucket held a key claim or a closed marker, or `DGP_BOOT_PLAINTEXT_CHECK=false`; the start log names the reason), or when the conversion closed while plaintext objects were left. Open a window and start the job: `POST /_/api/admin/jobs` with `{"kind": "reencrypt", "params": {"buckets": ["<bucket>"], "open_window": true}}`. The cutoff of the new window is the time of this request, so it serves every plaintext object that is in the bucket now.
- **`"open": false` with a `run`.** The deadline of the window passed before the job finished: the conversion stopped. The state line says "The conversion stopped before it finished". Click **Resume**, or send `POST /_/api/admin/jobs` with `{"kind": "reencrypt", "params": {"buckets": ["<bucket>"], "open_window": true}}`. Without `open_window`, the job has no run id, so it neither extends nor closes the window. The resume gives the window a new deadline and keeps its original cutoff.
- **`"open": true`.** The window is open, so the backend stored this object after the cutoff, or it names no stored time for it. Clients cannot read such an object, but the re-encrypt job converts it and lists it as adopted after the cutoff (see below). After the job converted it, the object reads again.

If you did not expect a plaintext object in the bucket, treat it as a sign that someone writes to the backend around the proxy. Two common sources are an instance that still runs a configuration without the encryption of the bucket, and a tool that writes to the backend directly.

### The re-encrypt job lists objects "stored after the cutoff"

The state line of the bucket names objects stored after the cutoff, and the **Failures** tab of the run has rows that start with `adopted_after_cutoff`. The run summary says, for example, "3 object(s) adopted after the conversion's cutoff". These rows are information, not failures: the job converted these objects. Clients could not read them before the conversion, because the backend stored them after the cutoff without encryption, or because the job ran without an open window of its own run (no marker, or a plain re-encrypt job). The tab keeps the first 100 such rows of a job; the count in the summary and in `adopted_after_cutoff` of the bucket covers all of them.

Check each object. An upload from an instance that did not encrypt the bucket yet is expected. An object that nobody wrote, through the proxy or another tool, can be an object that someone planted on the backend. After the job, such an object carries a valid seal like every other object, so delete it if you do not trust it.

### A conversion stopped with failures

The state line of the bucket says "The encryption of the existing objects stopped with failures; they stay readable until the window closes", and the run settled with errors. The job could not rewrite some objects (rows that start with `rewrite_failed` on the **Failures** tab of the run). The window stays open, so clients still read the plaintext history, but only until its deadline. Fix the cause that the rows name, for example a backend that did not answer, and then click **Resume** (`POST /_/api/admin/jobs` with `{"kind": "reencrypt", "params": {"buckets": ["<bucket>"]}}`). The job continues from its cursor, extends the deadline, and closes the window when it converted every object.

When the state line says "Not every existing object is encrypted, and no job runs on this instance", no job of the bucket runs on this instance. The apply could not queue the job, or the job ran on another instance. Click **Resume** to run it here.

### The re-encrypt job ends with "the job did not close it"

The run settled with an error, the **Failures** tab has a row for `.dg/facts/!!conversion`, and the audit log has `encryption_conversion_close_blocked`. The message is one of these:

- "the conversion marker does not open here or is another run's, so the job did not close it": the marker of the bucket does not open with a key of this instance, for example because another proxy with another key wrote it, or because someone changed it on the backend.
- "the conversion marker (run …) changed while the job ran (…), so the job did not close it": another write replaced the marker during the run.
- "the conversion marker (run …) could not be closed: …": the backend refused the delete.

The job converted the objects. Only the window stays as it is. Check which instance or tool writes to the bucket. When the marker belongs to this instance again, run the job once more, and it closes the window.

### An apply is refused with 409: "has an active … job"

The full message is "bucket '…' has an active reencrypt job (maintenance:…, running). This change makes the bucket encrypt, and the conversion of its plaintext history needs a re-encrypt job of its own. Wait for the job to finish, or cancel it, then apply again". The change makes a bucket that holds objects start to encrypt, and another job (a re-encryption, a migration or a metadata backfill) holds the bucket. A delete job does not count. Wait until the job named in the message ends on **Storage → Jobs**, or cancel it, and then apply again.

### A metadata backfill is refused with 409: "is being converted to encryption"

The bucket holds a conversion marker. A backfill would give its plaintext objects a new stored time after the cutoff, and clients could then no longer read them. Let the re-encrypt job finish and close the window, and then start the backfill.

### An encryption change is refused with 409: "encryption needs atomic writes"

Symptom: a config apply or validate, a bucket create, a re-encrypt job, Resume, or a migrate answers `409`. The body has `atomic_writes.code` `atomic_writes_required` (a bucket create and a migrate answer `"error": "atomic_writes_required"`), and the message names the backend and the probe result.

Cause: proxy encryption needs a backend whose conditional writes a fresh probe proves. The probe found that the backend does not support atomic writes, because it ignored or refused a conditional write (`non-cas`, for example a Backblaze B2 backend), or the proxy could not verify them, because the probe did not reach the backend (`unknown`). Nothing changed.

Fix: put the encrypted bucket on a backend with atomic writes, or use native SSE on that backend. When the message says that the proxy could not verify the backend, fix the connection, and then click **Check again** on the backend card. See [How to use a backend without conditional writes](backend-capability-validation.md#encryption-needs-a-backend-with-atomic-writes).

### Writes to an encrypted bucket return 403: "Bucket '…' is read-only"

Symptom: reads of the bucket work, but every PUT, DELETE, multipart upload, copy into the bucket, form POST and admin bulk operation gets `403 AccessDenied` with the message `Bucket '<bucket>' is read-only: it is encrypted, and its backend does not support atomic writes, which encryption needs`. A replication rule into the bucket shows `deferred` with the reason. The startup log has a warning that names the read-only buckets and the backend.

Cause: the bucket encrypts with the proxy, and the probe of its backend says that the backend does not support atomic writes (`non-cas`). The proxy refuses the writes, because a rewrite of the bucket could overwrite a newer client write there.

Fix: move the bucket to a backend with atomic writes with a migrate job. After a fix on the backend side, click **Check again** on the backend card: a backend that proves atomic writes makes the bucket writable at once. See [Make a read-only bucket writable again](backend-capability-validation.md#make-a-read-only-bucket-writable-again).

### Writes to an encrypted bucket return 503: "the proxy has not yet verified that its backend supports atomic writes"

Symptom: reads of the bucket work, but writes get `503 SlowDown` with the message `Bucket '<bucket>' is encrypted, and the proxy has not yet verified that its backend supports atomic writes, which encryption needs`. S3 clients retry the request.

Cause: the proxy has no verdict for the backend yet, or its last probe could not reach the backend. After a start or a config change, the probe of an S3 backend ends within 15 seconds. When the probe cannot reach the backend, the proxy tries again after 5 seconds, doubling to every 60 seconds, and at once when the health check sees the backend recover. `GET /_/ready` shows the state of each backend in `atomic_writes`: `checking` or `unverified`. The server log has the warning "could not verify the atomic writes of backend '<backend>'" with the reason.

Fix: when the writes keep failing, fix the connection to the backend (see [How to diagnose a backend that isn't serving](diagnose-backend-connectivity.md)). Then click **Check again** on the backend card to probe it at once.

### The proxy does not start: "encryption.plaintext_reads was removed"

The configuration file still has the field in an `encryption` block, on a backend or on a bucket. The error names the backend or the bucket of the first block that has it. This release removed the field, so the proxy refuses to load the file, and `config lint`, `config apply` and the admin API refuse it too. Delete the line from each `encryption` block. A bucket that still holds plaintext objects needs its conversion window after the start, because without the window the proxy refuses to read those objects. On a backend without atomic writes, such as Backblaze B2, the proxy runs no re-encrypt job and opens no conversion window, because encryption needs atomic writes. Move such a bucket to a backend with atomic writes with a migrate job. The migrate job reads the plaintext objects, encrypts them on the target, and reports each one. [How to upgrade](upgrade.md#the-conversion-window-replaces-a-read-setting-210) gives the steps.

### Reads return 500 with "carries an encryption marker but no valid sealed metadata"

The object has `dg-encrypted` in its stored metadata, but no `dg-sealed` value. Either an earlier release wrote it in a format that this release does not read (`aes-256-gcm-v1` or `aes-256-gcm-chunked-v1`, body magic `DGE1`), or someone removed the sealed metadata on the backend. This release has no reader for the earlier formats. Restore the object from a backup that this release wrote, or upload it again through the proxy.

### Reads return 500 with "the sealed metadata of … failed authentication"

The full message ends with "it was edited, or the object was moved or copied on the backend". The sealed metadata is bound to the real bucket name, the folder and the name of the object. It fails when someone changed it, and also when the object reached its current name without the proxy: an `rclone` copy, a restore of a backup under another bucket name, or a key moved by hand. Such a copy is unreadable by design ([Copies outside the proxy](../reference/encryption.md#copies-outside-the-proxy)). Copy the object back to its original bucket name and key, and then copy it through the proxy (`CopyObject` or the migrate job), which writes new sealed metadata for the destination.

### Reads return 500 with "the clear metadata of an object in bucket '…' was changed on the backend"

The full message ends with "(content type or user metadata): the proxy refuses it".

The content type or the user metadata of the object differs from the digest in its sealed metadata. Someone changed them on the backend, around the proxy. Restore the object from a backup, or upload it again through the proxy.

### Reads return 500 with a message about the body: "stored size … does not match the sealed size", "frame N failed authentication", "does not belong to its metadata", "bytes after the final frame" or "key commitment mismatch"

The body of the object was cut, extended, changed or replaced on the backend, or the body belongs to another object. Restore the object from a backup. A read that breaks off in the middle of a large download has the same cause: the proxy streams a large object frame by frame and stops at the first frame that fails.

### Reads return 500 with "the object body is proxy-encrypted but its metadata names no encryption"

The object body starts with a `DGE` magic (proxy-AES ciphertext), but its metadata has no encryption marker. This is the typical sign of a backup/restore round-trip that preserved file contents but dropped extended attributes. On filesystem backends, per-object metadata lives in the `user.dg.metadata` xattr; older `rsync` without `-X` and some S3 sync tools strip it. Re-run the backup with xattr support. See [How to back up and restore](back-up-and-restore.md).

### Startup fails: "one key has two ids"

The full message is "backend 'X': one key has two ids, 'A' and 'B'". An object stores only the fingerprint of its key, so the proxy needs one id for each key on a backend. Two places on one backend use the same key bytes with different `key_id` values, for example the backend key and a bucket key, or the `key` and the `legacy_key`. Give every use of the key the same `key_id`, or use another key.

### Startup fails: "backends X and Y share key_id but declare DIFFERENT keys"

Two backends pinned the same explicit `key_id`, but the `key` values differ. The server refuses to start when it builds the engine. This is almost always a copy-paste error. Make the ids distinct, or make the keys identical.

### Startup warning: "backend 'X' has encryption mode aes256-gcm-proxy but no key is configured"

YAML declares proxy-AES mode but there's no `key` in YAML and no `DGP_*_ENCRYPTION_KEY` in the environment. The proxy refuses every write to this backend instead of storing plaintext. Reads of encrypted objects keep working while the keyring holds their key. Set the env var, or put the hex key into the YAML. The proxy treats a key in the YAML as an infra secret and strips it from canonical exports, so it does not leak through `/config/export`.

### Startup warning: "backend 'X' encryption key was loaded from config file (not DGP_*_ENCRYPTION_KEY)"

The key is in YAML rather than in an env var. This is not an error, but the canonical export strips infra secrets. If you persist the YAML back from the admin API and treat it as the source of truth, the round-trip loses the key. Move the key to an env var for operational hygiene.

### Writes to an SSE-KMS backend fail with "KMS key is disabled" or 403

The AWS KMS key is disabled, deleted, or the proxy's IAM role lacks `kms:GenerateDataKey` on it. Check the KMS key status in the AWS console, and confirm the proxy's role/credentials have:

- `s3:PutObject` and `s3:GetObject` on the bucket.
- `kms:Encrypt`, `kms:Decrypt`, `kms:GenerateDataKey`, `kms:DescribeKey` on the KMS key (or via a KMS grant).

### Disabled encryption on a backend: historical objects fail to read

Expected if you removed the key entirely. The decrypt path errors explicitly (it won't serve ciphertext as plaintext). If you need the objects back, restore the key. If not, delete them. The shape `mode: none` with `legacy_key: <hex>` and `legacy_key_id: <id>` is valid. It lets you disable new-write encryption while keeping historical reads working.

### Reads succeed but return garbage

GET returns 200 with an object that looks like random bytes, and no error. This should not happen, because every backend is always wrapped, every encrypted body is authenticated, and a missing key produces an explicit error. If you see it, it is a bug. File a report with the config and the first 16 bytes of the object body.

## Where to look next

- **Trace it.** Dry-run the failing request through the admission chain and read the audit log: [How to trace and audit requests](trace-requests.md).
- Set `RUST_LOG=deltaglider_proxy=trace` for maximum verbosity (`RUST_LOG` beats `DGP_LOG_LEVEL`, which beats `advanced.log_level`). Without any of them, the level is `deltaglider_proxy=info,tower_http=info`. To change the level without a restart, select a level in the **Log level** card of **System → System** and apply it; see [View live logs](view-live-logs.md#2-raise-the-log-level-to-debug). The card is read-only while `RUST_LOG` or `DGP_LOG_LEVEL` is set.
- Hit the audit log API: `GET /_/api/admin/audit?limit=500` for a JSON dump of recent mutations and denials.
- `curl /_/metrics | grep deltaglider_` lists more than 20 Prometheus metrics. Mapping: [How to monitor with Prometheus and Grafana](monitor-with-prometheus.md).
- [Admin API reference](../reference/admin-api.md): every admin endpoint that helps with debugging.
