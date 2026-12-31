# How to upgrade the proxy

This guide shows you how to move between DeltaGlider Proxy versions safely, including the one-time TOML-to-YAML config conversion (mandatory before v1.4.1) and the v0.9 encryption-config change. Each release section below lists the steps that you must do before the new version starts.

## Standard upgrade workflow

The proxy is a single stateful binary. Every upgrade has three steps: back up, swap, and verify.

1. **Back up first.** In the admin UI, open **System → System** (`/_/admin/system`), and click **Download backup** in the backup card at the bottom of the page.

   ![The backup card at the bottom of the System page; the box marks the Download backup button.](/_/screenshots/backup-download.webp)

   Or send a request to the API:

   ```bash
   curl -b /tmp/admin.cookies \
     "https://s3.acme.example/_/api/admin/backup" \
     -o dgp-backup-$(date +%Y%m%d-%H%M%S).zip
   ```

   The zip is atomic, and the proxy verifies its sha256 when you restore it. See the [Admin API reference](../reference/admin-api.md). Store the zip in a place that the upgrade itself cannot damage.

2. **Roll the image/binary.** For Docker:

   ```bash
   docker pull beshultd/deltaglider_proxy:2.4.0
   docker stop -t 60 dgp && docker rm dgp
   docker run -d --name dgp -p 9000:9000 \
     -v dgp-data:/data \
     -e DGP_BOOTSTRAP_PASSWORD_HASH=... \
     beshultd/deltaglider_proxy:2.4.0
   ```

   Coolify, Kubernetes, and systemd have their own commands to pull and restart. The only requirement is that `/data` persists across the swap.

3. **Verify.** Run four checks:

   ```bash
   # Health
   curl -s https://s3.acme.example/_/health

   # Version matches the image you deployed
   curl -s -b cookies https://s3.acme.example/_/api/whoami | jq .version

   # A read against an existing object (regression test)
   aws --endpoint-url https://s3.acme.example s3 ls s3://releases

   # Admin session still works
   curl -b cookies https://s3.acme.example/_/api/admin/users | jq '.[] | .name'
   ```

4. **If something broke**, the backup zip from step 1 imports atomically. In the admin UI, click **Restore backup** in the same card, select the zip, and choose what to restore. Or send it to the API:

   ```bash
   curl -b cookies -X POST \
     -H "Content-Type: application/zip" \
     --data-binary @dgp-backup-...zip \
     https://s3.acme.example/_/api/admin/backup
   ```

   Without a `mode` parameter, the API restores everything, including the admin password of the backup. When the config file is read-only, a restore that includes the config answers `409 config_file_read_only`. [How to back up and restore](back-up-and-restore.md) lists the modes.

## Version compatibility

Patch and minor upgrades inside one major version (for example from 1.18 to 1.19) need no extra steps. Read the [changelog](../changelog.md) entries of the versions that you skip, because a minor release can still change a default.

Schema migrations of the config DB run automatically on the first start. The config DB was on schema v29 from 2.2 to 2.3 and on schema v30 in 2.4, and the next release moves it to schema v32. A migration is one-way: a binary refuses a config DB whose schema is newer than the one it knows, so an older binary cannot open a database that a newer binary migrated.

A major upgrade (for example from 1.19 to 2.0) has steps that you must do before the new version starts. Follow the upgrade notes of that version in this guide and the [release notes](https://github.com/beshu-tech/deltaglider_proxy/releases), and always export a Full Backup before you start.

## TOML to YAML migration (mandatory before v1.4.1)

**TOML support was removed in v1.4.1.** A v1.4.1+ proxy refuses to start when its config is a `.toml` file (named by `DGP_CONFIG` / `--config` or found on the default search path). The error is `TOML configs are no longer supported (removed in v1.4.1)`. There is no deprecation warning anymore, and the `config migrate` subcommand is gone from v1.4.1+ binaries.

To convert the config once, run `config migrate` on v1.4.0 (the last release that ships it), point the server at the YAML file, and verify it. Only then upgrade to v1.4.1+.

### One-liner (most installs)

```bash
# On a v1.4.0 binary — config migrate no longer exists in v1.4.1+
deltaglider_proxy config migrate \
  /etc/deltaglider_proxy/config.toml \
  --out /etc/deltaglider_proxy/config.yaml
```

Point the server at the new file (with the `--config` flag, the `DGP_CONFIG` env var, or the standard search path). Restart the server and verify it. Then upgrade.

### Step-by-step

**1. Run the migrator (on v1.4.0).**

```bash
deltaglider_proxy config migrate /etc/deltaglider_proxy/config.toml \
  --out /etc/deltaglider_proxy/config.yaml
```

Without `--out`, the migrator writes the YAML to stdout, and you can pipe it to any destination. The migrator does not expand `${env:NAME}` placeholders. It copies them verbatim.

**2. Inspect the output.** Canonical YAML uses the four-section shape:

```yaml
# fragment
admission:
  blocks: []

access:
  access_key_id: ...
  secret_access_key: ...
  iam_mode: gui

storage:
  backend:
    type: s3
    endpoint: ...
    region: ...
  buckets: {}

advanced:
  cache_size_mb: 1024
```

The `...` values stand for your own values. The session lifetime of the admin UI is not in the file: it is the environment variable `DGP_SESSION_TTL_HOURS` (default `4`). The proxy refuses an unknown key, so do not add it to `advanced`.

The migrator keeps the SigV4 credentials (`access.access_key_id` / `secret_access_key` and the storage backend credentials), so you can use the output as it is. It strips only the infrastructure secrets (the bootstrap password hash and any encryption keys). Supply those again with env vars (see step 5).

**3. Validate before applying.** The `config lint` subcommand parses and validates the file without a request to the server:

```bash
deltaglider_proxy config lint /etc/deltaglider_proxy/config.yaml
# Exit: 0 = valid, 3 = I/O, 4 = parse, 6 = validation
```

Add this command to CI, so that CI catches drift in a pull request.

**4. Point the server at the new file.** File search order (first match wins):

1. `DGP_CONFIG` env var
2. `./deltaglider_proxy.yaml`
3. `./deltaglider_proxy.yml`
4. `./deltaglider_proxy.toml` (tripwire: startup fails on v1.4.1+)
5. `/etc/deltaglider_proxy/config.yaml`
6. `/etc/deltaglider_proxy/config.yml`
7. `/etc/deltaglider_proxy/config.toml` (tripwire: startup fails on v1.4.1+)

If you keep both `.toml` and `.yaml` in the same directory, `.yaml` wins. Still, delete the `.toml` after you verify the YAML file. On v1.4.1+, a leftover TOML that the search matches first stops the startup, and the proxy does not ignore it silently.

**5. Feed the stripped secrets back in.** The migrator strips only the infrastructure secrets:

- Move `advanced.bootstrap_password_hash` to the `DGP_BOOTSTRAP_PASSWORD_HASH` env var. The base64-wrapped form avoids `$` escaping issues in Docker.
- Move the per-backend encryption keys to `DGP_ENCRYPTION_KEY` (the backend named `default`) or `DGP_BACKEND_<NAME>_ENCRYPTION_KEY` (every other backend).

OAuth `client_secret` values live in the encrypted config DB, not in the YAML, so the migration does not touch them.

**6. Delete the old TOML and upgrade.** Once the v1.4.0 proxy runs cleanly from the YAML file, remove the `.toml` (it would trip the v1.4.1+ startup check) and roll to the new version.

## The S3-synced IAM database

The IAM database is separate from the YAML config. `deltaglider_config.db` (SQLCipher-encrypted SQLite) holds users, groups, OAuth providers, and mapping rules. The YAML config never carries IAM state (unless you run [declarative IAM](../reference/declarative-iam.md)).

When upgrading across instances with `DGP_CONFIG_SYNC_BUCKET` set, the *newer* binary uploads after any mutation; *older* binaries (still running during a rolling upgrade) refuse a database with a newer schema, so they do not see the change. A newer binary reads the schema version of a synced database before it migrates it. It migrates a copy that it can open (schema v29 or newer) on a temporary file and then merges it. It does not merge a copy below schema v29: the next upload of the newer binary replaces that copy. Either:

- Upgrade all instances before you make IAM changes, or
- Accept that the instances on the older release lose the IAM changes of the rollout until they upgrade too.

## A config DB that only the bootstrap hash opens

Releases before 2.0 encrypted `deltaglider_config.db` with the bootstrap password hash. This release no longer opens such a database with the hash, and it ignores `DGP_CONFIG_DB_ACCEPT_LEGACY_SYNC`. Start release 2.2.3 once first, with `DGP_CONFIG_DB_KEY` set (several instances with `config_sync_bucket` need the same key on every instance). That release re-encrypts the database with the key. Then upgrade. If you start this release on a database that only the hash opens, the proxy keeps the database as `deltaglider_config.db.bak` and locks the S3 API until the right key is available.

## Three names of the bootstrap password hash are removed

Three older names of the bootstrap password hash are no longer read. Each one has a replacement:

| Removed | Replacement |
|---|---|
| The environment variable `DGP_ADMIN_PASSWORD_HASH` | `DGP_BOOTSTRAP_PASSWORD_HASH` |
| The state file `.deltaglider_admin_hash` | `.deltaglider_bootstrap_hash` |
| The YAML key `admin_password_hash` | `advanced.bootstrap_password_hash` |

Rename them before you start the new release. The proxy checks for them at start, because an ignored hash would change the admin password without a message. It refuses to start when `DGP_ADMIN_PASSWORD_HASH` is set, also when a new hash exists. It refuses to start when `.deltaglider_admin_hash` exists and no new hash exists. It refuses to load a YAML file that has `admin_password_hash`. Each error says which name to replace.

## Several instances and encryption (the encryption witness)

With `config_sync_bucket` set, this release keeps a witness of each bucket's encryption in the sync bucket, and an instance that disagrees with it refuses writes to that bucket ([How to run multiple instances](run-multiple-instances.md#8-keep-the-encryption-of-each-bucket-the-same-on-every-instance)). This changes the behaviour of clusters that use backend-level encryption only, too:

- Upgrade every instance before you add an `encryption` block to a bucket. An older release ignores the witness.
- A backend key or mode that you change by editing the file or an environment variable and restarting the instances is not published by the restart. After such a rollout, every instance with the new key refuses all writes to that backend until you run `deltaglider_proxy witness publish backend:<name>` once on one of them. A change made with a config apply is published at once and needs nothing else.
- An instance that starts while the sync bucket does not answer refuses writes to every encrypting backend and to every bucket with its own `encryption` block until its first check succeeds.

## The encryption witness is signed (next release)

With `config_sync_bucket` set, every entry of the encryption witness now carries a signature that is made with a key from `DGP_CONFIG_DB_KEY`, and the entries live in a new object, `_dgp/encryption/intent-v2.json` ([How to run multiple instances](run-multiple-instances.md#the-entries-are-signed)). Nothing changes for a cluster that does not encrypt.

1. Upgrade every instance. Do not change the encryption of any bucket, and do not publish with `witness publish`, until the last instance runs the new release. An instance of the old release writes only the old object `_dgp/encryption/intent.json`, and the two kinds of instance do not see each other's entries.
2. The new release never reads the old object, because nothing in it is signed. An instance that finds no new object, and that has no saved state, writes the encryption of its own config as the entries of the new object. After the upgrade, check the witness status of each instance: open the **Encryption witness** card on **System → System**, or request `GET /_/api/admin/encryption-witness`. The status must be `agree`. When a storage differs, run `witness publish` for it on an instance that has the encryption that you want.
3. When every instance shows `agree`, delete `_dgp/encryption/intent.json` in the sync bucket.

An instance that has seen entries of the new object and then finds the object missing refuses writes to those storages. Run `witness publish` for them.

To roll back to the old release, first delete `_dgp/encryption/intent.json`. The old release would otherwise find an old copy and judge your instances against it. After the next upgrade, run `witness publish` for each storage whose encryption changed in the meantime.

## Encryption at rest, format v2 (2.0.15)

This release replaces the format of proxy-side encryption (`aes256-gcm-proxy`). The earlier formats, `aes-256-gcm-v1` and `aes-256-gcm-chunked-v1` (body magic `DGE1`), have no reader and no migration path in this release, because no deployment used them. If a backend or a bucket of yours encrypted objects with an earlier release, those objects fail to read after the upgrade. Decrypt them before the upgrade, for example with a migrate job to a plaintext backend, and encrypt them again after it. Deployments without `aes256-gcm-proxy` have nothing to do for this change. The changes that you can see:

- **Fail closed.** In a bucket that encrypts, the proxy refuses every object that it cannot authenticate, with `500 InternalError`. That includes a plaintext object, except the plaintext history that an open conversion window serves ([why](../explanation/encryption-at-rest.md#why-enabling-isnt-retroactive)).
- **Starting to encrypt.** An apply that makes a bucket with objects start to encrypt opens a conversion window and starts the re-encrypt job. Release 2.1.0 introduced this. See [The conversion window replaces a read setting](#the-conversion-window-replaces-a-read-setting-210).
- **Key ids.** A backend key without `key_id` gets the id `fp-` followed by 16 hexadecimal characters of the key's fingerprint. The backend name no longer takes part in the id. One key can have only one id on a backend; the proxy refuses to start with a config that gives one key two ids.
- **Stored metadata.** An encrypted object stores no `dg-md5`, no `dg-encryption-key-id`, and no SHA-256 of its content in clear. It stores `dg-encrypted: aes-256-gcm-chunked-v1` and a `dg-sealed` value instead ([Metadata markers](../reference/encryption.md#metadata-markers)). A script that reads `dg-encryption-key-id` on the raw backend must read the key fingerprint in `dg-sealed` instead.
- **Copies outside the proxy.** An encrypted object that the backend copies to another bucket name or key no longer reads ([Copies outside the proxy](../reference/encryption.md#copies-outside-the-proxy)).
- **Downgrade.** A release before this one refuses to read the objects that this release encrypts. The objects are not damaged, and they read again after you upgrade once more.

With several instances and encryption, stop every instance and start all of them on the new release together. Do not roll the instances one by one, because an instance on the old release cannot read the objects that a new instance writes. Without a sync bucket, nothing stops an old instance from writing in the old format.

With `config_sync_bucket` set, the key check value of the encryption witness is now the key fingerprint, and a generated key id now starts with `fp-`. The witness entries that the old release published therefore differ from what the new release computes, and every new instance refuses writes to the encrypted buckets. When every instance runs the new release, publish the encryption once, on any instance, for each backend and each bucket with its own key:

```bash
deltaglider_proxy witness publish backend:hetzner-fsn1 db-archive --server https://s3.acme.example
```

The **Encryption witness** card on **System → System** lists the subjects that differ, and **Publish all** does the same. After the publish, an instance on the old release disagrees with the witness and refuses writes. Deployments without `aes256-gcm-proxy` can upgrade one instance at a time, as before.

## Storage facts only for readers of the whole folder (2.0.15)

This change applies to every deployment, with or without encryption. A delta is encoded against the reference of its folder, and that reference can hold data that another user uploaded. The storage facts of an object therefore tell how similar the object is to the other objects in its folder. For this reason, the proxy now sends these facts only to a principal that may read every object in the folder of the key.

The facts are these response headers and metadata keys:

- On the responses to `PutObject`, `CompleteMultipartUpload`, `CopyObject` and a browser form upload: the headers `x-amz-storage-type`, `x-deltaglider-stored-size`, `x-deltaglider-ref-sha256` and `x-deltaglider-baseline`.
- On the responses to `HeadObject` and `GetObject`, and in each entry of a `metadata=true` LIST: the delta keys `x-amz-meta-dg-ref-sha256`, `x-amz-meta-dg-delta-size`, `x-amz-meta-dg-ref-path`, `x-amz-meta-dg-delta-cmd` and `x-amz-meta-dg-note`. Objects that an older toolchain wrote can also carry `x-amz-meta-dg-ref-key` and `x-amz-meta-dg-source-name`, and the proxy treats them in the same way.

A principal may read the whole folder when one of its Allow rules without conditions grants read on a pattern that ends in `*` and covers the folder (for example `releases/*`), and no Deny rule on reads can match a key in the folder. A principal that may only write, or that may read only some keys of the folder, now gets none of these facts. A reader without credentials, such as a reader of a public prefix or the holder of a presigned URL, also gets none of them.

Two kinds of clients see no change. With `authentication: none`, every request still gets the facts. A principal with read on the whole bucket, or on the whole folder of the key, also still gets them. If a script or a CI job reads one of these headers, make sure that its credentials have read on the whole folder. The full rule is in [Storage facts on write responses](../reference/s3-api-compatibility.md#storage-facts-on-write-responses).

## The conversion window replaces a read setting (2.1.0)

In earlier releases, a bucket that started to encrypt needed `plaintext_reads: serve` in its `encryption` block, so that the proxy served its plaintext history while the re-encrypt job converted it. Under `serve`, the proxy also served an object that someone put on the backend during the conversion. This release replaces the setting with a conversion window. A config write that makes a bucket with objects start to encrypt writes a sealed marker into the bucket and starts the re-encrypt job. While the window is open, clients read only the objects that the backend stored before the write, and the job closes the window when it converted every object ([Plaintext objects in a bucket that encrypts](../reference/encryption.md#plaintext-objects-in-a-bucket-that-encrypts)).

The changes that you can see:

- **`plaintext_reads` is removed.** The proxy no longer knows the field, with `serve` or with `refuse`. A configuration that still has it fails to load, and the error names the field: the proxy does not start with such a file, `config lint` and `config apply` fail, and a section or document apply answers `400`. The fix is to delete the line from each `encryption` block, as the steps below describe.
- **The confirmation is gone.** The apply that started encryption on a bucket with objects no longer answers `422`. The header `X-DGP-Confirm-Plaintext-Refusal` is ignored, and `config apply --confirm-plaintext-refusal` is an unknown option, so a script that passes it fails. Remove both from your scripts.
- **A new `409`.** The same apply is refused with `409` when another job, for example a migration, holds one of the buckets. Wait for that job, or cancel it, and apply again.
- **The admin API.** The bucket list and the backend summary no longer have `serves_plaintext`. The bucket list reports the window in `effective_encryption.conversion`, and a config write reports the conversions that it started in `conversions` ([admin API](../reference/admin-api.md#starting-a-conversion)).
- **A metadata backfill waits.** While a bucket holds a conversion marker, `POST /_/api/admin/jobs` with the kind `backfill-metadata` for that bucket answers `409`.

Do these steps before you start the new release, for each backend and each bucket whose `encryption` block has `plaintext_reads`:

1. On the old release, run the re-encrypt job of each bucket that the block covers, and wait until it ends without failures: `POST /_/api/admin/jobs` with `{"kind": "reencrypt", "params": {"buckets": ["<bucket>"]}}`. The job converts the plaintext history while `serve` still serves it, so no read fails during the upgrade.
2. Delete the `plaintext_reads` line from the configuration file. Find every line with `grep -n plaintext_reads deltaglider_proxy.yaml`.
3. Start the new release with the edited file. Upgrade every instance that writes to the bucket: an instance on an older release ignores the window, and it serves and writes plaintext as before.

When a bucket still holds plaintext objects after the upgrade (you skipped step 1, or the job failed for some objects), the proxy refuses to read them, because the bucket encrypts and no window is open. A bucket that had `serve` already holds objects that the proxy encrypted, so it holds a key claim, and a restart opens no window for a bucket with a key claim ([A conversion that a restart starts](../reference/encryption.md#a-conversion-that-a-restart-starts)). Open the window and start the job yourself with `POST /_/api/admin/jobs` and `{"kind": "reencrypt", "params": {"buckets": ["<bucket>"], "open_window": true}}`. Clients then read the history that the backend stored before that request while the job converts it. Follow the job until the window closes, as in [How to encrypt data at rest](encrypt-data-at-rest.md#6-encrypt-the-objects-that-the-backend-already-holds).

A restart does start the conversion of a bucket that never encrypted before. When you add `aes256-gcm-proxy` to the config file of a deployment that the Kubernetes operator, a Helm chart or a GitOps pipeline restarts, each bucket with plaintext objects, no key claim and no marker gets its window and its re-encrypt job at the start. The log names the run and the job.

With several instances, apply the change on every instance, and then let the job finish. An instance whose configuration does not encrypt the bucket yet writes plaintext into it, and the instances that encrypt refuse those objects after the cutoff. While the job runs, stop client writes to the bucket on every instance, or send them all to the instance that runs the job: the write gate of the job holds only on its own instance ([A conversion on several instances](../reference/encryption.md#a-conversion-on-several-instances)).

## Encryption needs atomic writes (2.1.0)

Proxy encryption (`aes256-gcm-proxy`) now works only on a backend whose conditional writes the proxy proves with a probe. The proxy rewrites encrypted objects in place, each rewrite conditional on the version that it read, and a backend that ignores the condition could let a rewrite overwrite a newer client write ([Encryption needs atomic writes](../reference/encryption.md#encryption-needs-atomic-writes)). Native SSE modes are not affected.

The changes that you can see:

- **Read-only buckets.** A bucket that encrypts with the proxy on a backend that does not support atomic writes becomes read-only after the upgrade. An example is an encrypted bucket on a Backblaze B2 backend: B2 drops the connection on a conditional `PUT`, and the probe reads that as "does not support". Reads keep working. Every write gets `403 AccessDenied` with a fixed sentence that says that the bucket is read-only and points to the migrate. A replication rule into the bucket shows `deferred` with the reason. The start log has a warning that names the read-only buckets.
- **Writes wait for the check (`503`).** The proxy must verify a backend before it accepts writes to the encrypted buckets on it. At start, it probes every S3 backend that holds such buckets at once, in parallel with the boot health check, and the start waits for these probes up to 3 seconds. A probe ends within 15 seconds. Until the probe of a backend ends, the writes to its encrypted buckets get `503 SlowDown`, which S3 clients retry, and reads are served. So after a restart, the writes to an encrypted bucket on an S3 backend can answer `503` for up to about 15 seconds. A filesystem backend needs no probe, so its buckets never wait. When the probe cannot reach the backend, the writes keep answering `503` and the proxy probes again after 5 seconds, doubling to every 60 seconds. `GET /_/ready` shows the state as `atomic_writes` (`checking`, `unverified`, `supported`, `unsupported`), and the state never makes the proxy not ready.
- **New `409` refusals.** A config change, a bucket create, a re-encrypt job (also Resume), a migrate and a restart that would turn proxy encryption on for such a backend are refused with `409` and an `atomic_writes` object.
- **The probe runs on one instance too.** Before, the capability probe ran only with `config_sync_bucket` set. The proxy now probes, in the background, every backend that holds a bucket that encrypts with the proxy.
- **A form POST checks the signature first.** A browser form POST into a bucket marked `replication_target_only` now gets its `403` after the signature check, so an unsigned form gets the authentication error instead.

Check your backends before or right after the upgrade:

1. Open **Storage → Backends** (`/_/admin/storage/backends`), or send `GET /_/api/admin/backends`. A backend whose `capability.verdict` is `non-cas` lists its read-only buckets in `read_only_buckets`, and its card shows that they are read-only. A backend whose verdict is `unknown` says that the proxy could not verify it; the writes to its encrypted buckets answer `503` until a probe succeeds.
2. For an `unknown` verdict, fix the connection to the backend. The proxy probes it again by itself, at once when its health check sees the backend recover. To probe at once, click **Check again** on its card (`POST /_/api/admin/backends/<name>/capability-probe`).
3. For a `non-cas` verdict, move each read-only bucket to a backend with atomic writes with a migrate job: [Make a read-only bucket writable again](backend-capability-validation.md#make-a-read-only-bucket-writable-again). The move out of a read-only bucket is allowed.

## A rule on `bucket/*` no longer allows CreateBucket or DeleteBucket (2.1.0)

A bucket-level request, such as a LIST request or `CreateBucket`, has no object key, so a rule with the resource `releases/*` does not match it on its own. In earlier releases, the proxy then checked the request again with the resource `releases/`, which `releases/*` matches, for every action. So a user whose only rule was `{"actions": ["*"], "resources": ["releases/*"]}` could also create and delete the bucket `releases`. This release makes that second check for every action except `admin`.

The changes that you can see:

- **`CreateBucket` and `DeleteBucket` get `403`** for a user whose rules name only `releases/*`. The same applies to the other bucket-level `PUT` and `DELETE` requests, which need `admin`.
- **The other bucket-level requests still work.** A LIST request, a batch delete (`POST ?delete`) and a browser form upload still need only a rule on `releases/*` with `list`, `delete` or `write`.

When a user or a group must create or delete a bucket, add a rule whose resources hold the bucket name itself, for example `{"effect": "Allow", "actions": ["admin"], "resources": ["releases"]}`, or use `*` ([Resources](../reference/iam-permissions.md#resources)).

## A replication destination that contains its source (2.1.0)

A replication rule must not write into a prefix that contains its own source. An example is the rule `releases/builds/nightly/` → `releases/builds/`. The destination `builds/` holds the folder `builds/nightly/`, so the rule finds its own source objects in the destination. These objects have no twin at the source side, so a rule with delete replication deleted them, and its next run deleted the copies. Two bucket names that an `alias` points at one real bucket on one backend count as one storage, so a rule from `releases` to such a second name can have the same problem.

The changes that you can see:

- **Such a rule does not run.** The proxy still starts with a configuration that holds one, and it logs a warning that names the rule. Every run of the rule fails at its start with a failure entry, and the event consumer sends nothing for it.
- **`config lint` reports such a rule as an error** (exit code `6`), and a config change that makes a new one is refused. A bucket change, such as a new `alias`, that makes one is refused too.

Before you upgrade, run `deltaglider_proxy config lint deltaglider_proxy.yaml` with the new binary. For each rule that it reports, give the rule a destination prefix outside its source, or another bucket ([Replication reference](../reference/replication.md#static-validation-configcheck)).

## A migrate of an aliased bucket (2.1.0)

A migrate job blocks writes to the bucket that it moves, and it copies only that bucket. When another bucket name points at the same storage through an `alias`, the writes through that name were not blocked and not copied, and the cleanup deleted them. The proxy now refuses to start such a job: `POST /_/api/admin/jobs` with the kind `migrate` answers `409 Conflict`, and the error names the other bucket names. Remove the alias before you move the bucket ([How to move a bucket to another backend](move-a-bucket-between-backends.md)).

## The Kubernetes operator (2.1.0)

Operator 0.3.24 and later need a new ClusterRole and a new custom resource definition:

- The ClusterRole allows `patch` on Secrets. The operator adds the config DB key (`dbKey`) to an existing `<name>-bootstrap` Secret that does not have it. With the old ClusterRole, that request got `403`, so every reconcile failed and the operator changed nothing in the cluster.
- The ClusterRole allows the operator to manage NetworkPolicies, for the new `spec.router.networkPolicy` field.
- The custom resource definition refuses a change of `spec.storage` after you create the resource, because a StatefulSet refuses a change to its volume claim templates.

Apply the new `operator/deploy/crd.yaml` first, and then the new `operator/deploy/operator.yaml`. The second file holds the ClusterRole and the operator image, so you get them together ([How to scale out with the Kubernetes operator](scale-out-with-the-kubernetes-operator.md#1-install-the-operator)).

## Every upload must declare its length (2.2.0)

The proxy now reserves memory or spool space for an upload body before it reads the body, so it must know the length of the body first. A `PutObject` request that declares no length gets `411 MissingContentLength`, as on S3. A request declares the length in `Content-Length`, or, for an aws-chunked body, in `x-amz-decoded-content-length`. A body that is sent with plain `Transfer-Encoding: chunked` declares neither. The AWS SDKs and the usual S3 tools always send the length, so only a hand-written client can be affected.

A browser form upload (`POST /{bucket}` with `multipart/form-data`) changes in two ways:

- **The form must declare its length** in `Content-Length`, or it gets `411 MissingContentLength`.
- **Every field that the upload needs must come before the file.** The proxy reads the form as a stream and ignores the fields after the file, as S3 does. A form that sends `key`, `policy`, `x-amz-signature` or `x-amz-meta-*` after the file now fails, or stores the object without that metadata. The AWS SDKs and the embedded browser put the file last.

A field other than the file can be at most 64 KiB, else the form gets `400 InvalidArgument`. The same refusal applies on each side of the file separately when its fields, with their names, hold more than 1 MiB, or when it has more than 1,000 fields. See [How the proxy reads an upload body](../reference/s3-api-compatibility.md#how-the-proxy-reads-an-upload-body).

## Size the spool for large uploads (2.2.0)

Before this release, the proxy read the whole body of a `PutObject` request into memory. It now reads a body larger than `DGP_SPOOL_THRESHOLD_BYTES` (16 MiB by default) into a file in the spool directory (`DGP_SPOOL_DIR`), and it reads a smaller body into memory while the upload memory budget (`DGP_INGEST_MEMORY_MAX_BYTES`, 1 GiB by default) has room for it. Every multipart part now goes into a relay file in the spool too, also for an upload that can become a delta. So concurrent large uploads now use disk instead of memory. Check these points before you upgrade:

1. **Put `DGP_SPOOL_DIR` on a real disk.** Each large upload holds about its own size in the spool until it is stored, and twice that in a bucket that the proxy encrypts, because the encrypted copy is written to the spool too. Do not use a tmpfs or a Kubernetes `emptyDir` without a size limit, because those use memory or can fill the disk of the node.
2. **Set `DGP_SPOOL_MAX_BYTES` (default 16 GiB in 2.2.0; `auto` since 2.2.1, see [the spool and upload limits follow the disk](#the-spool-and-upload-limits-follow-the-disk-221)) for the large uploads that arrive at the same time.** An upload whose declared size is larger than this budget gets `400 EntityTooLarge` before its body is read, and the message names `DGP_SPOOL_MAX_BYTES`. In a bucket that the proxy encrypts, the body and its encrypted copy must fit together, so the largest upload there is about half of the budget. A copy of a large delta object holds the spool file of its source while it writes the destination, so it needs about twice its size.
3. **Check your largest multipart object.** One multipart upload can hold at most `DGP_SPOOL_RELAY_UPLOAD_MAX_BYTES` of spool space, which is half of `DGP_SPOOL_MAX_BYTES` by default (8 GiB with the default budget). A larger multipart object gets `400 EntityTooLarge`, with a message that names the variable. Raise `DGP_SPOOL_MAX_BYTES`, or set `DGP_SPOOL_RELAY_UPLOAD_MAX_BYTES`, if you upload larger objects. A single part larger than 5 GiB (the S3 limit) or larger than `max_object_size` now gets `400 EntityTooLarge` before the proxy reads it.
4. **Check the total of open multipart uploads.** The default of `DGP_MAX_TOTAL_MULTIPART_BYTES`, the spool space that all open uploads may hold together, is now half of `DGP_SPOOL_MAX_BYTES` instead of `max_object_size × DGP_MAX_MULTIPART_UPLOADS / 4`. With the default spool of 16 GiB, the total drops to 8 GiB (it was 2,500 GiB with a `max_object_size` of 10 GiB). So two concurrent uploads of 5 GiB each can get `503 SlowDown` on their later parts, and an upload that a client abandons holds its share until the idle sweep removes it, which can take up to about 65 minutes. Size the spool for the uploads that are open at the same time, or set `DGP_MAX_TOTAL_MULTIPART_BYTES`.
5. **Give the spool a directory of its own.** The proxy creates `DGP_SPOOL_DIR` with mode `0700`. At startup, it sets an existing directory that only its group can write to (one made under umask `002`) to `0700`. A directory that another user owns, or that all users can write to (such as `/tmp` itself), now stops the proxy at startup with an error that names it.

A large upload that finds the spool budget full waits for space, up to `DGP_SPOOL_ACQUIRE_TIMEOUT_SECS`, before the proxy reads its body. That wait counts toward the request timeout of 300 seconds. The [capacity planning reference](../reference/capacity-planning.md#memory) shows how to size the memory and the spool disk.

## IAM conditions on a key that the request does not have (next release)

The next release moves the policy engine to `iam-rs` 0.15, which follows the AWS rule for a key that a request does not have: a negated operator such as `StringNotLike` is true for such a request. The keys `s3:prefix`, `s3:delimiter` and `s3:max-keys` exist only on LIST requests. An Allow rule with a negated condition on one of them would therefore grant every read, write and delete that the rule's actions and resources cover.

The proxy refuses such an Allow rule when you save it, and a stored one grants nothing. The proxy logs a warning that names the user or group, the rule and the key. Before you upgrade, rewrite each such rule in one of two ways:

- Write a positive condition, for example an Allow on `list` for `db-archive` with `StringLike` on `s3:prefix` and the prefixes that the user may list.
- Put the negated condition in a Deny rule, for example a Deny on `list` for `db-archive` with `StringNotLike` on `s3:prefix` `"home/dana/*"`, as in [How to restrict access with conditions](restrict-access-with-conditions.md).

A Deny rule with a negated condition now also applies to requests that do not carry its key. Check each such Deny rule too: a Deny on `read` with `StringNotLike` on `s3:prefix` now refuses every `GetObject` request.

## IAM documents refuse unknown fields (next release)

The next release refuses a field that it does not know in a permission, a user, a group, an external provider or a mapping rule. Before, the proxy dropped such a field without a warning. A misspelled `conditoins` therefore stored a rule with no condition, which granted more than its text. The check applies to the admin API, the declarative IAM document, the config file and the `iam.json` file of a backup.

A condition on a key that the proxy does not set is refused too. The proxy sets only `aws:SourceIp`, `s3:prefix`, `s3:delimiter` and `s3:max-keys`. A stored rule with another key is contained: an Allow rule grants nothing, a Deny rule applies without its condition, and the proxy logs a warning that names the user or group and the rule.

Before you upgrade, run `deltaglider_proxy config lint` on the new binary with your config file. A config file with an unknown field does not start, and the error names the field and its path. Fix the spelling, or remove the field. Backups and exports that the proxy wrote hold no unknown fields, so they restore as before.

## Admin request bodies, query strings and config documents refuse unknown fields (next release)

The next release refuses a field that it does not know in every admin API request body, in the query string of every admin API route that reads one, in the `params` of a job start, and at every level of a config document. Before, the proxy dropped such a field without a warning. A copy job with a misspelled `no_overwrit` therefore replaced an object at the destination, and a misspelled field of a replication rule kept its default value. The check covers the section writes, the document apply and validate requests, `config lint` and the config file.

Before you upgrade, run `deltaglider_proxy config lint` on the new binary with your config file. A config file with an unknown field at any level, for example in a replication rule or a lifecycle rule, does not start, and the error names the field and its path. Fix the spelling, or remove the field. Check the scripts that send requests to the admin API in the same way: a request with an unknown field or query parameter answers `400`, and the message names it. A request that sends a body without `Content-Type: application/json` to an endpoint whose body is optional answers `415`.

## A dropped request stops its work (next release)

An S3 request is stateless: when the client drops the connection or the request times out, the proxy stops the work of that request. Release 2.2.1 ran a `DeleteObjects` batch and the store of a `CompleteMultipartUpload` on a task that went on after the request ended. The next release runs them inside the request, so a dropped connection stops them.

- A dropped `CompleteMultipartUpload` stops its store, and the upload is open again. The client sends the same Complete again, and it completes the upload. When the drop came after the backend stored the object and before the proxy answered, the object is already there: the retry finds it, because the object carries the id of its upload in an internal `dg-` metadata key that no client sees. The retry confirms it (the bucket usage is counted again, and the `ObjectCreated` event is queued) and answers `200`, also with `If-None-Match: *`. An object of another write, even with the same bytes, is never confirmed. The `ObjectCreated` event of a Complete that a client cut can be lost, as for `DeleteObjects`: the proxy queues events at most once.
- A dropped `DeleteObjects` stops after the keys that it already deleted. The later keys stay, and the client sends the request again. A cut between the delete of a key and its event loses that event. A replication walk repairs the deletes that a mirror missed.
- A `CompleteMultipartUpload` that answers `200` at once and sends spaces keeps its request slots (the global limit and the share of its backend) until the answer ends.
- A stop waits up to 15 seconds for such work, at the same time as it waits for a running maintenance job, so it takes up to 45 seconds. A second `SIGTERM` or Ctrl-C ends that wait at once. Keep `terminationGracePeriodSeconds` and `stop_grace_period` at 60 seconds: the Kubernetes default of 30 seconds is shorter than a stop.

## Kubernetes: the spool, the update strategy and the stop (2.2.0)

- **The spool budget follows the size of `/tmp`.** The spool lives in `/tmp`, which is an `emptyDir`, and the kubelet evicts a pod whose `emptyDir` grows past its size limit. So the Helm chart now sets `DGP_SPOOL_MAX_BYTES` to three quarters of `tmp.sizeLimit` (1.5 GiB with the default `2Gi`), and `tmp.sizeLimit` must now be given in `Mi` or `Gi`. Raise `tmp.sizeLimit` for larger or more concurrent uploads ([Size `/tmp` for the spool](deploy-on-kubernetes.md#size-tmp-for-the-spool)). The operator gives `/tmp` a size limit of 8 GiB (it had none) and sets `DGP_SPOOL_MAX_BYTES` to 6 GiB.
- **One process per state directory.** The proxy now takes a lock on the folder of `deltaglider_config.db`. A second process on the same folder waits up to `DGP_STATE_LOCK_WAIT_SECS` (default 60 seconds) and then exits with a message that names the folder. A rolling update starts the new pod while the old pod still runs, so a deployment with one shared volume needs `updateStrategy.type: Recreate`. The Helm chart now sets it. Or give each replica its own volume.
- **Set `terminationGracePeriodSeconds` to at least 60.** A stop now takes up to 40 seconds: up to 10 seconds each for the running requests, a running maintenance job, the event outbox, and the work on the blocking threads (`DGP_SHUTDOWN_TIMEOUT_SECS`, default 10). The Helm chart sets 60. With Docker, stop the container with `docker stop -t 60`, or set `stop_grace_period: 60s` in a compose file.

## More reasons for a boot to fail (2.2.0)

- **A locked state directory.** A second process on the same state directory exits after the wait of `DGP_STATE_LOCK_WAIT_SECS`, as the previous section describes. Outside Kubernetes, this happens when a systemd unit or a container starts the new process before the old one stopped, or when two proxies point at the same directory.
- **A bootstrap password hash that the proxy cannot keep.** A proxy without a terminal that generates its bootstrap password, and cannot write the hash to `.deltaglider_bootstrap_hash`, now exits, because the admin password would be lost at the next start. Make the working directory of the proxy writable, or set `DGP_BOOTSTRAP_PASSWORD_HASH`.
- **A `0` in a count that cannot be zero.** A `0` in `advanced.blocking_threads`, `advanced.codec_concurrency` or `advanced.filtered_list_max_engine_pages` (or in `DGP_BLOCKING_THREADS`, `DGP_CODEC_CONCURRENCY` or `DGP_FILTERED_LIST_MAX_ENGINE_PAGES`) now stops the proxy at startup with an error that names the setting. Before, `blocking_threads: 0` made the proxy panic at startup, `codec_concurrency: 0` answered every delta PUT with `503`, and `filtered_list_max_engine_pages: 0` made every filtered LIST fail. Remove the `0`. Other `DGP_*` timeouts and counts that a `0` would break, for example `DGP_REQUEST_TIMEOUT_SECS`, `DGP_MAX_CONCURRENT_REQUESTS`, `DGP_CLOCK_SKEW_SECONDS` and `DGP_SESSION_TTL_HOURS`, are now read as `1`.

## Readiness and the coordination bucket (2.2.0)

`GET /_/ready` now answers `503` in two more cases, because the S3 API of such a node cannot serve requests. The first is a config DB that no key opens: the body then says `config_db: "key_mismatch"`. The second is a spool directory in which the proxy cannot make a file: the new `spool` field then says `unusable` instead of `ready`. A Kubernetes Service sends no traffic to a node that answers `503`, so reach the recovery wizard of such a node through `kubectl port-forward pod/<name> 9000:9000` ([Admin API reference](../reference/admin-api.md)).

A proxy with a `config_sync_bucket` used to stop when its boot probe could not reach the coordination bucket. It now starts, but it does not write to that bucket until a background probe proves that the bucket supports atomic conditional writes: the lease, the reference lock, the encryption witness and the upload of the synced config DB wait. In that time, a delta PUT answers `503 ServiceUnavailable`, because it needs the reference lock, and a write to a bucket with an encryption witness answers `503 SlowDown`. When a probe proves the bucket, these writers open without a restart. After two probes in a row that prove that the bucket has no atomic conditional writes, the proxy drains its requests and stops with exit code 1 ([Backend capability validation](backend-capability-validation.md)).

## Event delivery sends more per tick (2.2.0)

`advanced.event_delivery.batch_size` used to be the most events that one tick claimed. Now a tick claims one batch of `batch_size` rows after the other, for as long as the last batch was full and more than half of its rows were delivered, and for up to one `tick_interval`. Raw webhooks get up to 8 posts at the same time. So if you set a small `batch_size` with a long `tick_interval` to protect a slow receiver, that receiver now gets continuous traffic while many events wait. Set a lower `batch_size`, and put a rate limit in front of the receiver if it cannot take this load ([Event log reference](../reference/event-outbox.md)).

## Outbound requests and the SSRF guard (2.2.0)

- **Webhook, Slack and OIDC requests no longer use an environment proxy.** These requests ignore `HTTP_PROXY`, `HTTPS_PROXY` and `ALL_PROXY`, and they connect directly. A deployment that reaches a webhook, Slack or an identity provider only through an egress proxy must allow a direct route to those hosts, or filter the traffic on the network instead.
- **An S3 endpoint name that resolves to a loopback address needs `allow_local: true`.** This applies, for example, to an `https` endpoint that reaches a TLS sidecar or a tunnel through `/etc/hosts` or `hostAliases`. Without `allow_local: true`, every request to that backend fails with "SSRF guard: … resolved only to refused address(es)". When another backend answers, the proxy still starts; when that backend is the only one, the boot backend probe (`DGP_BOOT_BACKEND_PROBE`, default `enforce`) stops the proxy at startup. Set `allow_local: true` on that backend. Link-local addresses and the cloud metadata endpoints are refused, also with `allow_local: true`.

## The jobs database keeps `-wal` and `-shm` files (2.2.0)

`deltaglider_jobs.db` now runs in write-ahead-log mode, so next to it the proxy keeps `deltaglider_jobs.db-wal` and `deltaglider_jobs.db-shm` while it runs. The newest commits can be only in the `-wal` file, so a copy of `deltaglider_jobs.db` alone can miss them, and a file copy while the proxy runs can be inconsistent. Back up the three files with the proxy stopped, or take a snapshot of the whole volume at one instant ([How to back up and restore](back-up-and-restore.md)). The proxy user must be able to create these two files in the folder of the database.

The jobs database also commits without waiting for the disk, except for the commits that an effect which cannot be undone depends on, such as the claim of an outbox batch before the posts. So a power loss can lose the last job commits: a lost append to the outbox is a lost event, and a lost settle is a delivery that the proxy sends again.

## The session cookie has a new name over HTTPS (2.2.0)

Where the admin session cookie is `Secure` (TLS at the proxy, a trusted `X-Forwarded-Proto: https`, or `DGP_SECURE_COOKIES=true`), its name is now `__Host-dgp_session`. Where the cookie is not `Secure`, the name stays `dgp_session`. An explicit `DGP_SECURE_COOKIES` decides in both directions. Sessions live in memory, so every session ends at the restart of the upgrade anyway, and users sign in again. Only a tool that reads the cookie by its name, such as a script or a load balancer rule, needs the new name ([How to serve TLS](serve-tls.md)).

## A coordination bucket that the backend refuses stops the boot (2.2.1)

The boot probe of the coordination bucket (`config_sync_bucket`) separates two kinds of failure. When the backend answers the probe's first write with an S3 error that no retry changes (`NoSuchBucket`, `InvalidAccessKeyId`, `SignatureDoesNotMatch`, `AccessDenied` and similar), the proxy exits with code 1 and a message that names the bucket and `config_sync_bucket`. Fix the bucket name or the backend credentials, then start the proxy again. A bucket or an access key that was made a moment ago can take time to reach the whole store, so for `NoSuchBucket`, `InvalidAccessKeyId`, `SignatureDoesNotMatch` and `AccessDenied` the proxy tries again every 5 seconds for up to 30 seconds before it exits, and logs each try.

An answer that a later attempt can change does not stop the boot: no answer (a timeout or a connection error), a `5xx`, a throttling answer, a `408` or `429`, an expired token, a redirect that a retry resolves, a full store or an account over its quota (`QuotaExceeded`, `507`), and any `3xx` or `4xx` answer without an S3 error body (a gateway or a firewall in front of the store). The proxy then starts and keeps probing in the background. A running proxy never exits because of a later refusal: it stays up, and it logs each change of the verdict, and again about every 10 probes while the bucket stays unproven. The log lines name the bucket and `config_sync_bucket`.

While the probe has no answer, `GET /_/ready` shows `coordination: "unproven"`. This is information only. The node stays ready: reads and passthrough writes work, and a delta write answers a retryable `503`. A restart of every node during a short outage of the store therefore leaves a Service with endpoints.

## IAM users wait for the first good sync (2.2.1)

A node with a `config_sync_bucket` does not know whether its local IAM database is current until one sync ends well: a peer may have removed a user since the last run. Until then, every request that the proxy judges against that database gets `503` (retryable) with a neutral message. These are: a request that signs with an IAM user's key (header, presigned URL and browser form upload), a login with an IAM access key (`login-as`), a browser connect, an OAuth sign-in, and an admin session of an IAM user (it is not an admin session until the database is confirmed). Requests that read no IAM database are served: a public prefix, a CORS preflight, the `HEAD /` probe, a request with the bootstrap key pair on a node that has no IAM users, open access, and an admin session that was opened with the bootstrap password. On a node that has IAM users, the bootstrap key pair is not an S3 credential. A node whose IAM mode is `declarative` takes its users from the config file and is confirmed from the start.

`GET /_/ready` answers `503` with `iam_sync: "unconfirmed"` only while the node refuses IAM users in this way. A node with no IAM users, or with the override below, stays ready. The sync client is built without any request to the store, so a build error always comes from the config: a `config_sync_bucket` on a filesystem backend, a coordination backend without static keys, or an endpoint that the proxy refuses. The proxy then logs a warning that names `config_sync_bucket`, runs with the sync off (as when no bucket is set), and serves the local IAM database. It does not retry, because a retry would repeat the same error. Fix the backend and restart. The poll runs every 5 to 60 seconds until a pull ends well, then every 5 minutes.

A pull that the store answers but that this release cannot use also counts as confirmed, so that a whole fleet is not held out of service by a copy that no retry changes. This is the case for a copy from a newer release (after a downgrade, the copy in the bucket has a newer schema) and for a copy that the proxy refuses as a rollback by its sync generation. A copy from a release before the sync generation existed is judged by the age of its rows, with a tolerance of 5 minutes; that is a guess, so such a refusal leaves the database unconfirmed. The node serves its local IAM database, it logs an error that names the cause (about every 10 minutes), and `GET /_/api/admin/config/sync` shows the pull error. The local database and the bucket are then not in step: upgrade this node again, or restore the bucket from a backup. A copy that cannot be read or opened, a wrong `DGP_CONFIG_DB_KEY` and a store that does not answer leave the database unconfirmed.

To serve the local IAM database before a sync confirms it, set `DGP_IAM_SERVE_UNCONFIRMED=true` and restart. Use it for a single instance that must restart while the sync bucket is down. The trade-off: a user that a peer removed since the last run can still sign in on this node until a sync ends well. `/_/ready` then shows `iam_sync: "unconfirmed_override"` and answers `200`. A good sync ends the unconfirmed state, and the override then has no effect. The proxy logs this variable in a warning at start when the database is unconfirmed.

## An admin password restore ends the other admin sessions (2.2.1)

Every change of the bootstrap hash ends the admin sessions that were opened with the previous password. This includes a password change, a backup restore that brings back another admin password (mode `full`), and the roll-back of a failed restore. The session that makes the change stays signed in. Every other session gets `401` and must sign in again with the current password.

## A backend host that resolves only to refused addresses stops the start (2.2.1)

An S3 endpoint whose name resolves only to loopback needs `allow_local: true` on its backend (or `DGP_BACKEND_ALLOW_LOCAL=true`), and a link-local or metadata address is refused also with `allow_local`. At start the proxy now resolves the endpoint host of every S3 backend, all at once, under a deadline of 5 seconds. When every address of a host is refused, the proxy exits with a message that names the backend, the host and the setting `allow_local`. This includes a backend that is defined but that no bucket uses. A config apply does the same check for the backends that it adds or changes, and refuses the apply. A name that does not resolve in time says nothing here, because DNS can come up later. `allow_local` permits plain `http://` endpoints, and endpoints on private or internal hosts (loopback, RFC 1918 addresses and in-cluster names). It never permits link-local or cloud-metadata addresses.

## Webhook, Slack and OIDC requests can use the system proxy (2.2.1)

By default, webhook, Slack and OIDC requests connect directly and ignore `HTTP_PROXY`, `HTTPS_PROXY` and `ALL_PROXY`. A deployment whose only way out is an egress proxy can set `DGP_OUTBOUND_USE_SYSTEM_PROXY=true`. The trade-off: the egress proxy resolves the target name, so the proxy cannot check the address that the request reaches. Only the check of the URL text (no literal private, loopback or metadata address) still applies. `NO_PROXY` applies when the option is on, but the check of the address is off for every request of these clients, also for a host that `NO_PROXY` lists and for a host that no proxy serves. Use the option only when the egress proxy filters its own targets. The proxy reads the variable once at start, so restart it after a change.

## The spool directory is private after a re-creation (2.2.1)

When something removes the spool directory while the proxy runs, the proxy makes it again with mode `0700`, whatever the umask of the process.

## Deploys, readiness and jobs (2.2.1)

- **A deploy must stop the old process before it starts the new one.** The proxy keeps a lock on its state directory (the folder of `deltaglider_config.db`). A process that starts while the old one still runs waits up to `DGP_STATE_LOCK_WAIT_SECS` (60 seconds by default) and then exits. Its error now names the process id of the holder when it is known, and says how to fix the deploy. Docker Compose stops the old container before it starts the new one when you run `docker compose up -d` after a change. Some platforms start the new container before they stop the old one (a rolling update). That works while the overlap stays shorter than `DGP_STATE_LOCK_WAIT_SECS`; the new process waits for the lock. If the old container stays longer, raise the wait or make the platform stop the old container first. The file `.deltaglider.holder` next to the lock file records the holder as `pid`, host name and start time (the proxy replaces it by a rename, so it is never half written); the pid is the one inside the holder's container, often 1. On a file system without file locks (some network file systems) the proxy logs a warning and holds no lock, so it cannot tell whether another process uses the directory. On Kubernetes, use `strategy: Recreate` for a Deployment with one shared volume (the Helm chart does). The operator uses a StatefulSet in which every pod has its own volume, and Kubernetes stops a pod before it starts the pod with the same name, so the operator needs no change.
- **`--set-bootstrap-password` refuses while a server runs, when it must re-encrypt the config DB.** A config DB from before the separate key still opens with the old bootstrap hash. The command then re-encrypts the database with the config DB key. A re-encrypt replaces the file, so a running server would keep writing to the old file and lose those writes. The command now takes the same state directory lock as a server and exits with a message when a server holds it. Stop the server, run the command again, and start the server. A database that already opens with the config DB key needs no re-encrypt, so the command works while a server runs.
- **Set the readiness probe `timeoutSeconds` to 5 or more.** `GET /_/ready` now runs its checks at the same time and answers within 3 seconds at the latest, where it ran them one after the other. The Helm chart (`probes.readiness.timeoutSeconds`) and the operator now set 5, because the Kubernetes default of 1 second can fail a healthy pod. If you wrote your own probe, set 5 or more. A database lock or the spool check that is not done after 3 seconds counts as failed. The live backend probe (used when the health loop is off) runs to its end in the background, whatever `DGP_READY_TIMEOUT_SECS` and `DGP_READY_RETRIES` make it take, and `/_/ready` answers from its last verdict while it runs.
- **A locked node says how to reach the recovery wizard.** When no key opens the config DB, `/_/ready` stays `503` so that the Service sends no S3 traffic to a node that answers `503` to every request. The S3 `503` message and the Kubernetes guides now name the way in: `kubectl port-forward pod/<name> 9000:9000`, then open `http://localhost:9000/_/admin`.
- **A migrate job stops when it cannot save its progress.** The job saves its phase with a durable commit before the flip and before it deletes the source. When that save fails (for example because the disk is full) before the flip, the job stops with a transient failure, retries a few times, and then fails and releases the write gate of the bucket. When it fails after the flip, the job waits and runs again later, and the bucket stays write-gated until the jobs database recovers (the log has a warning, and an error at every 10th stop). It went on before, and a power loss after the flip could then resume the job at an earlier phase and delete the data on the target. A job that resumes after the flip now never deletes the staged copies on the target: no unwind runs while the live config routes the bucket to the target.
- **The start-up sweep keeps a file of an older release with metadata.** Releases before 2.0 accepted the key `.tmpAb12Cd` and stored it under that file name. The sweep that removes dead temporary files now removes a file with such a name only when it is older than an hour and has no proxy metadata. A file with such a name and with metadata stays. A foreign file without metadata (not stored by the proxy) that is named `.tmp` and six letters or digits, and is older than an hour, is still removed.

## A listing shows the original size of every delta (2.2.1)

On an S3 backend, a delta object that an older release stored has no listing facts, which are the small index objects under `.dg/facts/` that let a listing show the original size without a `HEAD` request. Before 2.2.1, the first listing that met such a delta showed its stored (compressed) size and healed the delta in the background. Since 2.2.1, that listing sends one `HEAD` request for the delta, shows the original size, and writes the facts, so every later listing, on every node, needs no `HEAD` request.

This also applies to a plain bucket on a backend that holds an encryption key for another bucket. Before 2.2.1, the proxy ignored the listing facts of every bucket on such a backend, so the old deltas of the plain bucket listed their stored size on every listing. Now a bucket that no key can have sealed reads its listing facts and heals the missing ones. Such a bucket writes plaintext, has no key or legacy key of its own, and its backend has no key or legacy key (the keys of other buckets do not count); this is the case of your plain buckets next to an encrypted bucket on one backend. A bucket that encrypts, that stopped encrypting and still has a legacy key, or that has `encryption: {mode: none}` on a backend that has a key, ignores them and lists from its encrypted listing tokens. The last kind lists an old delta without a token with its stored size. In every bucket, a listing token wins over a listing fact for the same stored object.

Only a client listing sends these `HEAD` requests. A folder listing in the admin interface, a filter preview, a delete job, a migration, a replication or parity scan and the bucket check at a conversion start send none: their pages list a delta that has no facts with its stored size and heal it in the background.

The first listing of an old bucket is therefore slower, and it sends many `HEAD` requests. The proxy sends at most 10 at the same time and waits at most 15 seconds for each page. If the backend does not answer in time, those entries show their stored size once, and the next listing is right. To pay the cost once, before clients list the bucket, run a metadata backfill on it (**Storage → Jobs** → **New job** → **Heal metadata…**, or `POST /_/api/admin/jobs` with the kind `backfill-metadata`). The job now also writes the missing listing facts of the deltas in the bucket. The metric `deltaglider_listing_facts_misses_total` shows how many entries a listing found without facts.

## A quota scan is trusted only when no write sat between its commit and its accounting (2.2.1)

The quota check of a bucket without a trusted size starts a scan of the bucket, and a scan that ends well becomes the trusted size, so that later checks read one counter and start no scan. A write stores its object first and adds its size to the counter a moment later. Before 2.2.1, a scan that listed the object in that moment was trusted as it was, and the write then added its size on top: the first write to a quota bucket counted twice, and the quota stayed closed, also after a delete, until an operator ran a Refresh. Since 2.2.1, a scan becomes the trusted size only when no write sat between its storage write and its accounting when the scan ended, and no write recorded a change while the scan ran. A write counts from the moment it takes the lock of its object (or of its deltaspace) until it has added its size, so it counts for the whole time that it holds that lock. A client upload that is still receiving its body holds no lock yet and does not count. A copy holds the lock of its destination while it reads its source, so a replication or lifecycle copy counts for its whole copy, however long the source takes to read. The scan that a write starts often ends inside that write, so the proxy repeats such a scan, at most twice, after the writes ended (each repeat waits at most one second for the writes in that moment to end). The first scan publishes its snapshot at once, as before, and the repeats replace it. Each repeat is a full listing of the bucket, so a quota check that triggers a scan costs at most two extra listings; the scan slots are free while the proxy waits. A bucket that has a write in that moment all the time keeps the last snapshot of the scanner, as before, and the usage Refresh of the admin API follows the same rule. You change nothing; a counter that was wrong before the upgrade is repaired by a Refresh.

## A stop waits for detached work (2.2.1, removed in the next release)

The next release removes this wait: see the section above. Release 2.2.1 behaves as follows. A `DeleteObjects` batch and the store of a `CompleteMultipartUpload` run on after their request ends, so that a client disconnect cannot cut an object in half. When the proxy gets the stop signal, it stops accepting requests and then waits for this work, up to 15 seconds. When the 15 seconds pass, it logs a warning with the number of tasks that it cut, and the clients retry those requests. A stop takes up to 55 seconds: 10 for the running requests, 15 for detached work, 10 for a maintenance job, 10 for the event outbox and `DGP_SHUTDOWN_TIMEOUT_SECS` (default 10) for blocking work. A `terminationGracePeriodSeconds` or `stop_grace_period` of 60 seconds, as the Helm chart, the operator and the compose example set, still holds. Keep it at 60 or more.

## Every new reason for a boot to fail (2.2.0 and 2.2.1)

A proxy that used to start with your configuration can now exit at start for the reasons below. The proxy prints the reason before it exits. The command `deltaglider_proxy config lint` finds the first reason without a start. The others depend on the host, the network or the backend, so only a start shows them.

- **A `0` in a count that cannot be zero (2.2.0).** The settings `advanced.blocking_threads`, `advanced.codec_concurrency` and `advanced.filtered_list_max_engine_pages`, and the variables `DGP_BLOCKING_THREADS`, `DGP_CODEC_CONCURRENCY` and `DGP_FILTERED_LIST_MAX_ENGINE_PAGES`, each break the proxy when they are `0`. A `0` made the proxy panic at start, answer every delta write with `503`, or fail every filtered listing. The proxy now refuses to start with such a value, so remove the `0`.
- **An S3 backend whose name resolves only to refused addresses (2.2.1).** The proxy looks up the endpoint name of every S3 backend at start. When every address is loopback without `allow_local`, link-local or a cloud metadata address, no request to that backend can succeed, so the proxy exits. A backend that no bucket names counts too, because the proxy lists the buckets of every backend. Set `allow_local: true` on the backend if it is a local or in-cluster endpoint, fix the DNS name, or remove the backend.
- **A second process on the same state directory (2.2.0).** The proxy takes a lock on the folder of `deltaglider_config.db`. A second process on that folder waits for `DGP_STATE_LOCK_WAIT_SECS` (60 seconds by default) and then exits. Stop the old process before the new one starts, raise the wait, or give each replica its own volume.
- **A spool directory that is not private (2.2.0).** The proxy exits when `DGP_SPOOL_DIR` is owned by another user, is writable by all users (such as `/tmp` itself), or is a place where it cannot make a file. Give the spool a directory of its own, or run `chmod 700` on it.
- **A bootstrap password hash that cannot be kept (2.2.0).** A proxy without a terminal that makes its bootstrap password must write the hash to `.deltaglider_bootstrap_hash`, or the password is lost at the next start. When it cannot write the file, it exits. Make the working directory writable, or set `DGP_BOOTSTRAP_PASSWORD_HASH`.
- **A coordination bucket that the backend refuses (2.2.1).** When the first write of the boot probe of `config_sync_bucket` gets an S3 error that no retry changes (a missing bucket, an unknown access key, a wrong signature, no right to write), the proxy retries for 30 seconds and then exits. Release 2.2.0 started with a warning in this case, and every coordination writer then refused to write. Fix the bucket name or the credentials of the backend.

A coordination bucket that the boot probe proves to have no atomic conditional writes also stops the boot. This is not new: release 2.1.0 did the same. Release 2.2.0 changed two things. A probe that could not run (no answer) no longer stops the boot. A running proxy now also exits, with code 1 after it drains its requests, when its background probes prove twice in a row that the bucket has none; release 2.1.0 had no such exit. Use a bucket on a backend with conditional writes, or remove `config_sync_bucket` ([Backend capability validation](backend-capability-validation.md)).

Three of these reasons stop a configuration that started before: the spool directory, the backend name that resolves to a refused address, and the coordination bucket that the backend refuses. They stay fatal. The proxy lists the buckets of every backend, so a backend that cannot be reached fails requests in another place if the start does not stop. A coordination bucket that the backend refuses leaves the lease, the reference lock and the config sync without a store. If you see no safe way to change one of them, start the previous version and report the case.

## The config file must use the sectioned shape (next release)

Earlier releases loaded a config file in two shapes. The sectioned shape puts every field in one of four sections: `admission`, `access`, `storage` and `advanced`. The flat shape put the fields at the root of the document, for example `listen_addr:` and `buckets:`. The next release loads only the sectioned shape. A flat file stops the start, and the error names each root field and the section that it belongs in.

Convert the file before you upgrade:

1. Run `deltaglider_proxy config lint deltaglider_proxy.yaml` with the new binary.
2. The command prints the converted document on standard output. Every `${env:NAME}` reference stays as you wrote it, but the comments are not kept.
3. Save the output as the new config file, and run `config lint` again. It now reports `ok`.

A file that the admin UI saved is already sectioned, because every save writes the canonical shape.

## One list of backends (next release)

Earlier releases had two ways to write a backend. The single backend was `storage.backend`, with its encryption in `storage.backend_encryption`. The list was `storage.backends`, with the encryption of each backend in its own `encryption` field. When the list had an entry, the proxy ignored the single backend. The next release has only the list. A file with `storage.backend` or `storage.backend_encryption` stops the start, and the error says where the fields go.

The shorthand stays. `storage.filesystem: <path>` and `storage.s3: <url>` with their companion fields are a short way to write one backend that is named `default`. The shorthand cannot carry an encryption block, and you cannot write it beside `storage.backends`.

Convert the file before you upgrade:

1. Run `deltaglider_proxy config lint deltaglider_proxy.yaml` with the new binary.
2. The command prints the converted document on standard output. The single backend becomes the entry `name: default` of `storage.backends`, and its encryption becomes the `encryption` of that entry. The name `default` keeps the storage identity of the backend: the reference locks, the key ids and the conversion markers stay the same. Every `${env:NAME}` reference stays as you wrote it, but the comments are not kept.
3. Save the output as the new config file, and run `config lint` again. It now reports `ok`.

A file that has `storage.backend` or `storage.backend_encryption` beside a non-empty `storage.backends` cannot be converted. The proxy stored no data on that single backend: it used an S3 `storage.backend` only to host `advanced.config_sync_bucket`. The next release finds the backend of the sync bucket like the backend of any other bucket: a `backend:` route under `storage.buckets.<sync bucket>`, otherwise `default_backend`. If the sync bucket lived on the single backend, add that backend to `storage.backends` under a new name, such as `aws-dr`, and route the sync bucket to it. Then delete `storage.backend` and `storage.backend_encryption`, and convert the file again.

The environment variables keep their names. `DGP_ENCRYPTION_KEY` and `DGP_SSE_KMS_KEY_ID` set the encryption of the backend named `default`. `DGP_DATA_DIR`, `DGP_S3_ENDPOINT` and `DGP_S3_REGION` replace the definition of the backend named `default`. When no backend has that name, the proxy ignores these three variables and prints a warning at start.

A backup that a release before this one made can hold the secrets of the single backend under the names `storage` and `backend_encryption` in `secrets.json`. The next release refuses to restore such a backup, because it would lose the key of the encrypted objects. To restore it, unzip the backup, move the value of `storage` to `storage_backends.default` and the value of `backend_encryption` to `backend_encryption_named.default` in `secrets.json`, convert `config.yaml` with `config lint`, and update the SHA-256 hashes of both files in `manifest.json`. Then zip the files again. You can also restore the backup with the earlier release, upgrade, and make a new backup.

## Sync, then upgrade every instance at the same time: config DB schema v32 (next release)

The next release moves the config DB from schema v30 (release 2.4) to schema v32 when it opens the file. The move adds a `uid` column to the users, groups, and authentication providers, and it gives every existing row an identity that comes from its table and its name. The config sync then matches these rows by their identity, not by their name, so two rows that two instances create with one name stay two rows. [How to run multiple instances](run-multiple-instances.md#3-decide-where-operators-edit-iam) explains the merge.

This ends the config sync with release 2.4:

- A node of the next release migrates a v30 copy from the sync bucket on a temporary file, merges its IAM rows, and then uploads a v32 copy.
- A node of release 2.4 refuses that v32 copy as a copy from a newer release. It keeps its own database, and it does not see the IAM changes of the other nodes until you upgrade it.

Let every instance finish a sync before the upgrade. Make no IAM change for one poll interval (5 minutes), or send `POST /_/api/admin/config/sync-now` to each instance. The move gives two rows with one name the same identity, because the identity comes from the name. When two instances each create a group or a provider with one name and neither copy reaches the other instance before the upgrade, the first merge after the upgrade joins the two rows into one row, as release 2.4 does. Two such users with different access keys stay two users, and one of them is renamed. A row that an instance creates after the upgrade has a random identity, so it never joins another row.

Then stop every instance that shares the `config_sync_bucket`, upgrade all of them, and start them. Before the upgrade, stop the proxy and copy `deltaglider_config.db` and `deltaglider_jobs.db` to a safe place, so that a rollback can start from those copies. Release 2.4 refuses the local v32 file.

In declarative mode, the reconcile gives each user, group, and provider of the document the identity of its name, so every instance computes the same identities. When you switch a sync group from `iam_mode: gui` to `iam_mode: declarative`, switch every instance at the same time.

An IAM backup (`iam.json`) of the next release holds the identity of each user and group (`uid`) and of each provider (`provider_uids`). Release 2.4 refuses such a backup because it does not know these fields: restore it with the next release. A restore matches the rows by identity. A row of the backup whose name or access key another identity holds is skipped, and the result lists it in `other_identities`.

## Upgrade every instance at the same time: config DB schema v30 (next release)

The config DB (`deltaglider_config.db`) of releases 2.2 and 2.3 is on schema v29. It still holds empty copies of the job tables, which live in the jobs database since 2.2. The next release moves the config DB to schema v30 when it opens the file, and the move deletes those tables. A table that still holds rows is deleted too, because no release since 2.2.4 reads them, and the start logs how many rows it deleted.

This ends the config sync with releases 2.2 and 2.3:

- A node of the next release migrates a v29 copy from the sync bucket on a temporary file, merges its IAM rows, and then uploads a v30 copy.
- A node of release 2.2 or 2.3 refuses that v30 copy as a copy from a newer release. It keeps its own database, and it does not see the IAM changes of the other nodes until you upgrade it.

So stop every instance that shares the `config_sync_bucket`, upgrade all of them, and then start them. An older release also refuses the local v30 file. Before the upgrade, stop the proxy and copy `deltaglider_config.db` and `deltaglider_jobs.db` to a safe place, so that a rollback can start from those copies. A config DB below schema v29 still needs release 2.2.3 first, as before.

## The jobs database is converted once (next release)

The jobs database (`deltaglider_jobs.db`) moves to schema v2 at the first start of the next release. Schema v2 keeps every run of every job in one table, so the conversion keeps only the rules:

- **Kept:** the pause flag of each replication and lifecycle rule, the time when it is next due, and its lifetime counters.
- **Dropped:** the run history, the failure lists and the resume cursors. The next run of each rule starts its walk from the beginning.
- **The start is refused while a one-off job is active in the old file.** A queued, running or cancelling re-encrypt, migrate, metadata-backfill or delete job would lose its state. The error names the job, and the file stays as it was. Let the job finish, or cancel it, on the old release, and then upgrade.

The usage counters move into the jobs database too. The first start reads `deltaglider_usage.db`, copies its rows into the jobs database and deletes the file. When the file does not read, the proxy deletes it with a warning, and the next scan of each bucket repairs its counter.

An older release refuses a jobs database on schema v2. A rollback needs the copy of the file that you made before the upgrade.

## Event delivery uses a list of destinations (next release)

The fields `webhook_url`, `webhook_urls`, `webhook_headers`, `format` and every `slack_*` field of `advanced.event_delivery` are removed. Each receiver is now one entry of `advanced.event_delivery.destinations`, with a `name`, a `type` (`webhook` or `slack`), the event kinds that it gets and the objects that it gets. A file with a removed field stops the start, and the error names `destinations`.

Run `deltaglider_proxy config lint deltaglider_proxy.yaml` with the new binary. The command prints the converted document, with one destination for each old receiver. A webhook destination now skips folder markers and the files of the proxy itself, as Slack destinations already did. See [How to send event notifications](send-event-notifications.md).

## Scripts that start jobs or read usage (next release)

The next release starts every one-off job with one request, `POST /_/api/admin/jobs` with `{"kind": "...", "params": {...}}`. The kinds are `delete`, `copy`, `move`, `reencrypt`, `migrate`, `backfill-metadata`, `verify` and `scan` (see [Starting a job](../reference/jobs.md#starting-a-job)). A script that sends one of the removed requests gets `404` or `405`. Change it as follows:

| Removed request | Replacement |
|---|---|
| `POST /_/api/admin/objects/copy`, `/objects/move`, `/objects/delete`, `/objects/delete-jobs` | `POST /_/api/admin/jobs` with the kind `copy`, `move` or `delete`; stop it with `POST /_/api/admin/objects/jobs/:id/cancel` |
| `POST /_/api/admin/jobs/reencrypt`, `/jobs/backfill-metadata`, `/buckets/:bucket/migrate` | `POST /_/api/admin/jobs` with the kind `reencrypt`, `backfill-metadata` or `migrate` and the old body as `params` |
| `POST /_/api/admin/jobs/replication:<rule>/verify` and `/verify/cancel` | `POST /_/api/admin/jobs` with the kind `verify`; stop it with `POST /_/api/admin/jobs/maintenance:<n>/cancel` |
| `/_/api/admin/diagnostics/scan/start`, `/diagnostics/scan/stop`, `/diagnostics/scan/stream`, `/diagnostics/delta-efficiency/scan`, `/usage/scan`, `/usage/refresh` | `POST /_/api/admin/jobs` with the kind `scan`; follow it with `GET /_/api/admin/usage/<bucket>` |
| `GET /_/api/admin/usage/buckets`, `/usage/bucket/:bucket`, `/deltaspace/savings`, `/diagnostics/scan/status` | `GET /_/api/admin/usage` and `GET /_/api/admin/usage/<bucket>?prefix=<folder>` |
| `GET /_/api/admin/iam/version`, `/ext-auth/version`, `/jobs/parity-version`, `/jobs/replication-event-version` | `GET /_/api/admin/versions` |
| `PUT /_/api/admin/config` | `PUT /_/api/admin/config/section/<name>` or `POST /_/api/admin/config/apply` |

The status words of a run change too: a run that ended without errors says `completed` (it said `succeeded`), and a run that ended with failed objects also says `completed`, with a failure count above zero (it said `completed_with_errors`).

## The `deltaglider_proxy s3` commands are removed (next release)

The commands `deltaglider_proxy s3 cp`, `sync`, `rm`, `ls`, `stats`, `verify`, `migrate`, `purge`, `get-bucket-acl` and `put-bucket-acl` are removed. Each of them ran its own copy of the delta engine outside the write lock of the proxy. Use any S3 client against the proxy instead, for example `aws --endpoint-url https://s3.acme.example s3 cp`. To move a bucket to another backend, use the migrate job. The commands `config` and `admission trace` stay.

## A key below a `.dg` directory is hidden and refused (2.2.0, next release)

The proxy keeps its own files in directories named `.dg`: the delta baselines and, on an S3 backend, the listing facts. Since 2.2.0, a request that writes a key with a directory named `.dg` at any depth, or a file named `.dg`, gets `400 InvalidArgument`. Release 2.2.1 listed a key that an older release had stored there, such as `releases/.dg/notes.txt`, and allowed a read and a delete of it. The next release removes that exception. A key below a `.dg` directory is the proxy's own, whoever stored it.

- No listing shows such a key, on an S3 backend or on a filesystem backend.
- `GetObject`, `HeadObject`, `DeleteObject` and a copy of such a key get `400`, as a write does.
- `DeleteBucket` removes such keys when the bucket holds no other key. It no longer answers `409 BucketNotEmpty` because of them.
- A migrate does not meet such a key. It is not copied to the new place, and the migrate never deletes it from the old one, so it stays on the old backend, invisible to the proxy.

Before you upgrade, copy every object that you need from a key below `.dg` to another key, with a release before this one. The new release cannot read the object. The proxy never deletes such a key while the bucket holds other keys, so the object stays on the backend and you can still read it with a tool that does not use the proxy.

## A temporary file named `.tmpXXXXXX` is a user object (next release)

The start-up sweep of a filesystem backend removes only files named `.dg-tmp.*`. Release 2.2.1 also removed an old file named like `.tmpAb12Cd` when it carried no proxy metadata. That name was the temporary name of releases before 2.0. The next release treats it as an ordinary name: a listing shows such a file, and nothing removes it. Remove old files of that name yourself if a release before 2.0 left some in your data directory.

## A name of 255 bytes on every backend (2.2.0)

A file name (the last part of a key) of 250 bytes or more is stored as a whole object, never as a delta, on every backend. A delta is stored under the file name plus `.delta`, which must stay within the 255 bytes that a file system allows for a name, and the proxy uses one rule for all backends so that a bucket can move between a filesystem and an S3 backend. The object is stored and read as before, but it takes no savings. Before, the second upload of such a delta-eligible name failed with `400 KeyTooLongError`.

## `CopyObject` judges `If-Match` and `If-None-Match` of the destination (2.2.1)

A `CopyObject` request with `If-None-Match: *` now gets `412 PreconditionFailed` when the destination key exists, and one with an `If-Match` that does not match the destination gets `412` (or `404 NoSuchKey` when the destination is missing), as on S3. The destination stays as it was. Before, the proxy ignored both headers and the copy always went through. A client that sent them by habit, and relied on the copy going through, now sees the refusal.

## A delete job can be cancelled after a key rotation (2.2.1)

A delete job that a browser user started now records the id of the user in the IAM database, together with the access key. A key rotation keeps the id, so after an admin rotates the keys of that user, the user cancels the job with the new keys, and the job goes on to act as the user with the permissions that the user has at that moment. A job row from an older release has no id and is judged by the access key as before. A backup restore and an IAM sync merge can give a user a new id. The job cannot tell that case from a user who was deleted, so it stops with the message "the user who started this job is disabled or gone (a backup restore or an IAM sync can also give a user a new id; start the job again as that user)", and the user starts the job again.

## An object above 5 GiB is stored with a backend multipart upload (2.2.1)

An S3 backend takes at most 5 GiB in one PutObject request, on AWS S3 and on Ceph RGW (Hetzner Object Storage) alike. Before this release, the proxy stored every client object with one such request, so a client multipart upload of more than 5 GiB failed at its last request with `EntityTooLarge`, after the proxy had spent minutes on the backend request. Now the proxy stores a larger object with a backend multipart upload: it starts one upload on the backend, sends parts of 64 MiB (four at a time, each read from the spool files and never held in memory) and completes the upload. It aborts the backend upload on every error, so the backend keeps no open upload. This holds for a client multipart object, for a delta or a delta baseline from a spool file, and for the encrypted copy of an object in a bucket that the proxy encrypts. The ETag that the client gets for a multipart object, and all the metadata, are the same as before. A filesystem backend is not changed.

A part has no deadline for the whole operation, and an attempt and its read timeout may last one hour (the final request has its own, shorter limit: see below). The read timeout of the client (`DGP_S3_READ_TIMEOUT_SECS`, 60 s) is a deadline for the whole request, body included, so it must not apply to a body that needs longer than 60 s to leave: a part of 64 MiB over a link below 1 MiB/s for that connection would never get an answer. The stalled-stream protection (`DGP_S3_STALL_GRACE_SECS`) ends a part that does not move. The same rule now holds for every PutObject and UploadPart that the proxy sends, and for every server-side copy (CopyObject, UploadPartCopy, the metadata rewrite of an object), where the backend answers only after it has copied the object: a request whose body or whose work on the backend grows with the object carries its own attempt and read timeout (its deadline, which is `DGP_BACKEND_REQUEST_TIMEOUT_SECS` plus one second per MiB, or one hour when that is off). The final request (CompleteMultipartUpload) can take minutes for a large object, because the backend joins the parts before it answers. One attempt waits `DGP_S3_COMPLETE_TIMEOUT_SECS` for the answer (default 900 s). The SDK sends at most 3 attempts, so a backend that hangs holds the object lock, the request slots and the spool for at most 3 x 900 s = 45 minutes by default. If that request fails but its object is at the key, the proxy finds the object by its ETag and its metadata (an older object with the same bytes does not count) and answers the client with the success.

A write with a condition needs a proof. The proxy sends `If-None-Match` or `If-Match` only for a delta baseline when the cross-instance reference lock is on (`config_sync_bucket`), and for the rewrite of a stored version by the re-encrypt job. A backend that ignores such a condition on CompleteMultipartUpload would store a baseline over a peer's, so the capability probe now tests it too (three tiny uploads: `If-None-Match: *` over an existing key, a wrong `If-Match`, and the current ETag; the first two must get `412` and leave the old object and no open upload, the third must write). The start-up log line of the backend says the result (`conditional CompleteMultipartUpload enforced | NOT enforced | not proven`), and `GET /_/api/admin/backends` shows `conditional_complete` and `conditional_complete_words`. **Enforced:** the multipart Complete sends the condition, and a refused condition is a lost fence (a retryable `503`), never an overwrite. **Not enforced, not probed or unclear:** nothing is sent for such a write above 5 GiB. A first delta baseline of that size is stored whole (`dg-passthrough-reason: delta-unavailable`), and the re-encrypt job treats the rewrite as it treats a backend with no conditional writes: a job that holds the write gate (no client write of this node lands meanwhile) writes the object without the condition, and a job that does not hold it fails the object with a message that names the backend and the gap. So **a rotation of an object above 5 GiB without the write gate needs a backend that enforces the condition**; until then the object stays as it is, and a conversion window that holds such an object does not end. Check the backend with "Check again" on **Storage → Backends**.

What changes for you:

1. **The largest object is `max_object_size`, up to 5 TiB.** The automatic `max_object_size` no longer stops at 5 GiB when a backend is S3, and the start-up warning about the 5 GiB limit of a multipart object is gone. An explicit `max_object_size` above 5 TiB with an S3 backend gets a warning from the config check. The spool still limits an upload: one multipart upload can hold at most `DGP_SPOOL_RELAY_UPLOAD_MAX_BYTES` of spool space.
2. **A `CompleteMultipartUpload` that takes longer than 5 seconds answers `200` at once and sends a space every 100 milliseconds until the store ends.** The result then follows in the body: the success, or an error document inside the `200`. This is what AWS does, and the AWS SDKs and the AWS CLI read such an error document as the error. A client with a read timeout (the AWS CLI waits 60 seconds) no longer gives up on a store of many GiB. Such a slow `Complete` has no `x-amz-storage-type` or other storage fact headers in its response, because the headers go out first. A client that reads only the HTTP status of a `Complete` must now also read the body.
3. **A backend answer `EntityTooLarge` is `400 EntityTooLarge`.** It was a `500`. A retry of a `Complete` that joins a store that is still running now gets the real failure of that store; the retryable `503 SlowDown` "ended before it finished" stays for a store that did not run to its end.

## The spool and upload limits follow the disk (2.2.1)

Before this release, `DGP_SPOOL_MAX_BYTES` was 16 GiB and `max_object_size` was 100 MB when you set nothing. Now both default to `auto`, and the proxy derives all the upload limits once, at start, from the free space of the disk that holds the spool directory (`DGP_SPOOL_DIR`). The rule is in [Auto-sized limits](../reference/configuration.md#auto-sized-limits). In short, the spool budget is 50% of the free space (25% when the spool shares its device with a filesystem backend or the data directory, and at least 1 GiB). The largest multipart object and the total of all open multipart uploads are each half of the budget, and `max_object_size` is the lowest of these bounds: the per-upload limit, the multipart total (explicit or derived), and 5 TiB when any configured backend is S3 (the largest object that S3 stores; the proxy stores an object above 5 GiB with a backend multipart upload, see [An object above 5 GiB](#an-object-above-5-gib-is-stored-with-a-backend-multipart-upload-221)).

**A deployment with an explicit spool and the default `max_object_size` changes too.** Its `max_object_size` was 100 MiB and is now the derived limit. For example, with the Helm chart default (`tmp.sizeLimit: 2Gi`, so `DGP_SPOOL_MAX_BYTES` is 1.5 GiB), the per-upload limit and `max_object_size` go from 100 MiB to 768 MiB. To keep 100 MiB, set `max_object_size: 104857600` (or `DGP_MAX_OBJECT_SIZE=104857600`).

For example, take a host with 60 GiB of free space in the spool directory. The limits are the same with and without an S3 backend, because the spool is far below the 5 TiB that S3 stores in one object (with a bucket that the proxy encrypts on S3, the cap is a little below 5 TiB, so that the ciphertext fits in one S3 object):

| Limit | Before | Now |
|---|---|---|
| `DGP_SPOOL_MAX_BYTES` | 16 GiB | 30 GiB |
| `DGP_SPOOL_RELAY_UPLOAD_MAX_BYTES` (largest multipart object) | 8 GiB | 15 GiB |
| `DGP_MAX_TOTAL_MULTIPART_BYTES` | 8 GiB | 15 GiB |
| `max_object_size` | 100 MB | 15 GiB |
| Delta ceiling, plain bucket (objects above it are stored whole) | not a limit before | 10 GiB |
| Delta ceiling, encrypted bucket or multipart upload | not a limit before | 7.5 GiB |

What to check:

1. **Look at the start-up log.** One line starts with `[limits]` and shows the values and where they come from. `GET /_/api/admin/config` shows the same in the field `limits`.
2. **A larger `max_object_size` changes what a client can send.** A single PutObject request with a body of up to the new limit is now accepted, and the proxy reads such a body into the spool directory. Make sure that the disk has room for it, or set `max_object_size` to a number. A request over the limit gets HTTP 400 `EntityTooLarge`.
3. **Check the delta ceiling.** The delta encode holds the body, the reference and the delta output in the spool at once, so an object above a third of the spool budget (the delta ceiling, 10 GiB in the example) is accepted but stored whole, not as a delta, with `dg-passthrough-reason: delta-unavailable`. In a bucket that the proxy encrypts, and for the delta of a multipart upload, the encode also holds a second copy of the body, so the ceiling there is a quarter of the budget (7.5 GiB). The boot log line and `limits.delta_ceiling`, `limits.delta_ceiling_encrypted` and `limits.delta_ceiling_multipart` show them. If you store delta-eligible objects near the ceiling, raise `DGP_SPOOL_MAX_BYTES`.
4. **A tmpfs or a Kubernetes pod without a value gets 1 GiB and a warning.** The free space there does not show the real limit. Set `DGP_SPOOL_MAX_BYTES` to the space that the directory really has. The Helm chart and the operator already set it, so they are not affected.
5. **Pin the old values if you need them.** Set `DGP_SPOOL_MAX_BYTES=17179869184` and `max_object_size: 104857600` (or `DGP_MAX_OBJECT_SIZE=104857600`). An explicit value always wins. A value that you set is never changed, but the proxy logs a warning when the spool budget is above 90% of the free space, or when `max_object_size` is above the lowest of the per-upload limit and the multipart total.
6. **The limits do not change while the proxy runs, and every start measures again.** The proxy measures the disk once, at start, and the spool budget never changes while the proxy runs. `max_object_size` follows each config apply, and an open multipart upload uses the new value from its next part. A fuller disk at a restart gives smaller limits; reads of objects that are already stored do not depend on these limits. A config apply that adds or removes an S3 backend changes `max_object_size` (the 5 TiB bound) at once, and one that puts a filesystem backend on the device of the spool logs a warning that the 25% share applies at the next start. A `DGP_SPOOL_MAX_BYTES` that does not parse (for example `16GB`) is not fatal: the proxy logs a warning and uses `auto`.

## New uploads are refused when the disk is nearly full (2.2.1)

The proxy now measures the free space of the spool directory, of the root of every filesystem backend and of the data directory every 30 seconds. It gives each disk a level: ok, low, high or critical (see [Disk watermarks](../reference/capacity-planning.md#disk-watermarks)). Before this release the proxy did not look at the free space, and a full disk showed only as a write error in the middle of a request.

Two behaviors are new:

1. **At level high or critical on the disk of the spool, the proxy refuses new uploads that need a spool file.** A request whose body, ciphertext or reference is larger than `DGP_SPOOL_THRESHOLD_BYTES` and that holds no spool space yet gets `503 ServiceUnavailable` with a fixed text and the header `x-deltaglider-reason: uploads-paused`. The log names the level, the directory and the settings to change. S3 clients retry that status. A request that already holds spool space runs to its end. Reads, deletes and every upload that needs no spool file are not affected: a body of at most `DGP_SPOOL_THRESHOLD_BYTES` stays in memory, whatever its file type, and the delta encode of such a small file reads a reference of at most the same size, which the proxy does not count as a new body. A small body against a reference above the threshold is stored whole (`delta-unavailable`) while the spool disk is full, as it is when the spool budget is full: it is not refused.
2. **At level critical on the disk of a filesystem backend, the proxy refuses the writes that store bytes into the buckets of that backend** with `503 ServiceUnavailable`: the S3 write verbs (a multipart upload is refused at its start and at each part), the bulk copy and move of the file browser, a replication copy, a lifecycle transition, a re-encrypt rewrite and the copy of a migration. The jobs wait and go on when the disk recovers. **Reads and deletes still work**, so you can free space: a client delete, the delete jobs of the file browser, the mirror deletes of a replication rule and the expiry of a lifecycle rule do not ask the disk. A replication rule that replicates deletes keeps running: only its copies wait. A migration or a re-encrypt that waits for the disk lets deletes into its bucket pass (and a migration prunes its destination at the verify); for a migration the deletes free space only when its source and its target share a disk.

`GET /_/ready` does not change. A node with a full disk still serves reads, so it stays ready.

What to do:

- **Add the alert rules** of [the monitoring guide](monitor-with-prometheus.md#disk-space-rules) so that you learn of level low before a client sees a `503`.
- **Check the thresholds.** Level low starts below 15% free, level high below 10% and level critical below 5% (or 1 GiB). Each level also has a floor from the spool limits and a ceiling in bytes: 50 GiB, 25 GiB and 10 GiB, so a 10 TiB volume with 400 GiB free refuses nothing. Change them with `DGP_DISK_LOW_PERCENT`, `DGP_DISK_HIGH_PERCENT`, `DGP_DISK_CRITICAL_PERCENT` and `DGP_DISK_LOW_MAX_BYTES`, `DGP_DISK_HIGH_MAX_BYTES`, `DGP_DISK_CRITICAL_MAX_BYTES`. A ceiling of `0` turns its level off: set `DGP_DISK_CRITICAL_MAX_BYTES=0` if you never want a write refused for want of space, for example on a volume that grows by itself.
- **On a Kubernetes `emptyDir` with a `sizeLimit`, the free space is the free space of the host.** The proxy then also judges the spool by the share of `DGP_SPOOL_MAX_BYTES` that running requests have reserved (the role `spool-budget`), live at every new request: when less than 10% of the budget is free, a new upload that needs spool space gets `503 ServiceUnavailable` with the header `x-deltaglider-reason: uploads-paused` where it used to wait for budget, and it is admitted again as soon as the reservations end. Set `DGP_SPOOL_MAX_BYTES` to the real size of the volume. With an explicit value the proxy does not warn at start.
- **Read the warnings of `config lint` and of the start.** An input of the disk monitor that is not taken as written is named: a size with a unit such as `10GiB` (write bytes), a percent outside 1 to 50, a ceiling or a percent below the one of a higher level.
- **Read the new warning at start.** When the spool directory has less free space than the spool budget, the proxy logs a line that starts with `[disk]`. Lower `DGP_SPOOL_MAX_BYTES` or move `DGP_SPOOL_DIR` to a larger disk.

## Keys under `.deltaglider/_cwprobe/` are reserved (2.2.2)

The proxy checks each S3 backend with a capability probe, which writes small objects under `.deltaglider/_cwprobe/` in a bucket of that backend and removes them again. A probe that stops before its own cleanup, for example because the process is killed during the start, leaves those objects behind. Since 2.2.2, every probe first removes the leftovers that are older than one hour, judged by the clock of the backend.

Because the proxy now removes objects in that folder, it refuses a client write there: a PUT, a copy, a multipart upload or a browser upload to a key under `.deltaglider/_cwprobe/` gets `400 InvalidArgument`, with a message that names the folder. Before you upgrade, move any of your own objects out of that folder. An object that an older release stored there stays readable and deletable. The sweep removes only a key whose name is exactly a UUID, optionally followed by `-mpu`, so such a client key is removed too once it is older than one hour. Every other key in the folder stays.

A bucket migrate, a re-encrypt job and a backfill job skip the probe keys. The bucket usage counters now warn that a counter "went negative" only when a scan once set that counter; the usage database gets a new column for this, and a downgrade to 2.2.1 still opens it.

## The spool keeps reference files (2.3.1)

A GET of a delta object needs the `reference.bin` file of its folder. The proxy now keeps each verified reference of a bucket on an S3 backend in the subdirectory `references` of the spool directory (`DGP_SPOOL_DIR`). It keeps these files with no time limit and across restarts, so a later delta GET sends no request for the reference to the backend. It never keeps the references of a bucket that can hold an object that the proxy encrypted. See [Auto-sized limits](../reference/configuration.md#auto-sized-limits) for the rules.

- **The spool directory is no longer empty when the proxy is idle.** The kept files count against `DGP_SPOOL_MAX_BYTES`, so the spool does not grow past its budget. By default they take at most a third of the budget. Before the proxy refuses or delays an upload or a download for want of spool space, it removes kept files.
- **Check the size.** The start-up `[limits]` line, `limits.reference_cache` in `GET /_/api/admin/config`, and the **Space limits** card of the System page show the size and how the proxy found it. Set `DGP_REFERENCE_CACHE_MAX_BYTES` to change it, or set it to `0` to turn the cache off. A start with the cache off deletes the files of an earlier run.
- **Leave the spool directory out of backups.** The kept files are plaintext copies of objects in buckets that the proxy does not encrypt. A backup gains nothing from them, because the proxy downloads a missing reference again.

## Common gotchas

- **`$` in Docker env.** Bcrypt hashes contain `$`. Use the base64-wrapped form (`DGP_BOOTSTRAP_PASSWORD_HASH=JDJ5JDEyJGV...`) or single-quote the value in compose files.
- **`force_path_style`.** MinIO needs `true`; AWS S3 needs `false`. The migrator preserves whatever the TOML had.
- **Unknown bucket fields.** A bucket policy refuses a field that the proxy does not know (see [Bucket policies](../reference/configuration.md#bucket-policies)). Before you upgrade, run `deltaglider_proxy config lint` with the new binary on your config file. A misspelled bucket field, which an older release ignored, now stops the start with an error that names the field.
- **Implicit defaults.** Fields absent from YAML take their default. Do not copy fields that were already at their default in TOML, because they clutter the canonical shape.
- **Request rule order.** The order of the request rules (`admission.blocks`) matters. The migrator preserves order; review `admission:` carefully.
- **`iam_mode: declarative`.** YAML becomes authoritative for IAM users, groups, OAuth providers, and mapping rules. Admin-API IAM mutations return 403; `/config/apply` reconciles the encrypted DB to YAML atomically. Seed from an existing DB with `GET /_/api/admin/config/declarative-iam-export`, or author IAM directly in YAML.

## v0.9: per-backend encryption (breaking)

v0.9 replaced the single global `advanced.encryption_key` field with per-backend encryption blocks. If you upgrade from a pre-0.9 pre-release, the proxy no longer recognizes the old field. It silently drops the key from any YAML that still carries the field.

The changes:

| Before (pre-v0.9) | After (v0.9) |
|---|---|
| `advanced.encryption_key: <hex>` | `storage.backends[*].encryption: { mode: aes256-gcm-proxy, key: <hex> }` (v0.9 also had `storage.backend_encryption`, which the next release removes) |
| `DGP_ENCRYPTION_KEY` env var | The same name for the backend named `default`; `DGP_BACKEND_<NAME>_ENCRYPTION_KEY` for every other backend |
| Global `encryption_enabled` in `GET /config` | Per-backend `encryption` summary on each `BackendInfoResponse` |
| Dedicated `EncryptionPanel` page | Subsection inside each backend card on the `BackendsPanel` |

To convert the pre-v0.9 YAML of a single-backend deployment, start from this YAML:

```yaml
# not-proxy-config: pre-0.9 config, which current releases refuse
# OLD (pre-0.9)
advanced:
  encryption_key: 0123456789abcdef...
```

becomes:

```yaml
# validate
# NEW (the current shape)
storage:
  backends:
    - name: default
      type: filesystem
      path: /var/lib/deltaglider
      encryption:
        mode: aes256-gcm-proxy
        key: "${env:DGP_ENCRYPTION_KEY}"   # move the hex to the env
```

Keep `DGP_ENCRYPTION_KEY` in the environment unchanged.

The upgrade to v0.9 did not change the objects on disk. Only the config location changed. Current releases no longer read the objects that v0.9 to 2.0.14 encrypted (see [Encryption at rest, format v2](#encryption-at-rest-format-v2-2015)).

If you did not configure encryption before v0.9, you have nothing to do. Your backends default to `encryption: none`.

To move from proxy-AES to SSE-KMS as part of the upgrade, do the upgrade first and keep your existing key. Then move each bucket to a new SSE-KMS backend with the migrate job, because the re-encrypt job does not write to SSE backends. The steps are in [Recipe C: migrate from proxy-AES to SSE-KMS](rotate-encryption-keys.md#recipe-c-migrate-from-proxy-aes-to-sse-kms).

## Verify

After any upgrade or migration:

- [ ] `/_/health` returns HTTP 200, and `/_/ready` returns HTTP 200 (it checks the backends, the config DB, the jobs DB and the spool directory).
- [ ] `/_/api/whoami` (with an admin session cookie, because anonymous requests do not get `version`) reports the expected `version`.
- [ ] An existing object downloads byte-identical: `aws s3 cp s3://releases/known-file ./out && sha256sum out` matches the known checksum.
- [ ] The admin UI logs in with the bootstrap password (or OAuth) on the first try.
- [ ] `/_/admin/diagnostics/audit` shows recent entries, so the audit ring fills.
- [ ] Prometheus scrape returns valid metrics (if monitoring is wired up).

## Related

- [How to back up and restore](back-up-and-restore.md): the backup you take in step 1
- [Configuration reference](../reference/configuration.md): the complete YAML field reference
- [CLI reference](../reference/cli.md): `config lint` exit codes
- [Admin API reference](../reference/admin-api.md): Full Backup export/import
