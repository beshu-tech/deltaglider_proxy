# Authentication and access

Reference for the proxy's authentication modes, the bootstrap password, SigV4 verification, backend credentials, client configuration, anonymous access, and error responses.

## Authentication modes

| Mode | Activated by | What is verified |
|------|--------------|------------------|
| **Bootstrap** | A single credential pair in `access.access_key_id` / `access.secret_access_key` (env: `DGP_ACCESS_KEY_ID` / `DGP_SECRET_ACCESS_KEY`). Default on a fresh install. | SigV4 signature against the shared secret. Admin GUI access requires the bootstrap password. |
| **IAM** | One or more IAM users in the encrypted config DB (`deltaglider_config.db`). Activates when the first user is created. The first user can come from the admin GUI, declarative YAML, or OAuth auto-provisioning. | SigV4 signature against the per-user secret looked up by access key ID, then ABAC permission evaluation. Admin GUI access is permission-based. |
| **OAuth/OIDC** | A configured provider of type `oidc` (any OpenID Connect issuer, for example Google, Okta, or Azure AD). | The provider's JWT: algorithm from header, audience, issuer, nonce; the flow uses PKCE and a state parameter. Applies to browser sessions only. The S3 API still uses SigV4. The first login of an account creates an IAM user only when a group mapping rule matches the account; the proxy refuses any other first login, unless the provider's `extra_config` sets `provision_unmapped: true`. Permissions come from the groups of the mapping rules. Only a user with admin permissions gets an admin session. Every other user gets a browser-only session that opens the file browser and refuses the admin API. The one exception is the bulk copy, move, delete, and ZIP actions of the file browser (`/_/api/admin/objects/*`): they accept a browser-only session and check every key against the user's own IAM permissions, as the S3 API does. |
| **Open access** | `access.authentication: none` (env: `DGP_AUTHENTICATION=none`). | No identity. An unsigned request is served. A signed request is served only when its secret key is the same as its access key (for example `dummy` / `dummy`), because the proxy still checks the signature to read signed and chunked uploads; any other pair gets `403 SignatureDoesNotMatch`. Development only. |

The proxy refuses to start without authentication credentials unless `authentication: none` is set explicitly. IAM users count as credentials: a config with declarative `access.iam_users`, or a config DB that already holds IAM users, starts without a bootstrap SigV4 pair. When IAM users exist, the proxy checks an S3 request only against the IAM users, so the bootstrap pair on its own no longer works. In `gui` mode, the creation of the first IAM user carries the bootstrap pair over as a `legacy-admin` IAM user, so the pair keeps working. In `declarative` mode the YAML file lists every IAM user, so the bootstrap pair works only when one of the `iam_users` carries it. The bootstrap password still opens the admin GUI in both modes. The file browser then gets the bootstrap pair only when the S3 API accepts it; otherwise it asks for S3 credentials.

When IAM users exist, the sign-in page asks for the access key ID and the secret access key of an IAM user:

![The sign-in page of a proxy with IAM users asks for an access key ID and a secret access key; the box marks the two fields.](/_/screenshots/login-iam.webp)

### When no credential would be left

The proxy decides what to do with S3 requests while no IAM user exists from the current configuration. When the bootstrap SigV4 pair is set, the pair signs requests. When `authentication: none` is set, the proxy gives open access. Otherwise the proxy refuses every S3 request. The proxy makes this decision again at every configuration change, so a change to `authentication` takes effect at once.

For this reason the proxy refuses (`409`) every admin change that would leave no credential: no IAM user, no bootstrap pair and no `authentication: none`. The refused changes are the deletion of the last IAM user, the removal of the bootstrap pair, the removal of `authentication: none` while no IAM user exists, a declarative apply without `iam_users`, and an IAM restore without users. Create an IAM user or set a bootstrap pair first. Disabling a user is not refused, because the user still exists and you can enable it again. A configuration sync from another instance can still remove the last IAM user, because the instances must agree on one IAM database. The proxy then logs a warning and writes the audit entry `iam_sync_emptied`. While `authentication: none` is set, such a sync gives open access at once, and nobody confirms it, because the instance cannot refuse a sync. In that state the sign-in page offers the admin password and explains why S3 refuses every request; after the sign-in, the admin GUI opens on **Access → Users**, where you can create a user.

The **Access → Credentials & mode** page (`/_/admin/access/credentials`) shows the configured bootstrap access key ID, because an access key ID is not a secret. The secret is never shown. An empty field on that page keeps the current value, so clearing the fields does not remove the pair. To remove the pair, use **Remove bootstrap credentials** on the same page (`DELETE /_/api/admin/config/bootstrap-credentials`), or delete both keys from the YAML config. The proxy refuses the removal (`409`) when no IAM user exists and `authentication: none` is not set, because the proxy would then have no credentials to check S3 requests against. When `DGP_ACCESS_KEY_ID` sets the key, the page does not offer the removal, because the environment variable would keep the key in place.

A configuration change that gives S3 requests with no key more access needs a confirmation. Three changes do this. The first is a change that makes open access take effect, for example the removal of the bootstrap pair while `authentication: none` is set. When IAM users exist, the same change only means that the deletion of the last IAM user opens every bucket, and the confirmation says so. The second is a new public prefix on a bucket. The third is a change of the `allow-anonymous` request rules: the proxy cannot compute which requests such a rule lets through, so it asks for every change of the rules that can let a request with no key through. A change that only adds `deny` rules asks nothing, because a `deny` rule cannot let a request through and hides every key it matches from a listing. A `reject` rule still asks: a listing shows a key that a `reject` rule matches, so an added `reject` rule can widen what a request with no key lists. While open access is in effect and no rule refuses a request, a rule change asks nothing, because every request already passes. A switch to `authentication: none` while the bootstrap pair or IAM users still sign changes nothing, so it needs no confirmation. While `authentication: none` is set, an IAM write that removes every IAM user gives open access, so it also needs the confirmation: the deletion of the last user, a full-IAM import with no users, and an IAM-only restore with no users. The admin GUI shows one tick that names the effect, and Apply waits for the tick. The API refuses the change with the field `open_access` ([the open-access confirmation](admin-api.md#the-open-access-confirmation)). S3 authentication itself does not change.

```yaml
# validate
access:
  access_key_id: dgp-shared-key
  secret_access_key: dgp-shared-secret
```

The orthogonal `access.iam_mode` selector (`gui`, default, or `declarative`) controls where IAM state lives: the encrypted DB or the YAML file. In `declarative` mode, admin-API IAM mutation routes return `403 { "error": "iam_declarative" }` and the YAML is reconciled into the DB on every config apply. See [Declarative IAM](declarative-iam.md).

OAuth providers appear as buttons on the `/_/` login page:

![The sign-in page of a proxy with the Okta provider; the arrow points at the Sign in with Okta button above the link to sign in with credentials.](/_/screenshots/sso-login-button.webp)

### OIDC provider settings (`extra_config`)

The `extra_config` object of an OIDC provider accepts only the keys in this table. Each key changes how the proxy talks to the provider or how it treats a sign-in.

| Key | Type | Default | Effect |
|-----|------|---------|--------|
| `allow_local` | boolean | `false` | When `true`, the issuer URL and the endpoints that its discovery document names may use `http://` and private addresses. Cloud metadata addresses stay refused. |
| `ca_cert_path` | path to a PEM file | none | The certificates in the file are added to the trust roots for this provider. |
| `prompt` | string | `select_account` for Google, none for other providers | The `prompt` value of the authorization request. An empty string sends no `prompt`. |
| `require_email_verified` | boolean | `true` | When `false`, the proxy accepts a sign-in whose email the provider does not mark as verified. |
| `provision_unmapped` | boolean | `false` | When `true`, the first sign-in of an account that no mapping rule matches still creates an IAM user with no permissions. |

The proxy refuses any other key, and a value of the wrong type, when the provider is saved. This applies to the admin API, the admin UI, declarative YAML (the config file at startup, `config apply`, a section change and `config lint`) and a backup restore. The error names the key and lists the keys that the proxy accepts. Because of this check, a stored key always has an effect: a misspelled key cannot look like a setting that the proxy ignores. There is no key that limits sign-in to email domains. To admit only some domains, use a group mapping rule of type `email_domain` and leave `provision_unmapped` off, so that the proxy refuses the first sign-in of every account that no rule matches.

An `extra_config` value must be an object. The proxy refuses a list, because a list could be read by position.

An earlier release could store a provider with a key that the proxy does not know. Such a provider still appears in the list, and its `extra_config` shows the stored key. The admin API adds `extra_config_refused` to the provider with the reason, and both admin interfaces mark the provider as having refused settings. The proxy refuses every sign-in through it, and a test connection names the key. Sign-in with other providers and with the bootstrap password still works.

A sign-in uses the provider row that is stored at that moment. The proxy checks the row when the sign-in starts and again before it creates the session. The row must be enabled, its `extra_config` must load, and it must have a client ID, a client secret and an issuer URL. When a row changes outside the admin API (for example a row that another instance wrote), the next sign-in follows the new row, and no restart is necessary. The sign-in page offers only a provider that can sign in. For an enabled provider that cannot sign in, the admin API adds `sign_in_blocked` with the reason (for example "the client secret is not set"), and both admin interfaces show the reason. The visitor sees only "This sign-in provider is not available. Ask your administrator."; the reason goes to the log.

An edit that does not send `extra_config`, for example a request that disables the provider, is accepted and keeps the stored settings, so the provider still refuses every sign-in. Such an edit cannot change the issuer URL or the provider type, because the proxy cannot check them against settings that it refuses. To repair the provider, save it with a valid `extra_config`. In the admin UI, open the provider and save it: the form names the keys that it drops, and it sends only the known keys. Because the settings change, the proxy clears the stored client secret unless you type it again in the same save.

## Bootstrap password

One infrastructure secret with two roles:

| Role | Mechanism |
|------|-----------|
| Signs admin session cookies | HMAC-based session authentication for the admin GUI |
| Gates admin GUI access | Required to open settings in bootstrap mode (before IAM users exist) |

The bootstrap password does **not** encrypt the config database. The database has its own key, which the next section describes. So a change of the bootstrap password never makes the IAM database unreadable.

Generation and reset facts:

- **Auto-generated** on first run when not set. The plaintext is printed to stderr only when stderr is a TTY. In containers and CI, the proxy does not print the password, because captured logs are kept. The hash is saved to `.deltaglider_bootstrap_hash` (mode 0600). To get a password that you know, run `--set-bootstrap-password`, or set `DGP_BOOTSTRAP_PASSWORD_HASH` before the first start.
- **Set explicitly** via `DGP_BOOTSTRAP_PASSWORD_HASH` (bcrypt, or base64-encoded bcrypt to avoid `$` escaping in Docker). YAML: `advanced.bootstrap_password_hash`.
- **Reset** via the `--set-bootstrap-password` CLI flag, which reads the new plaintext from stdin. The IAM database keeps all of its users, OAuth providers, and group mappings.
- **Change at runtime**: `PUT /_/api/admin/password` verifies the current password and writes the new hash to `.deltaglider_bootstrap_hash`. Because the request checks a password, it counts against the same sign-in lockout as the login. A wrong guess writes the audit entry `change_password_failed`. After the change, the proxy ends every other bootstrap session, because they started under the old password; the session that made the change stays. When `DGP_BOOTSTRAP_PASSWORD_HASH` is set, this request fails with `409`, because the variable sets the hash again at every start and the change would be lost at the next start. In that case, run `--set-bootstrap-password` to get the new hash, set the variable to it on every instance, and restart.

## Config database key

The encrypted config database (`deltaglider_config.db`, SQLCipher) holds IAM users, groups, OAuth providers, and group mapping rules. The proxy takes its key from the first of these sources:

| Source | When to use it |
|--------|----------------|
| `DGP_CONFIG_DB_KEY` | Required when `config_sync_bucket` is set, and it must have the same value on every instance. Use at least 32 characters, for example the output of `openssl rand -hex 32`. |
| Key file `deltaglider_config.db.key` | The default for a single instance. The proxy generates a random key into this file (mode 0600) on the first start, next to the database. |

Facts about the key:

- **Back up the key with the database.** A copy of `deltaglider_config.db` is useless without its key. If you lose the key, the IAM data cannot be recovered.
- **An empty or unreadable key file stops the start** when the key file is the only key source. The proxy never replaces an existing key file, because a new key would make the database unreadable. When `DGP_CONFIG_DB_KEY` is set, the key file is only a fallback for the move from the file to the variable, so the proxy logs a warning, leaves the file alone, and starts with the variable.
- **A database that only the bootstrap password hash opens**: releases before 2.0 encrypted the database with that hash. This release does not read the hash as a key. Start release 2.2.3 once with `DGP_CONFIG_DB_KEY` set (or with the key file), so that it re-encrypts the database, and then upgrade.
- **Move from the key file to `DGP_CONFIG_DB_KEY`**: set the variable and restart. The proxy opens the database with the key file and re-encrypts it with the variable's value.
- **Rotate the key**: `DGP_CONFIG_DB_KEY_PREVIOUS` holds the old key during a rotation. A database that opens only with it is re-encrypted with `DGP_CONFIG_DB_KEY` at start, together with the sync merge base next to it. The key exists only in the environment or the key file, so the admin UI and the YAML file cannot rotate it. The steps for one instance and for a fleet are in [How to rotate the config DB key](../how-to/rotate-the-config-db-key.md).
- **A key that opens nothing**: when no key opens the database, the proxy keeps the database as `deltaglider_config.db.bak`, starts with an empty database, and locks the S3 API (`503`) until you restore the right key and restart. The admin GUI has a recovery wizard that tells you whether a candidate key opens the preserved database. `GET /_/ready` answers `503` in this state, so a Kubernetes Service sends no traffic to the pod. Reach the wizard through `kubectl port-forward pod/<name> 9000:9000` (or the container port directly), which does not use the Service.
- **A synced copy opens only with a real key.** A database that an instance downloads from `config_sync_bucket` must open with `DGP_CONFIG_DB_KEY` or `DGP_CONFIG_DB_KEY_PREVIOUS`. The bootstrap password hash never opens it, because the hash is in configuration files and backups.
- **The key is never printed** and never leaves the node: the synced copy in `config_sync_bucket` is encrypted with it.
- **The jobs database uses the same key.** The job state of an instance (replication, lifecycle and maintenance state, run history, the event outbox, and the usage counter of each bucket) is in a second file next to the config database, `deltaglider_jobs.db`. The config sync never uploads it, because its rows belong to one instance. It opens with the same keys as the config database, so a rotation re-encrypts both files at the same start. When no key opens the config database, the proxy does not open the jobs database either, and it leaves the file as it is until the right key is back. In that state the proxy has no usage counters, so it does not enforce bucket quotas. When the config database opens but no key opens the jobs database, the proxy does not start, and it leaves the file as it is. The jobs database holds the running re-encrypt and migrate jobs, and a write gate or a migration route of such a job must not disappear. The usual cause is a key rotation that moved the config database but not the jobs database, for example because the proxy stopped between the two files, or because `DGP_CONFIG_DB_KEY_PREVIOUS` was removed too early. Set `DGP_CONFIG_DB_KEY_PREVIOUS` to the old key again and restart, and the start moves the jobs database to the new key. When the file comes from another installation, move it away and restart: the proxy then creates an empty jobs database.
- **The config database holds no job state.** Releases 2.2 and 2.3 kept empty job tables in it (schema v29). The next release deletes those tables when it opens the file, and the file is then on schema v30, which an older release refuses. A config database below schema v29 needs release 2.2.3 first. See [How to upgrade the proxy](../how-to/upgrade.md#upgrade-every-instance-at-the-same-time-config-db-schema-v30-next-release).

## SigV4 verification

The proxy verifies SigV4 signatures from two sources:

| Path | Source | Use |
|------|--------|-----|
| Header auth | `Authorization: AWS4-HMAC-SHA256 ...` | Standard S3 SDK requests |
| Presigned URL | `X-Amz-Algorithm` + `X-Amz-Signature` query parameters | Browser downloads, shareable links |

Both paths extract the access key ID, resolve the user (bootstrap pair or IAM lookup), and verify the HMAC-SHA256 signature against the secret key using constant-time comparison. Any region is accepted in the credential scope. Presigned URLs expire after at most 7 days (604,800 s) and carry the signing user's permissions. A presigned URL whose `X-Amz-Expires` is missing or outside 1 to 604,800 seconds gets `400`, also when the proxy runs with `authentication: none`. Deny rules apply to presigned requests too. A presigned request that carries an `x-amz-*` header that its `X-Amz-SignedHeaders` query parameter does not list gets `403 AccessDenied`, as on AWS. A presigned link signs the `host` header only, so a header such as `x-amz-copy-source` or `x-amz-meta-*` would otherwise be chosen by whoever holds the link, and would turn an upload into a copy. Headers that do not start with `x-amz-`, for example `Content-Type`, may stay unsigned. A request with header authentication gets the same answer for an `x-amz-*` header that the `SignedHeaders` list of its `Authorization` header does not name: a header that the signer did not sign was added by someone else. The only exception is `x-amz-cf-id`, which CloudFront adds to every request that it forwards and which has no meaning for S3. A client that adds an `x-amz-*` header must sign it.

The proxy supports AWS Signature Version 4 only. A request with SigV2 credentials gets `400 InvalidArgument` before any signature is checked, in every authentication mode. SigV2 credentials are either the query parameters `AWSAccessKeyId` and `Signature`, or an `Authorization` header that starts with `AWS ` followed by an access key and a signature. Use an SDK or client version that signs with SigV4.

### Verify, then re-sign

SigV4 signatures are bound to the Host header and URI path, so the client's signature cannot be forwarded. The proxy verifies it, discards it, and issues its own authenticated requests to the backend using the backend credentials via the AWS SDK.

### Replay detection

The signatures of verified mutating requests (PUT/POST/DELETE) are cached, and a duplicate signature within the replay window is rejected with 400. The window defaults to twice the clock-skew tolerance (`DGP_CLOCK_SKEW_SECONDS`, default 900 s). The proxy accepts a signature that is dated up to the skew in the future, so a signature stays valid for up to twice the skew after its first use, and the default window refuses a captured mutating request for that whole time; `DGP_REPLAY_WINDOW_SECS` sets another window, and `0` disables the check. Idempotent reads (GET/HEAD) are not cached, and a duplicate read is served normally. A duplicate PUT or DELETE that arrives less than one second after the first copy is also served: SigV4 timestamps have 1-second granularity, so an SDK that retries inside the second in which it signed the request (for example after a load balancer lost the response) sends the same signature. The proxy measures that second on its own clock from the first copy, so client clock skew cannot stretch it. A duplicate that arrives later is rejected, and POST requests stay strict. Only a request that succeeds (2xx or 3xx) keeps its signature in the cache, so an SDK retry of a failed request (for example a `503 SlowDown`) is not treated as a replay. Replay rejections do not count toward the auth-failure lockout. The cache is per instance. Full table: [Rate limits and concurrency](rate-limits.md).

## Backend credentials

Two independent credential sets exist: client-to-proxy credentials (above) and proxy-to-backend credentials. For an S3 backend:

```bash
export DGP_BE_AWS_ACCESS_KEY_ID=hetzner-backend-key
export DGP_BE_AWS_SECRET_ACCESS_KEY=hetzner-backend-secret
export DGP_S3_ENDPOINT=https://fsn1.your-objectstorage.com
```

YAML equivalents are `storage.access_key_id` / `storage.secret_access_key` (shorthand) or the fields of the backend `default` in `storage.backends` (canonical). With multiple named backends (for example `hetzner-fsn1`, `aws-dr`), each entry in `storage.backends[]` carries its own `access_key_id` / `secret_access_key`. Filesystem backends such as `local-disk` require no credentials. See [Configuration](configuration.md) for the full field table.

## Client configuration

Any SigV4 client (aws CLI, boto3, Terraform, rclone, Cyberduck) works against the proxy with an endpoint override and proxy credentials.

aws CLI:

```bash
export AWS_ACCESS_KEY_ID=ci-uploader-key
export AWS_SECRET_ACCESS_KEY=ci-uploader-secret
export AWS_ENDPOINT_URL=http://localhost:9000

aws s3 cp fw-2.4.0.tar s3://releases/firmware/widget-3000/fw-2.4.0.tar
aws s3 ls s3://releases/firmware/widget-3000/
aws s3 presign s3://releases/firmware/widget-3000/fw-2.4.0.tar --expires-in 3600
```

boto3:

```python
import boto3

s3 = boto3.client(
    "s3",
    endpoint_url="https://s3.acme.example",
    aws_access_key_id="ci-uploader-key",
    aws_secret_access_key="ci-uploader-secret",
    region_name="us-east-1",
)

s3.upload_file("dump.sql.gz", "db-archive", "nightly/dump.sql.gz")
```

## Public prefixes

Per-bucket configuration grants anonymous read-only access to specific prefixes:

```yaml
# validate
storage:
  buckets:
    downloads:
      public_prefixes: ["public/"]
    docs-site:
      public: true        # shorthand for public_prefixes: [""]
```

Semantics for requests without credentials:

- **Allowed**: GET and HEAD on objects under a public prefix; LIST with a `prefix` parameter inside the public prefix. LIST results stay inside the public prefix and do not show the rest of the bucket.
- **Only four operations**: an anonymous request can run only `GetObject`, `HeadObject`, `ListObjects` and `ListObjectsV2`. The proxy decides this by the S3 operation that the request names, so every other operation gets `403 AccessDenied`: `ListMultipartUploads`, `ListParts`, `HeadBucket`, ACL, tagging, versioning and location requests, and `GetObjectAttributes`.
- **Denied**: PUT, DELETE, COPY, and multipart uploads, always.
- **Identity**: anonymous requests run as a built-in `$anonymous` user with scoped read+list permissions (including `s3:prefix` conditions for LIST). Each anonymous request that a public prefix admits writes a proxy log line with `action=public_read` and `user=$anonymous`. The same event goes into the audit log of the admin UI, with the matched request rule and the method in the `extra` field of the entry.
- **No build metadata**: a HEAD or GET from an anonymous caller does not return `x-amz-meta-dg-tool`, because that value names the proxy version. A `metadata=true` LIST from an anonymous caller lists no storage facts at all. Authenticated callers that may read every object in the folder, and every caller in open-access mode, still receive them (see [Storage facts on write responses](s3-api-compatibility.md#storage-facts-on-write-responses)).
- **Lockouts**: the failed-sign-in lockout does not block public reads. A client address that the proxy locked out still gets the objects under a public prefix.
- **Credentials win**: a request carrying valid SigV4 credentials gets full IAM evaluation regardless of public-prefix configuration.
- **Matching**: a trailing `/` is significant: `public/` matches `public/...` but not `publicity/`. The empty prefix `""` makes the entire bucket public (logged as a startup warning). Prefixes containing `..`, null bytes, or `//` are rejected.

The proxy creates one request rule named `public-prefix:<bucket>` for each bucket that has public prefixes, and checks these rules after your own `admission.blocks[]` rules (see [Configuration](configuration.md#admission-chain)). The coordination bucket (`config_sync_bucket`) cannot be public, and a config that tries to make it public is refused.

## What an unauthenticated caller can see

Nothing that the proxy serves without a login names the running build:

- `GET /_/api/whoami` returns `version` and `build_time` only to a live session. Without one, it returns only the auth mode and the list of sign-in providers, which the login page needs.
- `GET /_/health` answers without a version.
- The `version` label of `deltaglider_build_info` on `/_/metrics` is empty, unless `DGP_METRICS_EXPOSE_VERSION=true`. `/_/metrics` itself is public, unless `DGP_METRICS_BEARER_TOKEN` is set: then it needs `Authorization: Bearer <token>` or an admin session.
- The product docs are served by `GET /_/api/docs` to a live session only, and the UI bundle holds no version string.
- Anonymous reads of a public prefix get no `x-amz-meta-dg-tool` (see [Public prefixes](#public-prefixes)).

## Error responses

S3-path errors are returned as standard S3 XML error documents:

| Error code | HTTP status | Cause |
|------------|-------------|-------|
| `AccessDenied` | 403 | No credentials on a non-public path (anonymous), or credentials with a verified signature but without a matching Allow / with a matching Deny (denied). The response shape is the same in both cases. |
| `SignatureDoesNotMatch` | 403 | Signature verification failed, or the access key id is unknown or disabled |
| `RequestTimeTooSkewed` | 403 | Request timestamp outside the clock-skew tolerance |
| `InvalidArgument` | 400 | Malformed Authorization header, unparseable date/expiry, or replayed mutating signature |
| `SlowDown` | 503 | The access key id is locked out at the client address after too many refused signatures, and this request's signature was refused too. A request whose signature verifies is never answered with it. The response carries `Retry-After`, and the message names the wait. |

The proxy answers `403 AccessDenied` to every S3 request to the coordination bucket (`config_sync_bucket`), for every identity, because that bucket holds the synced IAM database, the replication leases, and the reference locks. The bucket is also left out of ListBuckets. Every admin API request that names that bucket answers `403` too: jobs, scans, usage and savings reads, and the bulk object operations.

The S3 lockout counts only a request whose signature the proxy checked and refused. A request without credentials or with a malformed `Authorization` header does not count, so anonymous traffic behind a shared load-balancer address cannot lock that address out. A request with an unknown or disabled access key id gets the same answer as a known key with a wrong secret (`403 SignatureDoesNotMatch`), on header, presigned and form requests alike, so the answer does not tell which key ids exist. The proxy shows the result of an authorization check (`403 AccessDenied` for a resource that the key may not use) only to a caller whose signature it has verified. A request with a wrong secret gets `SignatureDoesNotMatch` whether the resource is allowed or not, so nobody can learn what a key may do without its secret. The proxy counts every failed signature under the pair of client address and access key id exactly as the client sent it, whether that id exists or not. A known and an unknown id therefore get the same delay and the same lockout. A lockout never refuses a request whose signature verifies: during the lockout of a key id at an address, the proxy still checks the signature of every request, answers `503 SlowDown` only when the check fails, and neither refuses nor delays a request that passes it. So someone who shares an address with a client cannot lock that client out by sending bad signatures for its key id. A signed request holds one place of the limit of its pair while its signature is checked, so requests sent at the same time get no more guesses than requests sent one at a time. The proxy keeps at most 65,536 pairs, and at most 1,024 pairs for one client address; the further key ids of that address count together as one key. A pair leaves the table only when its count or its lockout ends, never to make room. When the table is full, the proxy does not count a failed signature of a pair that is not in the table: it gets its usual answer after the longest delay. A request whose signature verifies is served as always.

Admin-API errors are JSON, not XML (see [Errors](admin-api.md#errors) for the body): IAM mutations in declarative mode return `403 { "error": "iam_declarative" }`; admin endpoints without an AdminGui session return `403 { "error": "admin_session_required" }`, and an admin session whose user is no longer an enabled admin (its admin rights were removed, or the user was disabled) returns `403 { "error": "not_admin" }`. An admin whose admin rule has an `aws:SourceIp` condition that allows other addresses only gets `403 { "error": "admin_address_not_allowed" }` from an address outside it. A sign-in while the proxy holds 1,024 open sessions returns `503 { "error": "sessions_full" }`; a new sign-in ends only an older session of the same user, never a session of another user. A sign-in with the bootstrap password is not refused for this reason, so an operator can always sign in: those sessions have their own limit of 100. A locked-out admin sign-in (password, IAM keys, browser connect) answers `429` with `Retry-After` and `{ "error": "too_many_attempts", "message": "… Try again in N min.", "retry_after_secs": N }`. The single sign-on authorize and callback pages answer `429` with `Retry-After` and an error page that names the wait.

## Related

- [About authentication and access control](../explanation/security-model.md)
- [IAM permissions and conditions](iam-permissions.md)
- [How to create IAM users and groups](../how-to/create-iam-users.md)
