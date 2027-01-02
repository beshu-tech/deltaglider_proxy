# How to back up and restore

This guide shows you how to back up the state of DeltaGlider Proxy (config, IAM, and secrets) and restore it onto the same or a fresh instance.

**Object data is not in any of these backups.** Objects live in your storage backend (`hetzner-fsn1`, `local-disk`, …), so back them up with your storage provider's tools. The proxy itself owns only the config file, the encrypted IAM DB, and the infra secrets.

## Pick the right mechanism

People often confuse these three mechanisms:

| Mechanism | What it is | Use it when |
|---|---|---|
| **Full Backup** (zip from the admin UI or the admin API) | Operator-initiated, point-in-time snapshot: config + IAM + secrets, sha256-verified, atomic restore | Before every upgrade; on a schedule; before risky config changes. This is THE backup. |
| **DB snapshot** (file copy) | Filesystem-level copy of `deltaglider_config.db` (SQLCipher-encrypted SQLite), and optionally of `deltaglider_jobs.db` (job history, cursors and the event outbox of the instance, same key) | You already snapshot volumes (PVC snapshots, ZFS, etc.) and preserve the config DB key alongside |
| **S3 config sync** (`config_sync_bucket`) | Automatic live replication of the encrypted DB across instances | Horizontal scaling or blue-green deployments. See [How to run multiple instances](run-multiple-instances.md). **Not a backup**: a bad mutation propagates to every reader. |

Take a Full Backup in every case. The other two mechanisms add to it and do not replace it.

The jobs database runs in write-ahead-log mode, so next to `deltaglider_jobs.db` the proxy keeps the files `deltaglider_jobs.db-wal` and `deltaglider_jobs.db-shm` while it runs. The newest commits can exist only in the `-wal` file, and the proxy moves them into the main file from time to time. A file copy of a database that is in use can therefore be wrong: if that move happens between the copy of `deltaglider_jobs.db` and the copy of the `-wal` file, the copy has an old main file and the frames of a newer log, and it can miss commits or be corrupt. Copy the files of the jobs database only when the proxy is stopped, and then copy `deltaglider_jobs.db`, `deltaglider_jobs.db-wal` and `deltaglider_jobs.db-shm` together. For a backup while the proxy runs, take a snapshot of the whole volume at one instant (a PVC snapshot, a ZFS snapshot). The Full Backup does not hold the jobs database, and the proxy has no other live backup of it. The config database does not use this mode, and one file is enough for it.

## Take a Full Backup

A backup is not configuration, so there is no YAML for this task. You take it in the admin UI or with the admin API.

In the admin UI:

1. In the sidebar, open **System → System** (`/_/admin/system`), and scroll to the backup card at the bottom of the page.
2. Click **Download backup**. The browser saves a zip named `dgp-backup-v<version>-<time>.zip`.

   ![The backup card at the bottom of the System page; the box marks the Download backup button.](/_/screenshots/backup-download.webp)

With the admin API, send the same request with an admin session cookie:

```bash
curl -b /tmp/admin.cookies \
  "https://s3.acme.example/_/api/admin/backup" \
  -o dgp-backup-$(date +%Y%m%d-%H%M%S).zip
```

The zip contains four artefacts, each sha256-listed in the manifest:

- `manifest.json`: version, timestamp, checksums
- `config.yaml`: canonical YAML, secrets redacted
- `iam.json`: users, groups, OAuth providers, mapping rules, external identities
- `secrets.json`: **plaintext** infra secrets: bootstrap hash, the bootstrap SigV4 pair, OAuth client_secrets, storage creds, the Slack bot token, the webhook header values and the URL of every destination of event delivery, and the encryption keys (`key` and `legacy_key`) of every backend and of every bucket with its own `encryption` block, when the keys are in the config file. A restore puts these keys back, so that objects encrypted before the backup stay readable and new writes stay encrypted. A key that comes from an environment variable, such as `DGP_ENCRYPTION_KEY` or a bucket key written as `${env:DB_ARCHIVE_ENCRYPTION_KEY}`, is not in the backup, so set that variable on the new instance before you restore. When the instance uses declarative IAM (`access.iam_mode: declarative`), `secrets.json` also holds the secret access key of every user in `access.iam_users`. The redacted `config.yaml` does not have these keys, and the restore needs them to create the users on a fresh instance, so the restore puts them back into the configuration. A user whose key is a `${env:NAME}` reference keeps the reference, so set that variable on the new instance too

A secret that comes from an environment variable (for example `DGP_SECRET_ACCESS_KEY`, `DGP_BE_AWS_SECRET_ACCESS_KEY` or `DGP_BOOTSTRAP_PASSWORD_HASH`) is not part of the backup. The same holds for a value that the config file takes from a `${env:NAME}` reference: `config.yaml` keeps the reference, and `secrets.json` does not hold its value. A restore never writes an environment value into another instance's config file, and it never writes a value from `secrets.json` over a `${env:NAME}` reference. The instance you restore onto must get these values from its own environment, so keep them in your secret manager. The restored `config.yaml` may use a `${env:NAME}` reference only at the place where the boot config file of the new instance has the same reference. When it holds a reference for an S3 backend secret or an encryption key that the boot config file does not have, list the variable in `DGP_CONFIG_ENV_ALLOWLIST`, or the restore is refused with a message that names the place. The places that the boot config file gives to the environment stay as they are during a restore, like in every other admin request, and the backup never holds the secret of an OIDC provider or an IAM user that the boot config file takes from the environment. When you change such a secret in the GUI after the start, the IAM database no longer holds the value of the environment variable, so the backup holds the new secret.

`secrets.json` makes the zip a keystore, so treat it like one. Store it encrypted and off the host, in a place that the upgrade or incident you protect against cannot reach. Take a fresh one after any password change, because the zip carries the bootstrap hash.

## Restore a Full Backup

In the admin UI:

1. On **System → System**, click **Restore backup** in the backup card, and select the zip file. Select the file that **Download backup** saved. When the name of the file does not end in `.zip`, the page asks you to choose that zip file, and it restores nothing. When the name ends in `.zip` but the file is not a backup, the page says that the file is not a backup zip.

   ![The backup card at the bottom of the System page; the box marks the Restore backup button.](/_/screenshots/backup-restore-open.webp)

2. In the **Restore backup** dialog, select what to restore. The first choice is selected when the dialog opens.
   - **Everything except the admin password**: the config, the backends, the bucket policies, the users, the groups, the OIDC providers and the secrets. This instance keeps its own admin password.
   - **Config only**: the config, the backends and the bucket policies. The users, the groups, the OIDC providers and the admin password stay as they are.
   - **Users and groups only**: the users, the groups and the OIDC providers. The storage settings stay as they are.
   - **Everything, including the admin password**: everything in the backup. This instance takes the admin password of the backup, unless `DGP_BOOTSTRAP_PASSWORD_HASH` sets it. Only a session that logged in with the bootstrap password may replace the admin password. An IAM administrator, or an administrator who signed in with OAuth, can choose this mode too, but the restore then keeps the current admin password, and the answer says so. When the password of the backup differs from the current one and the restore replaces it, the restore ends every other admin session, so each of them must sign in again. The session that restores stays signed in.
3. When the choice includes users and groups, select what happens to the users, groups and OIDC providers that exist now:
   - **Replace (point in time)**: after the restore, the instance holds exactly the entries of the backup. Entries that the backup does not hold are deleted.
   - **Merge (keep existing)**: entries that the backup does not hold are kept, and entries that exist now are not overwritten. Only the missing entries are added.

   Both choices end every IAM session on this node, your own session too when you signed in as an IAM user or through an OIDC provider, and stop every delete, copy and move job that an IAM user started on this node. Each session and job names its user by an identity that only this node keeps, and a restore gives every user a new one, because a restored user can be another person than the user who had the same row before. After the restore, sign in again and start the stopped jobs again. A session that signed in with the bootstrap password stays signed in, and the jobs that it started go on.
4. When the choice includes the config, select whose listen address, TLS settings, blocking thread count and config sync bucket apply:
   - **Keep this node's listen address, TLS, thread count and config sync bucket**: these four settings of this node stay as they are. This is the default. A backup from another node holds the listen address of that node, and a node that restarts with a listen address that another process uses does not start.
   - **Take the listen address, TLS, thread count and config sync bucket of the backup**: this node uses these four settings of the backup after the next restart.
5. Click **Restore**. After a successful restore, the page reloads and lists what the restore did. When the restore kept a setting of this node, the list names the setting, the value that this node keeps and the value that the backup had. When the restore replaced the admin password, the list says "The admin password is now the password of the backup."

   ![The Restore backup dialog lists what to restore; callout 1 marks the four restore modes, callout 2 marks the settings of this node (listen address, TLS, thread count and config sync bucket), callout 3 marks Replace and Merge for the users and groups that exist now, and callout 4 marks the Restore button.](/_/screenshots/backup-restore-modes.webp)

When the backup changes where stored objects are served, the restore does not start at once. This happens, for example, when the backup routes a bucket to another backend, gives a backend another access key ID, or holds another data directory for a filesystem backend, which is the usual case when you restore onto a fresh instance. A dialog lists each change under **Stored Objects Not Served**, with a tick box for each one. The objects are not deleted, but the proxy looks for them in the new place and serves none of those that are not there. Tick every box and click **Apply** to restore. The proxy can ask a second time, when the configuration changed while the dialog was open. When you click **Cancel**, nothing is restored, and the page says so.

In declarative IAM mode, the YAML file owns the users and groups, so the dialog offers only **Config only**. To restore users, groups and OIDC providers in that mode, edit `access.iam_*` in the YAML file and apply it.

With the admin API, send the zip in the body of a `POST` request:

```bash
curl -b cookies -X POST \
  -H "Content-Type: application/zip" \
  --data-binary @dgp-backup-20260612-090000.zip \
  "https://s3.acme.example/_/api/admin/backup?mode=preserve-bootstrap&iam=replace"
```

When the backup changes where stored objects are served, the restore answers `422` and changes nothing. The body lists each change in `storage_changes` and gives one value in `storage_confirm_all`. Read the rows, and send the same zip again with that value in the `X-DGP-Confirm-Storage-Change` header:

```bash
curl -sS -b cookies.txt -X POST \
  -H 'Content-Type: application/zip' \
  -H 'X-DGP-Confirm-Storage-Change: all@<digest from the 422 answer>' \
  --data-binary @dgp-backup-20260612-090000.zip \
  "https://s3.acme.example/_/api/admin/backup?mode=preserve-bootstrap&iam=replace"
```

The script `scripts/restore-full-backup-zip.sh` prints the rows of such an answer and the `all@<digest>` value that confirms them, and then it stops without restoring anything. Read the rows, and then run the script again with `--confirm-storage-change all@<digest>` as its first arguments. The script sends that value and nothing else, so it confirms only the rows that you read. When the rows changed in the meantime (for example because another admin changed the configuration), the proxy refuses the restore again, and the script prints the new rows and their new value and stops.

The `mode` parameter selects what to restore, the `iam` parameter selects `replace` or `merge`, and the `node_settings` parameter selects `keep` (the default) or `backup`. With `node_settings=keep`, a restore that includes the config leaves the listen address, the TLS settings, the blocking thread count and the config sync bucket of this node as they are, and the answer lists each kept setting in `node_settings`. With `node_settings=backup`, the restore applies the values of the backup, and the answer has a warning for each one that needs a restart:

| Dialog choice | `mode` | Restores the admin password |
|---|---|---|
| Everything except the admin password | `preserve-bootstrap` | no |
| Config only | `config-only` | no |
| Users and groups only | `iam-only` | no |
| Everything, including the admin password | `full` | yes |

Without a `mode` parameter, the API restores in `full` mode, which also restores the admin password. The dialog starts from **Everything except the admin password** instead.

The import is atomic. The proxy unpacks all four parts and verifies their sha256 before any state changes. The proxy then applies the configuration and the secrets as one config write, then the admin password and the IAM state, and it writes the OAuth client secrets last. The live OAuth providers pick up these secrets without a restart. Before the first of these steps, it records the running configuration, the admin password and the IAM database. When a later step fails, the proxy puts the recorded state back, in memory and in the config file, so a failed restore leaves the instance as it was before. There are two exceptions for the configuration. When another config write came after the restore wrote the configuration, the proxy keeps that write and does not put the configuration back. When the put-back would remove an encryption key that a bucket now writes with, the proxy also keeps the restored configuration, because objects written in the meantime need that key. In both cases the restored configuration stays live and the proxy queues its re-encrypt jobs, and the error says that the configuration was not put back and names each re-encrypt job that runs. The proxy remaps `external_identities` through the imported user and provider IDs, so OAuth users keep working. Each sign-in link keeps the issuer that made it, so a link restored onto a provider with another issuer URL stays inactive. The proxy also accepts a legacy JSON-only body for IAM-only restores from pre-v0.8.4 scripts.

A restore of the config must be saved to the config file, or it would revert at the next restart. When the config file is read-only, for example because a Docker Compose file, the Helm chart or the Kubernetes operator mounts it read-only, the proxy refuses every mode that restores the config, before it changes anything. It answers `409` with the error `config_file_read_only`. On such an instance, restore with **Users and groups only** (`mode=iam-only`), and change the config in the YAML of your deployment.

A restore of users, groups and OIDC providers is point-in-time by default (`iam=replace`). The proxy deletes every user, group, OIDC provider, mapping rule and external identity that exists now, and then writes the rows from the backup, in one database transaction. So after the restore, the instance holds exactly the backup's users and groups: a user that someone created after the backup is gone, and a user that someone changed after the backup has the backup's settings again. If any row fails to write, the transaction rolls back and nothing changes. The proxy keeps the backup's user IDs, so OAuth logins keep working, and it ends the OAuth sessions of users that the restore deletes. A merge (`iam=merge`) adds the users and groups that the instance does not have and does not change the ones that it has. A merge also adds a group mapping rule only when the instance has no rule with the same provider, priority, match and group, so a second merge of the same backup adds no rules. The proxy skips a mapping rule when the backup does not hold the rule's OIDC provider, because a rule without its provider would apply to every provider. The restore result counts these rules in `rules_skipped`.

Only the `full` mode restores the admin password: when the zip's `secrets.json` carries a bootstrap password hash that differs from the running instance's, the instance adopts it, and the backup's admin password works from then on. The hash does not encrypt anything, so this is safe. The proxy replaces the admin password only for a session that logged in with the bootstrap password, because the other ways to change it (`PUT /_/api/admin/password`) also need the current password. A restore on a fresh instance works, because you sign in there with the bootstrap password of that instance. When the restore replaces the admin password, the answer carries `bootstrap_password` with the sentence "The admin password is now the password of the backup." When an IAM administrator or an OAuth administrator sends a `full` restore, the proxy keeps the running password and the answer carries `bootstrap_password` with the reason. There is a second exception: when `DGP_BOOTSTRAP_PASSWORD_HASH` is set, it sets the hash at every start, so the restore keeps the running password, logs a warning, and answers with the same field. The modes `preserve-bootstrap`, `config-only` and `iam-only` keep this instance's admin password.

A backup of format 2 or older (from an earlier release) stored the groups that mapping rules gave as memberships. A restore of such a backup does not restore the memberships of SSO users: the restored mapping rules give their groups again. To keep each such membership that no restored rule gives, add `keep_external_memberships=true` to the query. The proxy then stores it as a membership that an admin gave. The result lists the memberships in `external_memberships_dropped` and `external_memberships_kept`.

The zip carries the IAM state as plain JSON (`iam.json`). Every user in it has an `id`. A backup whose users have no `id` (from a release before the id was exported) is refused with `400`; restore it with release 2.2.3, export a new backup there, and restore that one. So a restore onto a **fresh instance** does not need the old instance's config DB key: the fresh instance writes the imported users into its own database, under its own key. The zip's `secrets.json` holds the bootstrap password hash only when the config file held it; a hash that came from the environment is not in the backup.

## Snapshot the DB file

`deltaglider_config.db` is safe to copy at the file level, because it is encrypted at rest. The snapshot is useful only if you **keep the config DB key with it**: without the key, nobody can open the file. The key is the value of `DGP_CONFIG_DB_KEY` or, when that variable is unset, the content of the key file `deltaglider_config.db.key` next to the DB. Store the key in your secret manager, and the snapshot restores onto any instance that starts with the same key. A snapshot from a release that came before the config DB key is encrypted with the bootstrap password hash instead; an instance that starts with that hash re-encrypts it with its config DB key on the first start.

## The xattr warning (filesystem backend)

If you back up a **filesystem backend's data directory** with file copies, your tool must preserve extended attributes, because the per-object metadata lives in the `user.dg.metadata` xattr on the inode of each file. A tool that copies contents but drops xattrs (older `rsync` without `-X`, many archive tools) produces a restore where encrypted objects fail to read and delta objects lose their metadata.

```bash
rsync -aX /var/lib/deltaglider_proxy/data/ /backup/dgp-data/   # -X = preserve xattrs
```

The usual symptom after a bad restore is that reads return 500 with "the object body is proxy-encrypted but its metadata names no encryption". See [Troubleshooting](troubleshooting.md).

### Restore encrypted objects under the same names

The sealed metadata of an object that the proxy encrypts is bound to its real bucket name, its folder and its name. A backup of the backend data therefore restores readable encrypted objects only under the same bucket names and the same keys. An encrypted object that you restore into another bucket, or under another key, fails to read with "the sealed metadata of … failed authentication" ([Copies outside the proxy](../reference/encryption.md#copies-outside-the-proxy)). To move restored objects to another bucket, restore them under their original names first, and then copy them through the proxy.

## Verify

After a restore:

```bash
# Health
curl -s https://s3.acme.example/_/health

# IAM users came back
curl -b cookies https://s3.acme.example/_/api/admin/users | jq '.[] | .name'
# expect: ci-uploader, backup-bot, dana, ...

# A known object still reads byte-identical
aws --endpoint-url https://s3.acme.example s3 cp s3://releases/known-file ./out
sha256sum out   # matches the recorded checksum
```

Then log in to the admin UI. After a restore in `full` mode from a session that logged in with the bootstrap password, the admin password of the backup works. After any other mode, the admin password of this instance still works.

## Related

- [How to upgrade the proxy](upgrade.md): backup is step 1 of every upgrade
- [How to run multiple instances (HA)](run-multiple-instances.md): what config sync is for
- [Admin API reference](../reference/admin-api.md): backup endpoint details
- [Troubleshooting](troubleshooting.md): SQLCipher and xattr failure symptoms
