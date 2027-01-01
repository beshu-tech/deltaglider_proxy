# How to run multiple instances (HA)

This guide shows you how to run more than one DeltaGlider Proxy instance against the same storage, coordinated through a shared S3 bucket.

The shared bucket does three jobs: it syncs the encrypted config DB (`deltaglider_config.db`, which holds the IAM users, groups, and OAuth providers) between instances, it hosts the replication leader leases that stop two instances from running the same rule (with automatic failover when a leader dies), and it hosts the reference locks that stop two instances from writing the baseline of one delta prefix at the same time. Because leases and locks depend on atomic conditional writes, the proxy validates the bucket's backend at boot and refuses to start on one that cannot enforce them. The same rule applies to object data: every S3 backend that holds buckets that clients write to must also support conditional writes, or the proxy refuses to start. See [How to use a backend without conditional writes](backend-capability-validation.md). The reasons for this design are in [Multi-backend architecture](../explanation/multi-backend-architecture.md).

## 1. Point every instance at a sync bucket

Set the same sync bucket on every instance. The proxy starts the sync task once at startup, so the setting takes effect after a restart.

In the admin UI of each instance:

1. In the sidebar, open **System → System** (`/_/admin/system`), and scroll to the **Config DB sync** card.
2. Type `dgp-iam-sync` in **Sync bucket**. The status next to the card title changes from **Disabled** to **Pending restart**.
3. Click **Review & apply** in the bar above the card.

   ![The Config DB sync card holds the sync bucket dgp-iam-sync and shows Pending restart; callout 1 marks the Sync bucket field and callout 2 marks Review & apply.](/_/screenshots/ha-sync-bucket.webp)

4. Check the diff in the dialog, and then click **Apply and Persist**. The dialog says that a restart is required.

   ![The review dialog shows the new config_sync_bucket value and says that a restart is required; the arrow points at Apply and Persist.](/_/screenshots/ha-apply.webp)

5. Set the shared config DB key (section 2), and restart the instance. After the restart, the status reads **Active · dgp-iam-sync**.

The bucket lives on the default backend. When the config file is mounted read-only, as on Kubernetes, the UI cannot save the setting, and the restart discards it. Set it in the YAML of your deployment there.

### The same change in YAML

The steps above write this configuration into the `advanced` section of `deltaglider_proxy.yaml` ([why the UI and the file hold the same configuration](../explanation/two-ways-to-configure.md)):

```yaml
# validate
advanced:
  config_sync_bucket: dgp-iam-sync
```

The environment variable `DGP_CONFIG_SYNC_BUCKET` overrides this field. When it is set, the admin UI shows the field as read-only with a from env badge:

```bash
DGP_CONFIG_SYNC_BUCKET=dgp-iam-sync
```

After you edit the file, restart the proxy. An apply through `POST /_/api/admin/config/apply` or `deltaglider_proxy config apply` stores the value, but the sync starts only at the next start.

After every IAM mutation, the mutating instance uploads the encrypted DB to the bucket. The other instances poll every 5 minutes and download when the ETag changes.

Use a bucket that holds nothing else. The proxy reserves it: S3 clients cannot read, write, or list it through the proxy, and it does not appear in bucket lists.

## 2. Give every instance the same config DB key

The synced DB is encrypted with the config DB key, so every instance needs the same one. Generate a key once and set it on every instance:

```bash
openssl rand -hex 32          # run once; store the output in your secret manager
DGP_CONFIG_DB_KEY=<that value> # on every instance
```

An instance with a sync bucket but without `DGP_CONFIG_DB_KEY` refuses to start, because a per-node key file cannot open the other nodes' uploads. An instance whose key differs refuses to merge the synced DB and logs an error that names `DGP_CONFIG_DB_KEY`; it never overwrites the synced copy. Also share the bootstrap password hash (`DGP_BOOTSTRAP_PASSWORD_HASH`) if you want the same admin password on every instance; it no longer encrypts anything.

The key exists only as an environment variable. The admin UI and the YAML file cannot set it.

### Rotate the config DB key

A rolling restart moves the synced database and the local database of every instance to a new key, with `DGP_CONFIG_DB_KEY_PREVIOUS` holding the old key during the rollout. The same page covers a fleet that comes from a release before the config DB key, which encrypted the database with the bootstrap password hash. See [How to rotate the config DB key](rotate-the-config-db-key.md).

## 3. Decide where operators edit IAM

Any instance can accept IAM changes. Each instance keeps a copy of the database that it last shared with the bucket, and it uses that copy as a merge base. When an instance downloads a newer database, it compares both its own database and the downloaded one with the merge base, row by row. Every user, group, and provider has a generated identity, the `uid`, that stays the same when you rename the row, and the merge matches the rows by that identity, not by name. A membership, a permission, a sign-in link, and a mapping rule name their user, group, or provider by the same identity. A group mapping rule has no name, so each rule carries a generated id of its own that stays the same when you edit the rule. A change that only one side made is kept. A user, group, or provider that one side deleted is deleted on both sides. Two instances can therefore add, change, or delete different users at the same time, and every change survives.

When both instances change the same row before they sync, the merge compares the row column by column with the merge base. The permissions of a user or a group count as one column. A column that only one instance changed takes that instance's value, so a key rotation on one instance and a permission edit on the other both survive. A conflict happens only when both instances change the same column. In that case, the more recent change wins. A row that an older release wrote has no change time, so its age is unknown, and the copy in the bucket wins the conflict. A delete wins over an edit in the live tables, because a deleted identity must not come back. Each conflict writes an `iam_sync_conflict` entry to the audit log that names the row and the side that was kept. If you want predictable results, you can still make one instance the place where operators edit IAM.

A delete never removes a change that the deleting instance did not see. For example, instance A deletes the group Engineering while instance B adds a mapping rule to it. The merge removes a row only when the merge base holds the same version of that row, which means that both instances saw it. Every other version that the result leaves out is kept aside in a synced table, so every instance shows it. This covers a mapping rule, a group with its permissions, a user, a provider, and a membership that an admin made. A sign-in link and a membership that a sign-in made are not kept aside, because the next sign-in writes them again; the declarative reconcile and a backup restore also write such links. Each kept-aside change writes an `iam_sync_held` entry to the audit log.

When changes are kept aside, the Users, Groups and External Authentication pages show a banner, for example "2 changes from another node were kept aside because a delete reached them first." Click **Review** to see each change on its own line. **Restore** puts the change back onto the row that it was made for. A change for a group, user, or provider that no longer exists can only be discarded, because a group that you create again under the same name is a new group with a new identity. **Discard** removes the change on every instance. A user or a provider cannot be restored, because the copy that is kept aside has no secret; create it again by hand. The admin API has the same actions under `/_/api/admin/iam/held`.

A rename is a change of one column of the row. When one instance renames a user, a group, or a provider, a login, a membership change, or an edit on the other instance still reaches the renamed row, because the merge matches the row by its identity. When both instances rename the same row, the more recent rename wins. A rename never moves the members, the permissions, or the links of another row that had the name before.

Two instances can create a user, a group, or a provider with the same name at about the same time, for example when two admins create a local user with one name. Those are two rows with two identities, and the merge keeps both. Names stay unique: the row that was created first keeps the name, and the other row is renamed to `<name>-<tag>`, where the tag is 8 hexadecimal characters that come from its identity. Every instance picks the same name, and the audit log records the rename as an `iam_sync_conflict` entry. A group that one instance deletes and creates again under the same name is a new group, so a member or a mapping rule that another instance adds to the old group does not join the new one; it is kept aside. When a merge would give one access key to two users, the user that was created first keeps the key. The other user gets a stand-in key that signs nothing, its sessions end, and it keeps all its other data. The merge never disables a user, so a disabled user is always one that an admin disabled. The audit log names both users, so that you can give the other user a new key. A user that an external sign-in created gets a new key at its next sign-in. A sign-in that starts before its provider is deleted and created again under the same name fails, and the user signs in again.

A user that an external sign-in creates takes its identity and its name from the sign-in link, which is the provider, the issuer and the subject of the person. The name is the display name followed by `-` and 12 hexadecimal characters that come from that identity. So when one person signs in for the first time on two instances, both instances create the same user, and the merge keeps one row. Two people with one display name get two different names on every instance. A session revocation of such a user names its identity, `ext:<user uid>`, so a revocation that reaches another instance ends the sessions of the same person only.

One sign-in link can still sit on two different users of two instances, for example after a full-IAM import or a backup restore on one instance while the person signs in on another. The merge then moves the link to the user whose identity comes from the link, and the audit log records `iam_external_link_conflict`. When no such user exists, the instance that merges second refuses the merge, and its sync status shows the error. That instance sends no IAM change until you fix it: sign in on it with the bootstrap password, and delete one of the two users that the error names, or that user's sign-in link of the named provider. The error names the provider and the two users, but not the subject of the link. The next sync then merges. The Users page marks a user that an external sign-in created and that has no sign-in link with "No sign-in link".

The first sync after an upgrade has no merge base yet. Without a merge base, the merge cannot tell a delete from a row that the other side never had, so it keeps every row of both sides (a union). A change or a create that was not synced yet survives, and a delete that was not synced yet comes back. The merge base is stored next to the database as `deltaglider_config.db.sync-base`.

An instance that has no merge base still refuses a downloaded copy whose sync generation is below its generation floor. The floor is the generation of the last copy that the instance confirmed, which means the last copy that it uploaded successfully or accepted from the bucket. The instance keeps one floor for each sync target (the endpoint, the bucket and the object name) in `deltaglider_jobs.db`. A failed upload does not raise the floor, so an instance whose uploads fail does not start to refuse the newer copies of its peers. The floor lives in the data directory of the node, next to the merge base, so a node with a wiped data directory has neither. Such a node cannot tell an old copy from a current one: it trusts the bucket at its first sync. At each start, the instance raises its floor to the generation of its merge base, when it can read the base, so an instance that you upgrade to this release has a floor before its first sync. Protect the sync bucket so that only the instances can write to it.

If you point `config_sync_bucket` at another bucket, copy the synced object from the old bucket to the new one before you restart the instances. An instance that synced before never creates the synced object, so without the copy every instance keeps its changes, uploads nothing and reports that the synced copy is not in the sync bucket. The instances start with no floor for the new target. If you restore the sync bucket from a backup, or rebuild the sync group, every instance that is ahead of the restored copy refuses it as a rollback, and it keeps refusing it until you reset the floor on purpose. For each such instance, send this request to the admin API, and then force a pull:

```bash
curl -b cookies -X POST https://dgp-reader-1:9000/_/api/admin/config/sync-floor/reset
curl -b cookies -X POST https://dgp-reader-1:9000/_/api/admin/config/sync-now
```

The first request forgets the floor of the instance for its current sync target and deletes its merge base. It answers with the floor that it dropped, and the audit log has the entry `config_sync_floor_reset`. The instance keeps the record that it synced with this target, so the reset never makes it create the synced copy when the copy is missing. The instance never does this by itself. After the reset, the instance accepts any copy that the bucket holds, so run it only when you trust the content of the bucket.

The synced database holds IAM only. The job state of each instance (replication and lifecycle cursors, run history, failure rows, maintenance jobs, the parity cache and the event outbox) is in a separate file, `deltaglider_jobs.db`, which the sync never uploads. An IAM change therefore uploads a file of a few hundred kilobytes, not the job history of the instance. An instance of the next release merges a copy from release 2.2 or 2.3 (config DB schema v29), but an instance of release 2.2 or 2.3 refuses the schema v30 copy that the next release uploads. Upgrade every instance at the same time.

All instances that share a sync bucket must run the same `iam_mode`. Each instance writes its IAM mode into the database that it uploads, and the merge takes the rows of every copy, so the users, the providers and the mapping rules of an instance in the other mode take effect on this instance. When a downloaded copy comes from an instance in the other mode, the Config DB sync card on the System page and `GET /_/api/admin/config/sync` show the problem, the sync counts as unhealthy, and the audit log has the entry `iam_sync_mode_mismatch`.

If you want no writer at all, switch to `iam_mode: declarative` and manage IAM through YAML and GitOps. See [How to manage IAM as code](manage-iam-as-code.md).

## 4. Force a sync when you can't wait

The admin UI has no control for this step, so you send the request to the admin API. After a known-good mutation on the writer, make a reader pull immediately instead of waiting out the poll interval:

```bash
curl -b cookies -X POST https://dgp-reader-1:9000/_/api/admin/config/sync-now
```

Use this during rollouts and incident response. For example, you disabled a leaked key on the writer and you want every reader to enforce that change now.

The request answers `200` when the reader is current afterwards. It answers `409` when the reader downloaded a newer copy but did not merge it, for example because it refused the copy as a rollback or because the copy comes from a newer release. The response body says why. It answers `502` when the reader cannot read the sync bucket.

To see the sync state of one instance, send a request to the sync status endpoint:

```bash
curl -b cookies https://dgp-reader-1:9000/_/api/admin/config/sync
```

The response holds `healthy`, the time of the last good pull (`last_pull_ok_at`) and the last good upload (`last_push_ok_at`), the last errors (`pull_error`, `push_error`), whether a local change waits for upload (`pending_upload`), whether the merge base exists (`base_present`), and the `sync_generation` of the local database. The same health is on `/_/metrics` as `deltaglider_config_sync_healthy`: it is `1` while the sync works and `0` while a pull or an upload fails or a change waits for upload. Alert on `0` for longer than one poll interval (5 minutes), because a peer does not receive the changes of an unhealthy instance. The Config Database Sync row on the System page reads this health: it shows Failing, with the last error and its time, instead of Active.

## 5. If you scale with Helm

`replicaCount` defaults to `1`. Do not raise it until you configure the sync bucket. With the sync bucket set, replication rules elect a single leader per rule through an S3 lease object in that bucket (conditional-write CAS). If the leader dies, its lease lapses (default `lease_ttl: "300s"`) and a peer takes over automatically. A rule does not run twice, and the instances do not need a shared DB. Lifecycle rules elect a leader in the same way, through the lease object `_dgp/leases/lifecycle/<rule>.json`. A re-encrypt, migrate or metadata-backfill job takes the lease object `_dgp/leases/bucket/<bucket>.json` of its bucket, so only one instance at a time runs a job on a bucket. When a peer holds that lease, the job waits and tries again later. The lease timing is set by `advanced.jobs` (see [Job leases](../reference/configuration.md#job-leases)). A verify of a replication rule takes the lease object `_dgp/leases/verify/<rule>.json`, so only one instance at a time audits a rule. Delete, copy and move jobs still use node-local database leases, so under multiple replicas those can run on more than one pod; their operations are idempotent, so this wastes work rather than corrupting data. The run history also stays on the instance that runs the job, because the config sync does not carry the jobs database. A pause and a kill of a rule travel through the sync bucket, so they reach every instance within about 10 seconds (see [Several instances](../reference/jobs.md#several-instances)). For this, the credentials of the sync bucket must allow `ListBucket` on the bucket, and `GetObject`, `PutObject` and `DeleteObject` on the keys below `_dgp/`. Without them, no replication or lifecycle rule starts. The one exception is the migrate job: its routing flip changes only the configuration of the instance that runs it, so the proxy refuses to start a migrate with `409 Conflict` while the sync bucket is set (see [How to move a bucket to another backend](move-a-bucket-between-backends.md)). The sync bucket must pass the boot-time conditional-write validation. See [How to use a backend without conditional writes](backend-capability-validation.md).

See [How to deploy on Kubernetes with Helm](deploy-on-kubernetes.md) for the chart specifics.

## 6. Route multipart uploads to one instance

The state of a multipart upload (the upload id and the parts received so far) lives
only in the memory and on the local disk of the instance that answered the
`CreateMultipartUpload` request. No other instance knows about that upload. Behind a
round-robin load balancer, every `UploadPart` request that lands on a different
instance is therefore rejected with a `NoSuchUpload` error. Cookie-based session
affinity cannot fix this, because S3 clients do not carry cookies, and affinity by
client IP address stops working when many clients share one address behind a NAT
gateway.

The supported answer is consistent hashing by the directory of the URL path at the
load balancer. Hash the request path with its last segment removed. In S3 terms, this is the
bucket plus the key's prefix. Everything in one directory then reaches the same
instance: every object key in that prefix, and every part of any multipart upload of
those keys. Hashing the directory rather than the full path matters for a second
reason: a delta prefix is shared state. All keys in one prefix update the same
reference file. With a sync bucket, the proxy protects that file with a lock object
in the sync bucket, so writes from two instances cannot corrupt it. When two
instances write into one prefix at the same time, the second one waits for the lock,
for up to 30 seconds by default (`DGP_REFERENCE_LOCK_ACQUIRE_TIMEOUT_SECS`). A write
that still does not get the lock fails. Routing all writes into one prefix
to one instance avoids that wait, and it keeps the metadata cache of that prefix on
one instance.

On Kubernetes, the official operator deploys this router for you. See
[How to scale out with the Kubernetes operator](scale-out-with-the-kubernetes-operator.md).
On any other platform, configure the equivalent on your load balancer. For HAProxy:

```
balance hash path,regsub([^/]*$,x)
hash-type consistent
```

For nginx, derive the directory with a `map` and hash on it:

```
map $uri $uri_dir {
    ~^(?<dir>.*/) $dir;
    default       $uri;
}
upstream dgp {
    hash $uri_dir consistent;
    ...
}
```

Be aware of the limit of this approach: when you add or remove an instance, part of
the hash ring moves, so a multipart upload that is in flight on a moved prefix fails
and the client has to restart it from the beginning.

## 7. Know what stays per-instance

Four more pieces of state live inside each instance and are not shared. The metadata cache,
the rate limits and the encryption record do not break correctness. The request rules do
change who can reach your data, so keep them the same on every instance:

- **The request rules (`admission.blocks`).** They are part of the YAML config, and the sync
  bucket never copies the YAML config. A rule that you add, change or remove on one instance
  therefore has no effect on the others: a client that a deny rule blocks on one instance
  still passes on an instance that does not have the rule. Apply the same change on every
  instance, with the admin UI of each instance or with `config apply`.
- **The metadata cache.** Each instance caches object metadata (existence, size, ETag)
  for up to ten minutes and only invalidates its own cache on writes. If
  you route with the directory hash described above, all requests for one prefix
  reach the same instance, so that instance's cache is coherent for its own prefixes
  and the staleness window almost never shows. It can surface right after the hash
  ring moves (a scale event), when a prefix's new owner may serve up to ten minutes
  of stale metadata for objects the old owner changed. A HEAD request reads
  the object's metadata from storage and not from the cache, so its answer is never
  stale. A GET request uses the cached metadata only to choose which stored form of
  the object it reads (the delta or the plain object). The ETag, the size and the
  body all come from that one storage response, so they always describe the same
  version. When the cached form no longer exists, the GET reads both forms again.
  One case can still serve an older version: a crash during an overwrite can leave
  both forms in storage, and an instance whose cache names the older form serves it
  until the cache entry expires. A listing can use the cached metadata.
- **Rate limits.** The login rate limiter counts per instance, so with N instances the
  effective limit is up to N times the configured value. Size the configured limit
  accordingly, and remember that the admin GUI's source-IP stickiness concentrates
  everyone behind one NAT gateway onto a single instance's budget.
- **The record of the buckets that this instance encrypted.** Each instance keeps its own
  record, in its own `deltaglider_jobs.db`, and the sync never copies it. A new instance, or
  a pod with an empty data volume, has no record, so at its first start it decides whether to
  convert a bucket from the scan of the whole bucket alone
  ([A conversion that a restart starts](../reference/encryption.md#a-conversion-that-a-restart-starts)).
  Start the conversion of a bucket on a running instance with an apply, and not with a restart
  of a new instance.

## 8. Keep the encryption of each bucket the same on every instance

The YAML config is per instance. When a bucket has its own `encryption` block, two instances could disagree about it: one instance could lack the block, or have another key. Those two instances would then write one bucket in two forms. The proxy prevents this with an encryption witness in the coordination bucket.

**Upgrade notes.**

- Upgrade every instance first. A release before the witness ignores it. Upgrade every instance to a release with the witness before you add an `encryption` block to a bucket while `config_sync_bucket` is set.
- The witness also covers BACKEND-level encryption: each encrypting backend's `*` entry stands for its buckets. So a backend key or mode that you change by editing the file or an environment variable and restarting the instances is not published by the restart. After that rollout, every instance with the new key refuses all writes to that backend until you run `deltaglider_proxy witness publish backend:<name>` once (see way 2 below), or make the change with a config apply instead (way 1).
- An instance that starts while the sync bucket does not answer refuses writes to every encrypting backend and every bucket with its own block, until its first check succeeds.
- The shared entries are signed with a key that comes from `DGP_CONFIG_DB_KEY`. Every instance of the cluster already needs the same value, because the synced config database uses it. See [The entries are signed](#the-entries-are-signed).
- Do not change the encryption of a bucket while instances of two releases run. An instance of the release before the signatures writes the old object `_dgp/encryption/intent.json`, and the instances of this release never read it again after their first start. Finish the upgrade of every instance first. When every instance runs this release, delete `_dgp/encryption/intent.json`: nothing reads it.

The witness works only between instances that share a `config_sync_bucket`. Two proxies with separate configurations and no shared sync bucket (for example, the proxies of two teams with the credentials of one backend) are kept apart by the key claim in the data bucket instead: a proxy does not write a bucket that another proxy encrypts with a key that it does not have. See [Buckets that another proxy encrypts](../reference/encryption.md#buckets-that-another-proxy-encrypts).

### How the witness works

- The object `_dgp/encryption/intent-v2.json` in the sync bucket holds, for each stored bucket (the backend and the real bucket name), the encryption that the instances share: the mode, the key id, and for a proxy key a key check value (`kcv`). It never holds a key. A key id is the public name of a key. The key check value is the fingerprint of the key, which every object that the key encrypts already carries, and it tells two keys with the same key id apart (see [the encryption reference](../reference/encryption.md#key-check-value)). An entry for the bucket `*` stands for every bucket of the backend that has no entry of its own.
- At start, and every 30 seconds after that (`DGP_ENCRYPTION_WITNESS_POLL_SECS`), each instance adds the entries that it encrypts and that the object does not list yet: its bucket blocks, the buckets that it names and that inherit an encrypting backend, and each encrypting backend's `*`. The first instance that adds an entry sets it. An instance never adds plaintext, and never an entry for a key that it does not have.
- An instance whose encryption of a bucket differs from the shared one refuses writes to that bucket with `503 SlowDown`. A bucket with no entry of its own is compared with its backend's `*` entry. The client always reads the same text, without a bucket, backend, key id or instance name. The log of the instance and the admin status (**System → Encryption witness**, or `GET /_/api/admin/encryption-witness`) name the bucket, both encryptions and the command that publishes this instance's encryption. Reads of the bucket, and writes to every other bucket, keep working. Background writers on that instance stop instead of failing object after object. A replication or lifecycle run that writes into the bucket stops as `deferred`: it keeps its cursor, writes no failure for the refused objects, and is due again a minute later; the scheduler checks the witness before it starts the next run. A maintenance job (re-encrypt, migrate, metadata backfill) that writes into the bucket waits like a job whose backend is unavailable, and resumes from its cursor.
- An entry changes only in three ways: the first instance that encrypts a bucket adds it; a config apply on an instance that CHANGES the encryption of a bucket publishes the new encryption of that bucket; or the operator publishes an instance's encryption with `witness publish`. No instance takes over an entry by itself.
- An instance that cannot read the sync bucket keeps its last verdict for two polls, counted from the start of the last check that succeeded. After that it refuses writes to every bucket that the witness covers, until a check succeeds. Each instance saves the last manifest that it read next to its config DB (`encryption-witness.json`, mode 0600; it holds no key material). An instance that cannot check at start refuses writes, until its first check succeeds, to the buckets that it encrypts, to its bucket blocks, and to every bucket in its saved manifest. A missing sync bucket counts as a failed check, not as an empty manifest. One case stays open: a NEW instance (no saved manifest) that starts while the sync bucket does not answer, and whose config stores a bucket in plaintext through a plaintext backend (not through a `mode: none` block, which it refuses), knows of no entry for that bucket and writes it in plaintext until its first check. When the instance cannot build its client for the sync bucket at all, the witness is `unavailable`, and those buckets refuse writes until a restart with a working sync bucket. Buckets that the witness does not cover are not affected. A write that the proxy admitted before the gate closed (for example a large upload) can still finish after it.

### The entries are signed

Every entry in the object carries a signature (a MAC) of its own, made with a key that the proxy derives from `DGP_CONFIG_DB_KEY`. The key itself is never in the object. The signature covers the fields of the entry, the storage that it belongs to and the name of the sync bucket. Someone who can only write to the sync bucket cannot make an entry that the instances accept. These changes make an entry fail:

- An edited entry, for example a changed key id or a changed instance name.
- An entry that was copied to another bucket or backend in the same object.
- An entry that was copied from the object of another cluster, or from another sync bucket.

Each entry also has a number, `set_at`. It goes up with each change of the entry. Each instance keeps, in `encryption-witness.json` next to its config database, the highest number that it saw for each storage. An entry with a lower number, an entry that is gone, and a missing object are a rollback, and the instance refuses writes in the same way. When you remove an entry (a rollback of a failed apply), the proxy writes a signed marker in its place, and not a gap.

The status of such a storage shows the reason: `unauthenticated` (the entry does not verify) or `rolled_back` (the entry is older than one that the instance saw, or it is gone). The text of an entry that does not verify is never shown or logged, because it can come from anyone. To heal the storage, run `witness publish` for it (see below) on an instance that has the encryption that you want. The new entry gets a number above every number that this instance saw.

Limits that remain:

- An object that does not parse, or that is larger than 8 MiB, makes every check fail (the status is `unknown`, and the error names the problem), and `witness publish` cannot repair it. Delete `_dgp/encryption/intent-v2.json` in the sync bucket, then run `witness publish` for each storage: the deleted object counts as a rollback, so the instances refuse writes until you do.
- A read of the sync bucket that looks like a rollback (an older entry, or no object) is read once more, after under a second, and the second read counts. A store that shows an old object for longer than that after a write makes the instances refuse writes until the next check (30 seconds) shows the new object.
- An instance that has no `encryption-witness.json` (a new host or pod, a lost cache, a deleted file, or a file that the instance could not save) has no number to compare with. It accepts the newest entry that verifies. Someone who can write the sync bucket and who kept an older valid copy of the object can put that copy back before such an instance starts. When the object is deleted while such an instance starts, the instance writes only the encryption of its own config as the entries, as on a new cluster: it reads no older object. Keep the file when you move an instance. When the instance cannot save the file, the status shows `state_error`, and the instance tries again at every check.
- A new sync bucket name makes every entry fail, because the name is part of the signature. After you move to another sync bucket, run `witness publish backend:<name>` for each backend, and for each bucket with its own block.
- A counter that reached its largest value (2^52) cannot go up. Only someone with the key can write such a value. The proxy then says so, and refuses to change that entry. To recover, do these steps in this order: stop every instance; on each instance, delete the file `encryption-witness.json` next to its config database; delete `_dgp/encryption/intent-v2.json` in the sync bucket; start the instances. Each instance writes its own config as the entries. An instance that still has its file refuses the storage as `rolled_back`, so do not start any instance before every file is deleted.

### Change the encryption of a bucket

There are two supported ways:

1. **Apply the change on every instance.** Apply the new config on one instance (the admin GUI, the admin API or `config apply`). The apply publishes the new encryption. Then apply the same config on the other instances, one after the other. Between the first and the last apply, the instances that do not have the change yet refuse writes to that bucket, and clients retry their `503 SlowDown` answers. When the last instance has the change, every instance writes the bucket again. Nothing else is needed. One window remains: another instance notices the change at its next check, up to one poll (30 seconds by default) after the apply. Until then it still writes the bucket in the old form, and it cannot read the objects that the applying instance writes under a new key it does not have. A publish that fails during the apply (the sync bucket does not answer) is retried at each check; until it succeeds, the applying instance refuses writes to the changed bucket itself.
2. **Restart every instance with the new config** (an edited ConfigMap, a new environment key). A restart does not publish anything. After the rollout, every instance with the new config refuses writes to the changed buckets, because the shared entry still names the old encryption. The `503 SlowDown` names the command. Run it once, on any instance that has the new config:

   ```bash
   deltaglider_proxy witness publish db-archive --server https://dgp-1:9000
   ```

   The subject is a bucket name, `backend:<name>` (every bucket of that backend, including its `*` entry), or `route:default`. The command calls `POST /_/api/admin/encryption-witness/publish` and writes the audit entry `bucket_encryption_witness_publish`. Until you run it, the changed buckets refuse writes on the new instances.

### Finish a downgrade to plaintext

A downgrade needs a confirmation, also across the instances. With way 1, the apply that sets `mode: none` carries the confirmation and publishes the plaintext entry. With way 2, publish with the confirmation:

```bash
deltaglider_proxy witness publish db-archive --confirm-encryption-downgrade db-archive \
  --server https://dgp-1:9000
```

An apply with the confirmation header also publishes the confirmed buckets whose encryption on that instance is plaintext, even when the apply changes nothing else. A confirmation never publishes an encrypting entry.

### Check the verdict

`/_/ready` shows `encryption_witness.status`: `agree`, `mismatch`, `unknown` when the sync bucket did not answer, or `unavailable` when the instance has no client for it. It shows nothing more, because it needs no login. The details (the buckets, both encryptions, the reason, the instance that published the entry, the last error and `previous_key_entries`) are in `GET /_/api/admin/encryption-witness`, which needs an admin session. An instance with a mismatch stays ready. It refuses writes to some buckets only, and it still serves their reads and every other bucket. A load balancer that removed it would take all of that traffic away.

## 9. Mind upgrades across the fleet

A newer binary can move the config DB to a newer schema, and an instance on an older release refuses a synced copy with a newer schema. It then keeps its own database and does not see the IAM changes of the other instances. Upgrade every instance at the same time, or make no IAM change until the last instance is upgraded. The next release moves the config DB to schema v30, which releases 2.2 and 2.3 refuse. Details: [How to upgrade the proxy](upgrade.md#upgrade-every-instance-at-the-same-time-config-db-schema-v30-next-release).

## Verify

```bash
# 1. On the writer: create a throwaway user (admin GUI or API), then force a pull on a reader
curl -b cookies -X POST https://dgp-reader-1:9000/_/api/admin/config/sync-now

# 2. The reader sees the new user
curl -b cookies https://dgp-reader-1:9000/_/api/admin/users | jq '.[] | .name'

# 3. The new user's credentials work against the reader
aws s3 ls --endpoint-url https://dgp-reader-1:9000
```

Watch the reader's logs for the lines `Config DB downloaded from S3` and `IAM index rebuilt from S3-synced DB`. A download on ETag change is the success signal. An `iam_sync_conflict` audit entry means that two instances changed the same row. A login of one identity on two instances is not a conflict: the merge keeps the newer login time.

## Related

- [How to use a backend without conditional writes](backend-capability-validation.md): the conditional-write validation that runs at startup when the sync bucket is set, and what it refuses
- [How to back up and restore](back-up-and-restore.md): sync replicates state; it does not protect it
- [How to manage IAM as code](manage-iam-as-code.md): the GitOps alternative to a designated writer
- [How to monitor with Prometheus and Grafana](monitor-with-prometheus.md): scraping multiple targets
- [How to rotate the config DB key](rotate-the-config-db-key.md): the rolling key rotation
- [Configuration reference](../reference/configuration.md): config-sync fields
