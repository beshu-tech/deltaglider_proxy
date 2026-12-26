# Admin API

*Every endpoint under `/_/api/admin/*`, grouped by purpose.*

The admin UI and GitOps integrations talk to this surface. All mutation routes require a session cookie (issued by `POST /_/api/admin/login`). Sessions are IP-bound: the proxy rejects a token that comes from a different source IP. Sessions default to a 4-hour TTL (`DGP_SESSION_TTL_HOURS`).

A browser marks each request with a `Sec-Fetch-Site` header, and it adds an `Origin` header to cross-origin requests. The proxy refuses, with `403 cross_origin_request`, every `POST`, `PUT`, `PATCH` or `DELETE` under `/_/` that such a header marks as coming from another origin. The session cookie is `SameSite=Strict`, but that attribute does not stop a page on a sibling subdomain, because such a page belongs to the same site. A client that sends neither header, such as `curl` or `config apply`, is not a browser page, so the check lets it through. Development mode (`DGP_CORS_PERMISSIVE=true`) turns the check off.

This page documents only the admin endpoints. The S3-compatible API lives under `/`, and the AWS S3 documentation describes it.

## Errors

When an admin request fails, the response body is JSON with the content type `application/json` and two fields:

```json
{"error": "not_found", "message": "This rule no longer exists.", "entity": "rule"}
```

The `error` field holds a stable machine code, and the `message` field holds a sentence for a person to read. A script should decide on the HTTP status and on `error`, and it should show `message` without parsing it, because the wording of a message can change between releases. The `error` field holds the code and not the text because clients already matched on codes such as `iam_declarative` and `admin_session_required` in that field.

Most errors carry the code of their status:

| Status | `error` |
|---|---|
| `400` | `invalid_request` |
| `401` | `unauthorized` |
| `403` | `forbidden` |
| `404` | `not_found` |
| `409` | `conflict` |
| `412` | `precondition_failed` |
| `413` | `payload_too_large` |
| `415` | `unsupported_media_type` |
| `422` | `unprocessable` |
| `429` | `rate_limited` |
| `503` | `unavailable` |
| any other `5xx` | `internal` |

Some refusals carry a more specific code, so that a client can tell them apart from other errors with the same status: `invalid_path` and `invalid_bucket` (see below), `cross_origin_request` (`403`), `iam_declarative` (`403`), `admin_session_required` (`403`, a file-browser session on an admin route), `not_admin` (`403`, an admin session whose user is no longer an enabled admin), `admin_address_not_allowed` (`403`, an admin session whose admin rule allows other client addresses only), `users_not_loaded` (`503`, an admin session of an IAM user while the proxy has not yet loaded its users), `sessions_full` (`503`, a sign-in while the proxy holds the most sessions that it keeps; a sign-in with the bootstrap password is not refused), `version_required` (`428`) and `invalid_version` (`400`) (see "Optimistic concurrency of users, groups, providers and mapping rules" below), `atomic_writes_required` (`409`, a bucket create or a migrate that would make the proxy encrypt on a backend without atomic writes; this body also carries `atomic_writes`, described below), and `too_many_attempts` (`429`, a sign-in lockout; this body also carries `retry_after_secs`). A bulk copy, move or delete that the admission check of the bucket refuses also carries a `reason` field and the header `x-deltaglider-reason`, with the values of [Why a write is refused](s3-api-compatibility.md#why-a-write-is-refused). A maintenance job answers `409`.

A request that acts on an item that does not exist, for example one that another admin deleted, answers `404` with the code `not_found`, the field `entity` and one fixed sentence: "This user no longer exists." The `entity` is one of `user`, `group`, `provider`, `mapping_rule`, `external_identity`, `session`, `backend`, `bucket`, `job`, `rule`, `event` and `destination`. A script can decide on `entity`, and the admin interface shows the sentence and removes the item from its list. A `404` without `entity` names no item, for example a path that no admin route matches.

A server error never sends the text of the underlying failure, because that text can hold internal details such as database errors or file paths. The proxy writes the detail to its log, and the response is `{"error": "internal", "message": "internal server error; the server log has the details"}` with the original status. A few server errors carry a message that the proxy writes for the operator instead of the generic one. A `503` with the code `unavailable` says what is unavailable, for example `Config DB not available.` or a backend that the health check closed. A `500` can say what failed and what state it left, for example that a rule delete could not be saved to the config file and that nothing changed. These messages never quote the underlying error.

Some endpoints answer with a body of their own, which the sections below describe. The config write endpoints answer a refusal with `{success: false, error}` (the backend endpoints), `{ok: false, error}` (the section endpoints, validate and `PUT /_/api/admin/password`) or `{applied: false, error}` (`POST /_/api/admin/config/apply`). In those bodies, `error` holds the text of the refusal and there is no `message` field. A config write that would make the proxy encrypt on a backend without atomic writes answers `409`, and its body also has `atomic_writes: {code, backend, probe, probe_result, doc_url}`: `code` is `atomic_writes_required`, `probe` is `non-cas` (the backend does not support atomic writes) or `unknown` (the proxy could not verify them), and `probe_result` says the probe result in plain words ([Encryption needs atomic writes](encryption.md#encryption-needs-atomic-writes)). A backup import answers a failed stage with `{error, stage, context, detail}`, and a refused storage change adds `storage_changes`, `storage_confirm_all` and, when there are any, `encryption_downgrades`, and `POST /_/api/admin/config/sync-now` answers with `{downloaded, status}`. A request that never reaches the proxy can fail with a body that a reverse proxy wrote, for example an HTML page with `413`, `502` or `504`.

### Bad input

A request body, query string or path parameter that the proxy cannot accept gets `400` with the error body. The message is one plain sentence that names the field and the rule that the value breaks, for example `dest_prefix: invalid path "../x/": '.' and '..' segments are not allowed.`, `The field "name" must be text.` or `The field "name" is required.`. The code is `invalid_path` for an object key or prefix with a `.` or `..` segment, a leading `/` or a NUL character, `invalid_bucket` for a bucket name that breaks the S3 naming rules, and `invalid_request` for every other bad input, such as a missing field or a body that is not valid JSON. Every message of the error body is a sentence: it starts with a capital letter and ends with a full stop. A body that is a JSON array, a string or a number gets `The request body must be a JSON object.`. A body sent without the `application/json` content type gets `415` with the same JSON shape.

A JSON body never carries a field that the proxy does not read. The proxy refuses a field that it does not know with `400` and the code `invalid_request`, at any depth of the body, and the message names the field with its path, for example `The field "items[0].replac" is not known here.`. The rule covers every admin request body, the `params` of a job start, and a section body after the proxy merges it into the running section, so it also covers the fields of a replication or lifecycle rule. Before, the proxy dropped such a field. A copy job with a misspelled `no_overwrit` therefore replaced an object at the destination, and a delete job with a misspelled `delay_sec` started at once, without its Undo time. Remove the field, or correct its spelling. A field that holds data rather than settings, such as the keys of `etags` in a delete job, is not checked.

A route that reads a query string refuses a parameter that it does not read, with `400` and the code `invalid_request`, and the message names it, for example `The query parameter "iam_mode" is not known here.`. Before, the proxy dropped such a parameter, so a backup restore with `iam_mode=merge` in place of `iam=merge` replaced the IAM rows. A route that reads no query string ignores one. The OAuth callback (`/_/api/admin/oauth/callback`) is the one exception, because the identity provider adds parameters of its own to it.

An endpoint whose body is optional (clone a user or a group, rotate the keys of a user) reads a request without a body as no body. A request that sends a body without `Content-Type: application/json` gets `415`; the proxy does not ignore the body.

A request with a bucket name that breaks the S3 naming rules gets `400`, with the rule that the name breaks. A request that names a bucket that no backend has gets `404` with the message `Bucket X does not exist.`, on every route that acts on a bucket (usage, object list and search, ZIP, jobs, the filter preview and the preview of a lifecycle rule). Two answers differ by design: the encryption preview of a bucket name that you plan to create, and a job for several buckets, which answers for each bucket in `errors`.

### Unavailable databases

An endpoint that needs the encrypted config DB (for example IAM users, groups, external auth, backup and declarative IAM) answers `503 unavailable` with the message `Config DB not available.` when the instance has no config DB open. An endpoint that needs the jobs DB (the event log and the job actions) answers `503 unavailable` with the message `Jobs DB not available.` when the instance has no jobs DB open. That is the case when the config DB key does not open the config DB, see [Config database key](authentication.md#config-database-key).

## Authentication and session

| Method | Path | Purpose |
|---|---|---|
| `POST` | `/_/api/admin/login` | Bootstrap password → session cookie |
| `POST` | `/_/api/admin/login-as` | Log in as an IAM user (access_key_id + secret_access_key) |
| `POST` | `/_/api/admin/logout` | End the current session |
| `GET` | `/_/api/admin/session` | `{valid, admin_gui}` |
| `POST` | `/_/api/admin/session/browser-connect` | Issue a limited browser-lift session for an IAM non-admin (S3 browse only) |
| `POST` | `/_/api/admin/session/open-browser-connect` | Browser-lift session when `authentication: none` |
| `GET` | `/_/api/whoami` | `{mode, user, external_providers, version, build_time}`. `mode` is `bootstrap`, `iam`, `open`, or `deny_all` (no IAM user, no bootstrap pair and no `authentication: none`: S3 refuses every request, and only the admin password signs in). `version` and `build_time` are present for authenticated callers only (a live session, or verified IAM credentials on `POST /_/api/iam/identity`); anonymous callers get `mode` and the provider list but nothing that identifies the build |
| `GET` | `/_/api/docs` | Session-gated: every product doc plus `docs/product/manifest.json` as one JSON payload (`{manifest, docs: [{path, content}]}`). The embedded docs viewer fetches it at runtime; the markdown is not part of the public JS bundle |
| `POST` | `/_/api/admin/recover-db` | Only while the config DB is locked (no key opens it): test a candidate config DB key (body `{"config_db_key": "..."}`) against the preserved `.db.bak`. Read-only; a match answers `success: true` so that the operator can set the key and restart (public, rate-limited) |
| `PUT` | `/_/api/admin/password` | Change the bootstrap password. The config DB is not re-encrypted: its key does not depend on the password. The request checks the current password, so it shares the sign-in lockout of `POST /_/api/admin/login`: the lockout counts per address and per account (`bootstrap`). A locked-out address gets `429`, and while the `bootstrap` account is locked, every address gets `429`. A wrong current password gets `403` and writes the audit entry `change_password_failed`, which never holds a password. A successful change ends every other bootstrap session; the session that sent the request stays. `409` when `DGP_BOOTSTRAP_PASSWORD_HASH` is set |

## Configuration

A section write and a full-document apply go through the same write pipeline, so the checks and the hot-reload behaviour are the same for both.

### Runtime view

| Method | Path | Purpose |
|---|---|---|
| `GET` | `/_/api/admin/config` | Runtime config as flat JSON. `max_object_size` is the effective number of bytes, and `limits` shows the effective upload limits (`spool_budget`, `per_upload`, `total_multipart`, `max_object_size`, the delta ceilings and `reference_cache`, each as `{bytes, source, detail}` with `source` one of `auto`, `explicit` or `env`, or `invalid-auto` for a `DGP_SPOOL_MAX_BYTES` that does not parse; the `detail` of `total_multipart` also says how much of it one principal alone can hold, which is the most that one multipart object can have), the disk facts they come from (`spool_dir`, `free_bytes`, `total_bytes`, `own_spool_bytes`, `on_tmpfs`, `shares_device_with_data`, `in_kubernetes`) and the `warnings` of the derivation; `limits` is `null` until the proxy has measured the disk at start (see [Auto-sized limits](configuration.md#auto-sized-limits)). It also carries `env_overrides`, `config_file_writable` (`false` when the proxy cannot write that file, for example a read-only mount) `public_url` (`advanced.public_url`, or `null` when it is not set) and `restart_pending` (the names of the settings that only a restart applies — `listen_addr`, `tls`, `blocking_threads`, `config_sync_bucket` — and whose saved value differs from the value that the running process uses; an empty list when no restart is pending). `bucket_policies` and `GET /_/api/admin/buckets` never list a `__dgmigrate_*` name, because that route belongs to a running migrate job. The client setup of the new interface uses `public_url` as the S3 endpoint, and the page origin when it is `null` |
| `DELETE` | `/_/api/admin/config/bootstrap-credentials` | Remove the bootstrap SigV4 pair from the config: `{removed, warnings}` |

The bootstrap `access_key_id` is an identifier, not a secret, so every GET and export shows it; `secret_access_key` stays redacted. An unchanged `access_key_id` with no secret in a PUT or apply keeps the secret. A change that leaves no credential (no IAM user, no bootstrap pair, no `authentication: none`) is refused, because the proxy would then refuse every S3 request: `DELETE …/bootstrap-credentials` and the config writes answer `409`. `DELETE /users/:id` of the last IAM user answers `409` for the same reason. The DELETE also answers `409` when `DGP_ACCESS_KEY_ID` or `DGP_SECRET_ACCESS_KEY` sets the pair. When the key id is also an IAM user (the first IAM user carries the pair over as `legacy-admin`), the warnings say so: that user still signs requests until you delete or disable it.

### Section-level

| Method | Path | Body | Purpose |
|---|---|---|---|
| `GET` | `/_/api/admin/config/section/:name[?format=yaml]` | — | Section slice as JSON or YAML |
| `PUT` | `/_/api/admin/config/section/:name` | RFC 7396 JSON Merge Patch | Partial section update |
| `POST` | `/_/api/admin/config/section/:name/validate` | same as PUT | Dry-run: `{ok, warnings[], existing_warnings[], diff, requires_restart, restart_reasons[]}`. `warnings` holds only the warnings this change introduces; `existing_warnings` holds the warnings the current config already produces. `restart_reasons` has one line for each changed field that takes effect only after a restart. The section PUT response splits the warnings the same way and carries `restart_reasons` too. The validate answers `422` for a change that the apply would refuse because it leaves the proxy without authentication: it takes S3 from a credential to none. Before, the validate answered `200` and only the apply refused. |

A section PUT that applies the change in memory but cannot write the config file answers `500` with `ok: true`, `persist_error` (`<path>: <error>`) and a warning, because the change is lost at the next restart.

`:name` ∈ `admission` / `access` / `storage` / `advanced`. Unknown names → 404.

The body must be an object. Where a setting holds an object (a whole section, or a field such as `tls` or `event_delivery`), a PUT that gives an array, a string, a number or a boolean there is refused with `400`, and nothing changes. RFC 7396 would replace the value, and that would silently reset the section. `null` still removes a key. An explicit `0` for `advanced.blocking_threads`, `advanced.codec_concurrency` or `advanced.filtered_list_max_engine_pages` is refused with `400` too.

**Merge-patch semantics:** keys missing from the body are preserved; `null` deletes; objects merge recursively. This holds for the entries of a map too: a body for `storage` that leaves a bucket out of `buckets` keeps that bucket, and the answer has an empty `diff`. To remove a bucket, send `{"buckets": {"<bucket>": null}}`. A bucket key or an `alias` must be a valid bucket name (3 to 63 lowercase letters, digits, dots and hyphens); the proxy answers `400` for any other name, on every route that writes the config. Secrets round-trip (GET → edit → PUT never clears credentials).

**Optimistic concurrency.** The section GET returns the version of that section in an `ETag` header. Send it back in an `If-Match` header on the section PUT. When the section changed after you read it (another browser tab, another admin, or a GitOps apply), the PUT does not apply, and the proxy answers `409 Conflict` with `{ok: false, error: "config_conflict: …", current_version}` and the current version in `ETag`. A successful PUT returns the section's new version in `ETag`. A PUT without `If-Match` is not checked, so scripts keep working. The version of one section does not change when another section changes. In the `advanced` section, the proxy compares only the fields that the body of the PUT names, because unrelated settings share that section. So a save of `event_delivery` succeeds when another admin changed `log_level` in the meantime, and it answers `409` when another admin changed `event_delivery`. The `ETag` of such a PUT contains the new version of the fields that you wrote, and your own older version of the other fields. `GET /_/api/admin/config/export` and `GET /_/api/admin/config` return the version of the whole document (or of the one section, with `?section=`), and `POST /_/api/admin/config/apply` checks `If-Match` against the whole document in the same way. A version is a keyed hash of the running config: it changes with every change, from any source. The one exception is the bootstrap password hash: no config editor can change it, so a change through `PUT /_/api/admin/password` does not change a version, and open editors do not get a `409` after it. The hash key is derived from the config DB key (never the key itself), so a version reveals nothing about secret values, it stays the same across a restart, and instances that share the config DB key agree on it. The admin GUI sends `If-Match` on every section apply; on a `409` it keeps your edits and offers to reload the section or to review your edits against the new version.

### Document-level (GitOps)

| Method | Path | Body | Purpose |
|---|---|---|---|
| `GET` | `/_/api/admin/config/export[?section=<name>]` | — | Canonical YAML (secrets redacted) |
| `GET` | `/_/api/admin/config/declarative-iam-export` | — | Project current DB IAM into `access:` YAML fragment (for declarative GitOps seeding; see [declarative-iam.md](declarative-iam.md)) |
| `POST` | `/_/api/admin/config/declarative-iam-validate` | `{yaml: <access fragment>}` | Dry-run the declarative IAM reconcile (`diff_iam` preview, zero DB writes). The full IAM import answers also with `version`, the version of the whole IAM set |
| `POST` | `/_/api/admin/config/declarative-iam-apply` | `{yaml: <access fragment>}` | Atomic single-transaction IAM reconcile from the YAML fragment. Send the `version` of the check in `If-Match` (required: no header answers `428` `version_required`, and `If-Match: *` skips the check): when a user, group, group membership, external identity, provider or mapping rule changed after the check, the proxy changes nothing and answers `409` with `{"error": "stale_version"}` |
| `GET` | `/_/api/admin/config/defaults[?section=<name>]` | — | JSON Schema (for YAML LSP and Monaco) |
| `POST` | `/_/api/admin/config/validate` | `{yaml: <doc>}` | Dry-run full-document apply: the same checks as `/config/apply` (including the `403` for a changed `bootstrap_password_hash`, and the `422` for a change that leaves the proxy without authentication), without the If-Match check and without any state change |
| `POST` | `/_/api/admin/config/section/:name/validate` | `{<section-body>}` | Dry-run section apply; in declarative mode warns with `diff_iam` preview (see [declarative-iam.md](declarative-iam.md)) |
| `POST` | `/_/api/admin/config/apply` | `{yaml: <doc>}` | Atomic full-document apply + persist |
| `POST` | `/_/api/admin/config/setup` | `{access_key_id?, secret_access_key?, backend?, public_bucket?}` | The setup wizard's apply: sets only these answers over the running config and keeps every other setting |
| `POST` | `/_/api/admin/config/setup/validate` | same body | Dry run of `/config/setup`: the same checks, and the list of changes, with no state change |
| `POST` | `/_/api/admin/config/trace` | synthetic request body | Follow a synthetic request through the live request path of the proxy and report where it stops. See [Request trace](#request-trace) for the body, the answer and what the trace does not model |
| `GET` | `/_/api/admin/config/trace?method=&path=&query=&source_ip=&user_id=&form_key=` | — | Query-parameter variant (bookmarkable trace URLs). It takes the same fields as the `POST` body except `headers` |
| `POST` | `/_/api/admin/config/sync-now` | — | Force an immediate config-DB pull from the sync bucket. `200` = current, `409` = a newer copy was not merged (the body says why), `502` = the bucket cannot be read, `404` = no sync bucket |
| `POST` | `/_/api/admin/config/sync-floor/reset` | — | Forget the generation floor of this instance for its sync target, and delete its merge base, so that its next pull accepts the copy that the sync bucket holds. Audited as `config_sync_floor_reset`. `200` with `{dropped_floor, status}`, `404` = no sync bucket |
| `GET` | `/_/api/admin/config/sync` | — | This instance's sync state: `healthy`, `last_pull_ok_at`, `last_push_ok_at`, `pull_error`, `push_error`, `last_error_at`, `pending_upload`, `base_present`, `sync_generation`. `404` = no sync bucket |

The setup endpoints take the answers of the setup wizard, not a document. The proxy starts from the running config and sets only those answers: the admin access key and secret key, the connection of the default backend (`backend` is `{type: "filesystem", path}` or `{type: "s3", endpoint, region, force_path_style, access_key_id, secret_access_key}`), and one bucket that anyone may read (`public_bucket`). Every other section and key stays as it is, the listen address and the bootstrap password hash included. An empty answer keeps the running value. A backend of the same type keeps the fields that the wizard does not ask, except that a new S3 access key ID drops the old session token. A body with any other field answers `400`, and nothing changes. A dry run does not test the connection to the backend; the apply does, and it refuses a backend that it cannot reach. Both endpoints answer the body of the full-document apply plus two fields. `changes` lists each change as an object: `{setting: "access_key_id"}`, `{setting: "secret_access_key"}`, `{setting: "authentication"}`, `{setting: "backend", backend, fields}`, `{setting: "public_bucket", bucket}`, or `{setting: "other", path}` for any other change. `bootstrap_keys_sign` is `false` while IAM users exist, because S3 clients then sign with IAM keys and not with the bootstrap key pair.

Full-document apply returns `{applied, persisted, requires_restart, warnings, existing_warnings}`, and `persist_error` (the reason, never the path of the file on the server) when the file write failed. A section `PUT` returns `persisted` in the same way. Full-document validate returns `{ok, warnings, existing_warnings}`. When validate refuses a document, it returns `ok: false` with the reason in `error`, and it still returns the same warnings that `/config/apply` returns for that document. As on the section endpoints, `warnings` holds only the warnings the document introduces, and `existing_warnings` holds the warnings the running config already produces. A bucket policy that the YAML loader would refuse, for example `public: true` beside non-empty `public_prefixes`, makes a section PUT or an apply answer `400`, and nothing changes. A `log_level` that is not a valid log filter is refused in the same way, also when `RUST_LOG` or `DGP_LOG_LEVEL` sets the running filter, because the file would keep the bad value. When the proxy refuses the change for another reason, for example because it would leave the proxy without authentication, the request answers with the status of that refusal (usually `422`), and nothing changes. A persist failure returns HTTP 500 instead of 200 with a warning, so a GitOps pipeline cannot mistake a half-applied state for a clean success.

**Environment variables win.** A `DGP_*` environment variable overrides its field at startup and again after every apply. `GET /_/api/admin/config` lists these fields in `env_overrides` (`{env, yaml_path, secret, value, set, activated_by}`; a secret never carries its value). Some variables control a whole block: `DGP_S3_ENDPOINT` or `DGP_S3_REGION` controls the whole definition of the backend `default` in `storage.backends`, and `DGP_TLS_ENABLED=true` controls all of `advanced.tls`. A block member whose own variable is unset has `set: false`, and `activated_by` names the variable that controls the block. The config file and every export hold the value the file had, never the environment value. When an apply changes an env-controlled field, the new value is saved to the file, the environment value stays in effect, and the response carries a warning that says so. The comparison is per field, also inside a block such as the backend `default`: a field that still holds the environment value keeps the file's value, so changing one field never writes the other environment values into the file. When an edit copies a secret environment value into another field (for example, turning off encryption moves an environment-provided key to `legacy_key`), the file stores the reference `${env:NAME}` instead of the value, and the response says so. As a last check, persist and export refuse to write any value of a secret environment variable that the config file did not already hold. Full-document validate runs the same steps as apply, so its warnings match.

**`${env:NAME}` references in a request body: the frozen set.** When the proxy loads the config file at startup, it records the *frozen set*. The frozen set holds every place in the configuration whose text in the file contains a `${env:NAME}` reference, whether the reference is the whole value or only a part of it. For each place it keeps the text of the value with the references still in it, for example `https://hooks.example/${env:SLACK_PATH}`. A place is named by its path in the configuration, such as `/backends/[hetzner-fsn1]/secret_access_key`. A list item is named by its `name`, or by its position when it has none. For a credential that the proxy sends in clear to an address that other fields name, the frozen set also holds those other fields, with the values that they had at startup. These are the webhook URLs and `allow_local` next to a webhook header that contains a reference, and the `issuer_url`, `provider_type` and `extra_config` of an OIDC provider whose `client_secret` contains a reference. The S3 secret of a backend has no such fields, because SigV4 signs the request and the request never carries the secret. The frozen set is fixed for the life of the process: no request adds a place to it, takes a place from it, or changes a place in it, whatever the earlier requests were.

The reason is that an admin must not learn a secret that the operator injected through the environment, move it into another field, store it in clear in the config file, or make the proxy send it to another address. Every one of these needs a change of the place that holds the reference, or of the place where the proxy sends the credential. Because the frozen set never changes, no sequence of requests can open one of these ways, for example by first replacing the reference with a literal and then changing the address.

Every request that changes the configuration is bound by the frozen set: a full-document apply and validate, a section PUT (including its merge patch), a YAML import, the `config.yaml` of a backup restore, the backend endpoints, the creation of a bucket on a backend, the deletion of a rule, and the changes that the proxy makes in the background, such as the flip of a bucket migration. A frozen place keeps its text. A request that sends the place must send the same `${env:NAME}` text, which is the text that `GET`, the export and a section `GET` return. The proxy refuses a request that puts a literal there, another reference, or the right value in clear. The refusal is the same for a right guess and for a wrong one, so it tells the admin nothing about the secret. The proxy also refuses a request that removes the field, that changes the value in a way that the text does not show, or that removes or renames the object that holds the field (a backend, an OIDC provider, a list item). It refuses a request that changes the IAM mode from `declarative` while the secret of an IAM user or of an OIDC provider in the file comes from the environment, because the IAM database would then keep that secret with nothing that binds it to the file. The error names the place, says that the field comes from the environment and that the operator changes it in the config file and restarts the proxy, and never shows a value. A frozen field that is not a credential and that has a fixed set of values or a number, for example `iam_mode: ${env:IAM_MODE}` or `cache_size_mb: ${env:CACHE}`, is returned by `GET` as its value. A request that sends the same value is no change, and the proxy accepts it.

Every other use of an unescaped `${env:NAME}` in a request is refused, with an error that names the place and the rule and never shows a value. This covers a reference copied into another field, a reference inside a longer text, a YAML alias that copies an accepted reference, a reference in a numeric field that the file does not have, a reference in a map key, and a name that the file never used (with or without a `:-default`). The proxy reads the request as a value tree, with YAML aliases and merge keys resolved, so that every place holds its own string, and it refuses a request that holds more than one YAML document. To write the text `${env:NAME}` itself, escape the first dollar sign: `$${env:NAME}` is the literal text.

**Copies that the proxy makes itself.** Some changes make the proxy copy a field to another place: the staging route of a bucket migration copies the encryption block of the bucket, and a key rotation moves the old key into `legacy_key`. A copy keeps the `${env:NAME}` reference of the field that it copies, so the config file gets the reference at the new place and a restart reads it like any other. A reference that a rotation keeps in `legacy_key` needs its variable to be set at every start, as long as `legacy_key` stays in the file.

For `${env:NAME}` references, the proxy does not decide by the value of a secret, so a literal that you write is a literal, even when it has the same value as a secret that comes from a reference elsewhere. Two older mechanisms still compare values: the conversion for `DGP_*` variables that the paragraph "Environment variables win" describes, and the scrub that replaces a secret value in an error or warning text with its reference. It guards the copies by their place instead. A change that the proxy makes itself, for example the change of a migration job, an added backend, a rule deletion or a restore, edits a view of the configuration in which every string that comes from a reference is replaced by a random mask. After the change, each mask must stand at its own place, or at a place that has the same reference because the change declared the copy. A mask at any other place, whether it is a whole value, a part of a longer text or a map key, is a copy that nothing declared. The proxy then refuses the change before anything is live, writes an error that names the place and says that the server tried to copy a field that comes from the environment, and logs the same at the error level. This error shows a fault of the proxy, not a fault of the request.

A route that is named `__dgmigrate_` followed by a name belongs to the migration job that made it. No admin request creates, changes or removes such a route, and no export or backup holds one: `GET /_/api/admin/config/export`, the section reads and the `config.yaml` and `secrets.json` of a backup zip leave it out. When a config apply, a section write, the setup wizard or a backup restore names such a route, the proxy does not apply the value from the request. The routes of a migration that runs keep the values that the job gave them, and a route of a migration that does not run is not created. The answer then has a warning that names the route. A backup or an export that an older release took while a migration ran therefore restores and applies after the migration ends. When the job removes its route, every reference under the route ends with it, also a reference that the config file gave to the route before a restart.

Every refusal that the config file write would make is made before the change is live, for an apply and for a validate. Only a failure of the file write itself, for example a full disk, comes after the change is live; the response then names the file and says that the change is live in memory only.

Persist and export write a reference only at a place that has one and only while the value there is still what the reference expands to. They write every other string with its dollar signs escaped, and they do the same for every map key, so a restart never expands text that an admin stored. A field with a fixed set of values or a number gets its reference back in the text too. Before the proxy writes the config file, it reads the text again as a restart would read it, and it refuses to write if the text contains a reference at a place where the frozen set has none; nothing is written in that case. A config file that contains no `${env:NAME}` reference has an empty frozen set, and none of the rules above applies to it.

Names that you list in `DGP_CONFIG_ENV_ALLOWLIST` (comma-separated, and a trailing `*` matches every name with that prefix) are the operator's decision to hand a variable to admins, for example when you import an export from another instance on a new host that sets the same variables. An allowlisted name is accepted only as the whole value of a field that no read path returns in clear and that the proxy never sends in clear to an address that an admin can set. These fields are the secret of an S3 backend (`secret_access_key`) and the encryption `key` and `legacy_key`. An allowlisted name is refused in every other field: not in an access key id (the list of backends returns it), not in a webhook header value or an OIDC `client_secret` (the proxy sends them to a URL that an admin sets), not in the Slack bot token, and not inside a longer text. A place that an allowlisted name fills is not part of the frozen set, because it came from a request and not from the file. After the request, the file and the exports hold the reference, never the value. The allowlist never admits a `DGP_*` variable whose name contains `BOOTSTRAP_`, `ENCRYPTION_KEY`, `SECRET`, `DB_KEY`, `PASSWORD` or `TOKEN` (for example `DGP_CONFIG_DB_KEY` or `DGP_METRICS_BEARER_TOKEN`), because those variables hold the proxy's own secrets. A trailing `*` never matches a `DGP_*` variable, so a proxy variable must be listed by its exact name.

Error messages and warnings show `${env:NAME}` in place of a resolved value. A full-backup restore is the one other case: when this host's environment already supplies a secret that the backup's `secrets.json` holds (for example the AES key in `DGP_BACKEND_<NAME>_ENCRYPTION_KEY`), the restored file stores the reference `${env:NAME}` in place of the value, and the restore accepts exactly that reference. The backup leaves out the secret of a declarative OIDC provider or IAM user that the frozen set holds, whatever the config file says later. If you remove such a reference from the config file and restart, the new process no longer freezes that provider, so the rules above no longer protect it. The IAM database still holds the resolved secret. The proxy keeps a stored provider secret that a request does not name only while the `issuer_url`, the `provider_type` and the `extra_config` stay the same as in the database. When a request changes one of them and names no new secret, the proxy clears the stored secret, so a secret that came from the environment is never sent to a new address.

CLI wrapper:

```bash
export DGP_BOOTSTRAP_PASSWORD=...
deltaglider_proxy config apply deltaglider_proxy.yaml --server https://s3.acme.example
```

### Request trace

`POST /_/api/admin/config/trace` follows a synthetic request through the steps that a live S3 request takes, in the same order, and reports where the request stops. It reads the running configuration and changes nothing. The trace calls the same functions as the live path, so the two cannot disagree on these steps.

**Request body.** The proxy answers `400` for a field that is not in this table. This includes the removed field `authenticated`.

| Field | Type | Meaning |
|---|---|---|
| `method` | string | The HTTP method. The proxy writes it in upper case. |
| `path` | string | The request path, for example `/releases/v1.zip`. |
| `query` | string | The query string, with or without a leading `?`. |
| `headers` | object | The request headers by name. A request counts as signed when it has an `Authorization` header or a presigned query. |
| `source_ip` | string | The client address. Without it, the trace uses the address of the caller, found as for a live request. |
| `user_id` | integer | Trace the request as signed by this IAM user, with a verified signature. The answer adds the `iam` section. A `user_id` together with an `Authorization` header or a presigned query answers `400`, except for a browser form upload, which carries its signature in the form. An unknown user answers `404`. A proxy with no IAM users answers `400`. While the IAM database is not confirmed, the answer is `503`. |
| `form_key` | string | The `key` field of a browser form upload. The request line of such an upload names only the bucket. |

**Answer.**

| Field | Meaning |
|---|---|
| `resolved` | The request as the trace read it: `method`, `bucket`, `key`, `list_prefix`, `authenticated` and `source_ip`. A trace always has a client address, so `source_ip` is always present. |
| `admission` | The decision of the request rules for the request line. |
| `anonymous_grant`, `per_resource_rules`, `listing_filtered` | What an `allow-anonymous` decision grants, and whether the rules also decide for each resource or narrow a listing (see [Request rules](configuration.md#admission-chain)). |
| `iam` | Present with a `user_id`. The IAM decision: `allowed`, `stage`, `reason`, `action`, `list_scope` and the deciding `rules` with their source. |
| `outcome` | Where the request stops: `{stage, status, reason}`. |

`outcome.stage` names the step that decides the request. The steps run in this order:

| Stage | What decides there |
|---|---|
| `cors` | The CORS layer answers every `OPTIONS` request. |
| `input_limits` | A second `Authorization` header, a key that is too long, or too much query text. The status is `400`. |
| `admission` | A `deny` or `reject` rule, also for the `key` of a form upload. |
| `auth_mode` | The authentication mode refuses the request: the config DB is locked, or the IAM database is not confirmed. The status is `503`. |
| `signature` | The credential is missing, malformed, or uses SigV2. |
| `identity` | The access key has no enabled user. |
| `policy` | The IAM policy of the signer refuses the request. |
| `access` | The anonymous caller asks for an operation that it may not run: for example `HeadBucket`, `?location`, `?versions` or `?acl`. |
| `head_probe` | The `HEAD /` connection probe. |
| `router` | The router or the S3 layer refuses the shape of the request. |
| `form_upload` | The checks of the browser form upload before it reads the file: the declared length (a form with no `Content-Length` header answers `411`, and a form over the largest object plus 4 MiB is refused), the multipart boundary, the signature fields, the IAM write check and the key. Give the length of the form in `headers`, as `content-length`. |
| `operation` | No earlier step refuses the request, so the S3 operation runs. |

`outcome.status` is the HTTP status of the answer at that stage. It is `null` when the trace cannot know the answer. This is the case when the request reaches the operation, and when the request has a signature that the trace cannot verify; give a `user_id` for that case. `outcome.reason` is the S3 error code, the name of the request rule, the audit label or the name of the operation.

**Not modelled.** The trace does not check the source of a copy or the keys of a batch delete. It does not model the lockout of a client address, the rejection of a replayed request, the maintenance gate, the backend-health gate or the write gates. It does not run the operation, so it does not know the answer of the operation itself, for example `404` for a missing object. A request that the trace sends to the stage `operation` can still fail at one of these points.

The CLI command [`admission trace`](cli.md#admission-trace) sends this request. See [How to trace requests](../how-to/trace-requests.md) for examples.

## Backends

| Method | Path | Purpose |
|---|---|---|
| `GET` | `/_/api/admin/backends` | List named backends |
| `POST` | `/_/api/admin/backends` | Create; validates S3 creds upfront. The default backend changes only when the request sets `set_default: true`. The create writes the name of the current default into `default_backend`, so that the buckets without a route stay where they are |
| `DELETE` | `/_/api/admin/backends/:name` | Remove a backend. The proxy refuses to delete the default backend or a backend in use |
| `POST` | `/_/api/admin/backends/:name/probe` | Test connection: probe one backend now, update its health state, and return the result (`:name` is a named backend or `default`) |
| `POST` | `/_/api/admin/backends/:name/capability-probe` | Check again: run the atomic-writes probe of one backend now (fresh), store the verdict, and return `{backend, capability, probe_result, read_only_buckets}` (see below) |
| `GET` | `/_/api/admin/backends/:name/legacy-key-usage?limit=N&fresh=true&bucket=B` | Count the objects and delta references that still carry the backend's legacy key id, or the legacy key id of bucket `B`'s own encryption (see below) |
| `POST` | `/_/api/admin/test-s3` | Test an arbitrary S3 connection without persisting |
| `GET` / `POST` | `/_/api/admin/buckets` | List bucket origins / create a bucket on a backend |
| `GET` | `/_/api/admin/buckets/:bucket/encryption-preview?backend=B` | The encryption that a new bucket of this name would get on backend `B` (see below) |
| `POST` | `/_/api/admin/jobs` | Start a one-off job, also a migrate job that moves a bucket's data to another backend as a durable, write-gated job. See [Jobs](#jobs--one-surface-for-everything-background) |

`GET /_/api/admin/backends/:name/legacy-key-usage` answers whether the backend's decrypt-only `legacy_key` is still needed. The proxy reads the metadata of every object (one `HEAD` per object) and of every delta reference (one `HEAD` per reference, at most 8 at a time) in the buckets that route to the backend, and counts those that the legacy key encrypts (the proxy matches each object to a key by the key fingerprint that the object carries). The count is exact, not sampled. The scan stops after `limit` objects (default 10000, maximum 1000000); it then returns `complete: false`, and the counts are only a lower bound. The proxy keeps each result for 60 seconds, and requests that arrive while a scan runs wait for that same scan instead of starting another one. Send `fresh=true` to scan again, for example after a re-encrypt job finished. The response is `{backend, legacy_key_id, buckets, objects_scanned, objects_under_legacy_key, references_scanned, references_under_legacy_key, examples, errors, complete, limit, safe_to_clear, computed_at}`, where `computed_at` is the time of the scan. `safe_to_clear` is true only when the scan is complete, read every object without an error, and found no object and no delta reference under the legacy key id. `legacy_key_id` is `null` when the backend has no legacy key. `:name` is a named backend or `default` for the singleton backend; an unknown name returns `404`. The backend scan covers every bucket stored on the backend, also a bucket with its own `encryption` block, because the objects that such a bucket wrote before it got its own key carry the backend's key ids.

With `bucket=B`, the scan answers for the legacy key id of bucket `B`'s own `encryption` block instead. It still reads the objects and delta references of every bucket stored on the backend, because another bucket can hold objects under the same key (two buckets that shared a key). The response then also has `bucket`. A bucket without its own `encryption` block on backend `:name` returns `404`. An apply that removes the legacy key of a bucket or of a backend is refused unless the request confirms the key id with the header `X-DGP-Confirm-Key-Removal: <key id>` (comma-separated for several ids); `config apply --confirm-key-removal <key id>` sends it. A section write and a document apply follow the same rule. In `GET /backends`, the `encryption` object of a backend carries `legacy_key_id` while a legacy key is set, so a client can compare it with the `legacy_key_id` of a scan before it clears the key.

A config write that makes a bucket store new objects in plaintext where it encrypted them before is refused (`422`, or `400` on the migrate start) unless the request carries the header `X-DGP-Confirm-Encryption-Downgrade: <subject>` (comma-separated for several subjects). The subject is the bucket name, or `backend:<name>` for a change of a backend's own encryption. The refusal names the subjects that it needs, and its JSON body lists them in `encryption_downgrades` (`subject`, `token`, `kind`, `name`, `before`) when no other check refused the change too. See [a downgrade needs a confirmation](encryption.md#a-downgrade-needs-a-confirmation).

A config write that can change where the proxy serves the objects that a bucket already holds is refused unless the request confirms it. Such a write moves a bucket to another backend (a new or changed `backend` or `alias` route), removes, renames or relocates a backend, changes the access key ID of a backend, adds a backend whose name sorts before a backend that stays, or changes `default_backend`. The proxy finds these changes by comparing the running configuration with the new one. It does not look at the stored objects. Nothing is deleted or moved: the objects stay where they are, and the proxy does not serve them from the new place. To move the objects with the bucket, use the migrate job ([move a bucket to another backend](../how-to/move-a-bucket-between-backends.md)).

The refusal answers `422` on the config routes and `409` on the backend routes. Its JSON body lists one row per change in `storage_changes`. Each row has a `class` (`bucket`, `backend` or `default_route`), a `subject`, a `token`, the list `covers` (the configured buckets that the change covers, then a sentence for the buckets that no setting names), `before`, `after` and `confirmed`. A row of an added backend that the router asks before the kept backends also has `shadows: true`. A row also has `unreadable_key_ids` when the new config has no key for objects that were written under these key ids: the bucket or backend of the row can no longer decrypt them. It has `same_storage: true` when the objects stay at the same place and only the keys that read them change. To keep such objects readable, keep the old key as the `legacy_key` of the bucket or the backend. The body also has `storage_confirm_all`, a value of the form `all@<digest>`.

To confirm, send the request again with the header `X-DGP-Confirm-Storage-Change`. The header holds either the `token` of each row, comma-separated (for example `bucket:releases,backend:aws-dr`), or the one value `all@<digest>` from the refusal. A header that mixes the two forms is refused. The digest covers the running configuration, the new configuration and every row, so it confirms exactly the change that the refusal described. When the configuration or the request changes in between, the digest no longer matches, and the proxy refuses again with a new digest. The digest is valid only on the instance that answered, because each instance compares the change with its own running configuration. When the same change from the same configuration comes again (for example a change, its reverse, and the same change once more), the digest is the same, because it confirms the same rows. The command `config apply --confirm-storage-change <TOKEN>` sends the header from the command line.

The check has known false positives, which it refuses like a real move. These are the first setup of a fresh proxy that changes the data directory of the `default` backend, an endpoint that changes from `http` to `https`, a route to the default backend on a proxy with more than one backend, and the own encryption block of a bucket that pins the bucket to the backend that holds it now. In the last case the admin UI confirms the `bucket:<name>` row itself, and so does `POST /_/api/admin/buckets` for a bucket that has no `alias`. The check does not run when the proxy boots from its file, when a failed backup restore puts the configuration back, or when a migrate job switches its bucket. A backup restore is checked like every other write, see [Full Backup](#full-backup).

Every token in a confirmation header (`X-DGP-Confirm-Storage-Change`, `X-DGP-Confirm-Encryption-Downgrade` and `X-DGP-Confirm-Key-Removal`) is percent-encoded: each byte outside `A-Z`, `a-z`, `0-9`, `.`, `_`, `:` and `-` is written as `%XX`. The proxy splits the header at each comma first, and then it decodes each token. Send the `token` of a refusal row exactly as the proxy wrote it.

`POST /_/api/admin/backends/:name/capability-probe` runs the conditional-write probe of the backend now and stores the verdict. `capability` is `{verdict: "cas-verified", via: "probe" | "local-filesystem"}`, `{verdict: "non-cas"}` or `{verdict: "unknown", reason}`. `probe_result` says the verdict in plain words. `read_only_buckets` lists every bucket of the backend that encrypts with the proxy and is read-only after this probe (also a bucket without a policy that inherits the backend's encryption): a verdict of `cas-verified` makes them writable at once. An unknown name returns `404`. `GET /_/api/admin/backends` lists, per backend:

- `capability`: the verdict of the backend's current definition (a filesystem backend shows `cas-verified` with `via: local-filesystem` without a probe; absent: not checked yet).
- `capability_words`: the verdict in plain words, which the admin UI shows as it is.
- `conditional_complete`, `conditional_complete_words` (S3 backends): whether the probe proved that CompleteMultipartUpload enforces `If-None-Match` and `If-Match` (`true`; `false`: a condition is ignored; absent: not proven). Without the proof, a write with a condition of an object above 5 GiB is refused (a first delta baseline is stored whole; the re-encrypt job writes without the condition under its write gate, and fails the object without it).
- `proxy_unavailable`: why `aes256-gcm-proxy` is not offered on the backend, with the doc link; absent when it is offered.
- `atomic_writes_checking`: `true` while the backend holds buckets that encrypt with the proxy and has no verdict yet; absent otherwise.
- `read_only_buckets`: the buckets that are read-only because the verdict is `non-cas` (absent when empty).

While a backend of encrypted buckets has no verdict yet (boot, a config change), or its verdict is `unknown`, writes to those buckets answer `503 SlowDown`; reads are served. Admin bulk operations and a metadata backfill answer `503` in that case, and `403` for a read-only bucket; their message names the backend and the reason. See [Encryption needs atomic writes](encryption.md#encryption-needs-atomic-writes).

`POST /_/api/admin/buckets` takes `{name, backend_name, encryption?}`. A bucket that will encrypt with the proxy (its own block, or its backend's) gets a fresh atomic-writes probe of the backend first; a backend without atomic writes refuses the create with `409 {"error": "atomic_writes_required", "message": ...}`, and nothing is created. With `encryption`, the bucket gets its own encryption block in the same config write as its route and its creation: the proxy first refuses a name that already exists (`409`), and a create that fails takes the route and the block back. On a single unnamed backend, `backend_name` is `default`. A block that stores plaintext where the backend encrypts needs the downgrade confirmation header described above.

`GET /_/api/admin/buckets/:bucket/encryption-preview?backend=B` answers the `effective_encryption` (fields below) that a new bucket of this name would get on backend `B` without a block of its own: the backend's encryption, or the block of settings that the name already has. An unknown backend returns `400`.

`GET /_/api/admin/buckets` lists every bucket with the backend that holds it: `{buckets: [{name, creation_date, backend_name, backend_type, backend_endpoint, backend_region, backend_path, real_bucket, unavailable?, read_only?, effective_encryption}]}`. `read_only` is present on a bucket that encrypts with the proxy on a backend that does not support atomic writes (verdict `non-cas`): it holds the reason, and every write to the bucket is refused. `effective_encryption` is the server's answer to how the bucket's new writes are encrypted. The proxy computes it with the same resolver that the re-encrypt job, the legacy-key scan and the apply warnings use, and the admin UI shows it without a resolution of its own. It is `null` only when the bucket routes to a backend that is not defined. Its fields:

| Field | Meaning |
|---|---|
| `mode` | `none`, `aes256-gcm-proxy`, `sse-kms` or `sse-s3`. |
| `source` | `bucket` when the bucket has its own `encryption` block, `backend` when it takes the encryption of its backend. |
| `backend` | The raw backend that stores the bucket. For a bucket without a route, this is the backend that the listing found it on. |
| `has_key` | Proxy mode: a key is configured. Native modes: always `true`. |
| `key_id` | The key id that new writes carry (proxy mode). |
| `legacy_key_id` | The decrypt-only legacy key id of the bucket's block, or of the backend when `source` is `backend`. Absent when there is none. |
| `previous_locations` | The old bucket names that the bucket's block lists (proxy mode). Absent when there are none. |
| `opaque_etag` | `true` when objects in the bucket show the backend's stored ETag instead of the plaintext MD5 (proxy mode on S3). Absent when `false`. `backends[].encryption` carries the same field for a backend's own block. |
| `kms_key_id` | The KMS key of SSE-KMS (an identifier, not a secret). |
| `key_env` | The environment variable that supplies the bucket's own key (`key: ${env:NAME}`). The admin UI shows the bucket's encryption read-only then. |
| `encrypts` | New writes are stored encrypted. A proxy mode without a key is `false`: the proxy refuses those writes. |
| `conversion` | The conversion of the bucket to encryption. Absent when the bucket has no conversion marker. The fields are in the next table. |
| `reencrypt` | A re-encrypt job can change objects of this bucket: it encrypts with a proxy key, or it is plaintext and can still read an older key. |
| `pinned` | The config fixes the bucket's backend (`backend:`, or a single backend). A bucket's own block needs it, so a change that adds a block to a bucket where this is `false` also sets `backend:`. |
| `pin_confirms_itself` | Setting `backend:` on this bucket keeps it where it is: the bucket has no `alias` that the new route would make active. The admin UI then sends the `bucket:<name>` confirmation for that route itself. When this is `false`, the UI shows the storage-change row, and the user must confirm it. |
| `bucket_modes` | The modes that the bucket's own block accepts. On a backend whose atomic-writes verdict is `non-cas` or `unknown`, `aes256-gcm-proxy` is not among them. |
| `capability` | The atomic-writes verdict of the bucket's backend (absent: not checked yet). It is also given for the synthesized single backend. |
| `capability_words` | The verdict in plain words (absent: not checked yet). |
| `proxy_unavailable` | Why `aes256-gcm-proxy` is not offered: the backend has no proven atomic writes. The text has the doc link. Absent when it is offered. |
| `inherited` | `{mode, encrypts, key_id?}`: what the backend does on its own, which is what the bucket gets without its own block. |

The fields of `conversion`:

| Field | Meaning |
|---|---|
| `open` | The bucket holds a conversion marker of its own, and its deadline is ahead: clients read the plaintext history. `false` with a `run` means that the deadline passed before the job finished: the conversion stopped, and **Resume** opens it again. |
| `cutoff`, `deadline` | The times of the marker, in Unix seconds on the backend's clock. Absent without a marker. |
| `run` | The run id of the marker, in hexadecimal. Absent without a marker. |
| `adopted_after_cutoff` | The objects that the latest re-encrypt job of the bucket on this instance converted although clients could not read them. |
| `job_on_this_node` | `{id, status, percent}` of the latest re-encrypt job of the bucket on this instance, or `null`. Job ids are local to an instance. |
| `versioned` | The backend keeps old versions of the bucket's objects. The proxy reads this only for a bucket that has a conversion marker, and a failed read counts as `false`. |

The proxy reads each marker through a cache of 60 seconds, so a window that another instance closed can show as open for up to a minute. The response never carries a key. `GET /_/api/admin/backends` also lists, per backend, `bucket_encryption_modes`: the modes that a bucket's own block accepts on that backend.

A change of a bucket's encryption is a storage-section update (`PUT /_/api/admin/config/section/storage`) with a merge-patch of the bucket, for example `{"buckets": {"db-archive": {"backend": "hetzner-fsn1", "encryption": {"mode": "aes256-gcm-proxy", "key": "<64 hex>", "key_id": "db-archive-2026-10"}}}}`. When the operator confirms that new writes of a bucket that is set to encrypt become plaintext, the admin UI sends the header `X-DGP-Confirm-Encryption-Downgrade: <bucket>` (comma-separated for several buckets) on such a request and on its validate request, and on the migrate start of a bucket that moves to a plaintext backend. When the operator turns off the encryption of a backend, the token is `backend:<name>`, which covers the buckets that inherit from that backend.

### Starting a conversion

A config write that makes a bucket that holds objects start to encrypt with a proxy key starts the conversion of that bucket: the proxy opens the bucket's conversion window and queues its re-encrypt job ([How a conversion starts](encryption.md#how-a-conversion-starts)). Every config write does this: the section PUT, `POST /_/api/admin/config/apply` (and `config apply`, which sends it), the backend and bucket endpoints, and a backup restore. Each of them returns `conversions`. No confirmation is needed. A write that makes a bucket stop encrypting removes the marker of the bucket, whatever its run.

- **`409`.** The write is refused with `409` when a job other than a delete is active on such a bucket. The error names the job, for example `maintenance:12`. Wait for the job to end, or cancel it, and then send the write again. A validate request answers the same refusal.
- **The response.** The answer of the write has `conversions`, one entry per bucket: `{bucket, run, reused, job_id, versioned, purge_plaintext_versions}`. `run` is the run id of the window in hexadecimal, which is the same on every instance. `reused` is `true` when the bucket held a marker of its own already, for example from an earlier write or another instance: the write kept its run id and gave it a new cutoff and deadline. `job_id` is the re-encrypt job on this instance, which carries the run id, or `null` when the proxy could not queue it, and `warnings` then says why: start the job with `POST /_/api/admin/jobs` with the kind `reencrypt` and `"open_window": true`. `versioned` is `true` when the backend keeps old versions of the bucket. `purge_plaintext_versions` is `true` when the job deletes the noncurrent plaintext versions at its end.
- **The validate.** `POST /_/api/admin/config/section/:name/validate` returns `conversion_preview`, and `POST /_/api/admin/config/validate` returns `conversions` with the same shape: one entry per bucket that the write would convert, `{bucket, objects, more, versioned}`, and `versioning_error` when the backend did not say whether it keeps old versions (the warnings then say so too). `objects` counts the objects of the bucket up to 10,000, and `more` is `true` when the bucket holds more than that.
- **The purge header.** Send `X-DGP-Purge-Plaintext-Versions: true` with the write to make the jobs that it queues for versioned buckets delete the noncurrent plaintext versions after they converted every object. A deleted version cannot be restored. See [Old versions on a versioned backend](encryption.md#old-versions-on-a-versioned-backend).

## IAM (gated by `iam_mode`)

`POST`/`PUT`/`DELETE` return `403` with `{"error": "iam_declarative", "message": <text>}` when `access.iam_mode: declarative`. Reads stay open for diagnostics.

| Method | Path | Purpose |
|---|---|---|
| `GET` / `POST` | `/_/api/admin/users` | List / create |
| `PATCH` | `/_/api/admin/users` | Enable or disable many users at once. The body is `{"user_ids": [..], "enabled": bool}`, and the answer is `{"changed": [..]}`, the ids whose state changed. The change is one transaction with one index rebuild, and each changed user gets an `enable_user` or `disable_user` audit entry. A refusal changes no user: `400` for an empty list, `404` for an unknown id, `409` with `error: "own_identity"` when the batch disables the user you are signed in as, and `409` with `error: "last_admin"` when it disables the last enabled user who can be an admin for some request (by an own rule or a group rule whose conditions can hold; a user whose rule templates are invalid has no rules and does not count). Declarative IAM mode answers `403` |
| `PUT` / `DELETE` | `/_/api/admin/users/:id` | Update / delete (`409` for the last user when no other credential is left). An update with `"enabled": false` is judged as the batch `PATCH` judges a disable: `409` with `error: "own_identity"` or `error: "last_admin"`, and nothing changes. The update also takes `access_key_id` and `secret_access_key`: the edit then rotates the keys in the same transaction, and the answer carries the new secret once |
| `POST` | `/_/api/admin/users/:id/rotate-keys` | Rotate access keys |
| `POST` | `/_/api/admin/users/:id/clone` | Clone a user (new keys, copied permissions) |
| `GET` / `POST` | `/_/api/admin/groups` | List / create |
| `PUT` / `DELETE` | `/_/api/admin/groups/:id` | Update / delete. The update also takes `add_member_ids` and `remove_member_ids`, the users to add to the group and to remove from it. The proxy applies them in the same transaction as the rest of the edit. A request never sends the whole member list, because other writers change members too. A user in both lists is refused with `400` |
| `POST` | `/_/api/admin/groups/:id/clone` | Clone a group |
| `POST` | `/_/api/admin/groups/:id/members` | Add user to group |
| `DELETE` | `/_/api/admin/groups/:id/members/:user_id` | Remove user from group |
| `GET` | `/_/api/admin/versions` | Public. One JSON object with the monotonic counters `iam`, `ext_auth`, `parity` and `replication_event`. Each counter goes up after its state is live: an IAM-index rebuild, an external-auth rebuild, a settled parity audit, and an advance of the event-driven replication cursor. Tests and tools poll it to wait for background work without a fixed sleep. |
| `GET` | `/_/api/admin/policies` | List canned policy templates (any live session; was public before the fingerprint hardening) |

**Your own admin rights.** When you are signed in as an IAM user, the proxy refuses a change that would take away your own admin rights. It answers `409` with `error: "own_identity"` and changes nothing. The proxy judges the users and groups as the change would leave them, with the same rule that it uses for each admin request, so a direct rule, a group rule, a Deny rule, an IP condition and the group memberships all count. The rule covers the routes of users, groups, group members, group mapping rules and the mapping sync. A change made with the bootstrap password is not judged. A config apply, an IAM YAML import and a backup restore replace the IAM set as a whole, and the proxy does not judge them, so such a change can take away your own admin rights. You can always sign in again with the bootstrap password.

**Optimistic concurrency of users, groups, providers and mapping rules.** Every answer that contains one of these rows also contains its `version`. To make sure that you do not overwrite the edit of another admin, send that version back in an `If-Match` header on the `PUT` or the `DELETE` of the row, or on `rotate-keys`. Every such request must have an `If-Match` header. When the row changed after you read it, the proxy changes nothing and answers `409` with `{"error": "stale_version", "message": <text>}`. Read the row again, and then make your change on the new values. To write over any version, for example in a script that changes one switch, send `If-Match: *`. A request without `If-Match` changes nothing and answers `428` with `{"error": "version_required"}`. A header that holds no version (a version is 32 lowercase hexadecimal characters), and a body that has a `version` field, change nothing and answer `400` with `{"error": "invalid_version"}`, because the version goes in the header and the proxy does not read it from the body. The version is a keyed hash of the stored row, so it reveals nothing about a secret, and after a sync it is the same on every instance that shares the config DB key. The group memberships are not part of a version, because every sign-in through an identity provider can change them and because a request names only the members that it adds or removes. The check compares the version with the database of the instance that receives the request. When two admins change the same row on two instances before the sync, each instance accepts its write, and the [merge of the sync](../how-to/run-multiple-instances.md) decides.

## External auth (OAuth / OIDC)

| Method | Path | Purpose |
|---|---|---|
| `GET` / `POST` | `/_/api/admin/ext-auth/providers` | List / create (`422 unprocessable` when the issuer URL or `extra_config` is invalid; the message names the problem) |
| `PUT` / `DELETE` | `/_/api/admin/ext-auth/providers/:id` | Update / delete |
| `POST` | `/_/api/admin/ext-auth/providers/:id/test` | Test a saved provider: fetch its `.well-known` discovery document (not gated) |
| `POST` | `/_/api/admin/ext-auth/providers/test` | Test a provider that is not saved yet; the body is the provider form (not gated) |
| `GET` / `POST` | `/_/api/admin/ext-auth/mappings` | List / create group mapping rules |
| `PUT` / `DELETE` | `/_/api/admin/ext-auth/mappings/:id` | Update / delete |
| `POST` | `/_/api/admin/ext-auth/mappings/preview` | Preview which groups a given identity would be assigned |
| `GET` | `/_/api/admin/ext-auth/identities` | List external identities (read-only, not gated) |
| `POST` | `/_/api/admin/ext-auth/sync-memberships` | Re-evaluate mapping rules and sync group memberships |

No response carries a provider's `client_secret`: it reads `****`. An OIDC provider's `extra_config` takes only the keys of the [provider settings table](authentication.md#oidc-provider-settings-extra_config), for example `allow_local` and `ca_cert_path` for an identity provider in a private network (see [How to set up SSO](../how-to/set-up-sso.md#an-identity-provider-in-a-private-network)). A body with any other key, or with a value of the wrong type, is refused with `400` and a message that names the key.

A test connection request may carry a JSON body with the fields of the provider form (`client_id`, `client_secret`, `issuer_url`, `scopes`, `extra_config`). For a saved provider, each field in the body replaces the saved value for this test only, and the proxy saves nothing. A blank or absent `client_secret` keeps the saved secret, because the form never shows it. The answer is `200` with `{success, issuer, authorization_endpoint, error}`. A failed test, for example an unreachable issuer or a form without a client ID, has `success: false` and names the cause in `error`. An unknown provider id returns `404`.

### OAuth redirect flow (public, no session)

| Method | Path | Purpose |
|---|---|---|
| `GET` | `/_/api/admin/oauth/authorize/:provider` | Kick off OAuth (PKCE, state, nonce) |
| `GET` | `/_/api/admin/oauth/callback` | Provider callback → issue session cookie |

## Full Backup

| Method | Path | Purpose |
|---|---|---|
| `GET` | `/_/api/admin/backup` | Export zip (manifest + config + IAM + secrets) |
| `POST` | `/_/api/admin/backup[?mode=&iam=]` | Import. The import is atomic: the proxy verifies the sha256 of every part before any state change. With `access.iam_mode: declarative`, the import answers `403` (`iam_declarative`). |

`mode` selects what a zip restore applies: `full` (the default: configuration, secrets, IAM and the admin password; only a session that logged in with the bootstrap password replaces the admin password, any other admin session keeps it), `preserve-bootstrap` (the same, but the admin password of this instance stays), `config-only` (configuration and secrets; the admin password of this instance stays) or `iam-only` (IAM only). `iam` selects how the IAM rows are restored: `replace` (the default) deletes the users, groups, OIDC providers, mapping rules and external identities that the backup does not hold, in one database transaction, and `merge` adds only the rows that the instance does not have. A restore that includes the configuration (every mode except `iam-only`) must be able to save the config file, so on a read-only config file it answers `409` with `stage: "config_file_read_only"` before anything changes. See [How to back up and restore](../how-to/back-up-and-restore.md#restore-a-full-backup).

A zip restore writes `config.yaml` and `secrets.json` as one config write, and the proxy judges that write as one change: from the running configuration to the configuration with both files applied. When that change moves where stored objects are served (for example `secrets.json` gives a backend another access key ID, or `config.yaml` routes a bucket to another backend), the restore answers `422` before it changes anything. The body has the stage (`apply_config_yaml`, or `apply_secrets` when the zip holds no `config.yaml`), the rows in `storage_changes` and the value `storage_confirm_all`, in the same form as the refusal of `POST /_/api/admin/config/apply`. Send the same zip again with `X-DGP-Confirm-Storage-Change: <storage_confirm_all>` (or the token of each row) to restore it. A restore onto another instance usually has such a row, because the data directory of a filesystem backend differs. When a step after the config write fails (the admin password or `iam.json`), the proxy puts the running configuration back. It does not put it back when another config write came in between, or when the put-back would remove a key that a bucket now writes with: then the restored configuration stays live, its re-encrypt jobs are queued, and the error detail says that the configuration was not put back and names each re-encrypt job that runs.

Response on `POST` carries per-resource counters:
`{users_created, users_skipped, users_renamed, users_need_secret, users_deleted, groups_created, groups_skipped, groups_deleted, memberships_created, external_identities_created, external_identities_skipped}`. `users_deleted` and `groups_deleted` count the rows that a `replace` restore removed. `users_renamed` lists the users that the restore imported under a new name, because another user already had the name. `users_need_secret` lists the users that the restore imported as disabled, because the backup holds no usable secret access key for them: a backup holds no secret for a key that came from a `${env:…}` reference. Set a new secret for each of these users, then enable the user. When a `full` restore kept the admin password although the backup holds another one, the answer also has `bootstrap_password`, a sentence that gives the reason. When a restore that applied the configuration queued re-encrypt jobs or had configuration warnings, the answer also has `warnings`: one sentence for each re-encrypt job that runs, and then each warning.

`external_identities` are remapped through the imported user + provider ID maps. Orphaned records (user or provider didn't import) are dropped with a WARN log.

Legacy JSON-only import path is still supported for pre-v0.8.4 scripts.

## Diagnostics and usage

| Method | Path | Purpose |
|---|---|---|
| `GET` | `/_/api/admin/usage` | The usage of every bucket in one response: `{buckets: [...]}`. Each entry has the running counter of the bucket (`object_count`, `logical_bytes`, `stored_bytes`, `savings_percentage`, `last_scan_at`, `never_scanned`), the newest whole-bucket scan in `scan` (or `null`), and the active whole-bucket scan in `running` (or `null`). The proxy updates the counter on every PUT and DELETE, without a scan. When the proxy cannot read the object that a write replaces (a timeout or a `503` from the backend), it does not count that write and clears `last_scan_at`, so `never_scanned` is `true` until the next scan. While `never_scanned` is `true`, the counter holds only the writes that the proxy has seen since it started counting. Objects that were in the bucket before are missing from it, and a delete of such an object is clamped at zero, so the figures can be short or zero while the bucket holds objects. The admin UI shows such a bucket as "Not scanned" (an estimate with `≈` when the figures are above zero) and offers a scan. A bucket shows when it has a counter or a scan. The counter and the scans are per instance, so they are approximate across a fleet. Without the jobs database the answer is `{disabled: true}`. |
| `GET` | `/_/api/admin/usage/:bucket[?prefix=P]` | The usage of one bucket, or of one folder when `prefix` names it (it ends in `/`). `scan` is the newest scan of the bucket or folder: `object_count`, `logical_bytes`, `stored_bytes`, `reference_bytes`, `savings_percentage`, `estimated`, `started_at`, `scanned_at`, `age_seconds` and `job_id`. `children` holds the same figures for each folder directly below, from the same scans. `running` is the active scan of the bucket or folder, and `last_run` names its newest scan run with its status and note. Without `prefix`, the answer also has the running counter of the bucket in the fields of `GET /usage`. The request never starts a scan: a scan starts at `POST /_/api/admin/jobs` with the kind `scan` (see [Bucket scans](jobs.md#bucket-scans)). DeleteBucket removes the counter and the scans of the bucket. |
| `GET` | `/_/api/admin/diagnostics/delta-efficiency?bucket=X&min_deltas=N` | The kept compression-health report of a bucket (when it is younger than 1 hour), the active scan of the bucket, or the failure of its newest scan. The request never starts a scan: a scan starts at `POST /_/api/admin/jobs` with the kind `scan` and `"what": "delta_efficiency"` (see [Compression-health scans](jobs.md#compression-health-scans)). `min_deltas` filters the kept report, so another value needs no new scan. Needs the jobs database |
| `POST` | `/_/api/admin/diagnostics/delta-efficiency/verify` | Verify reconstructed objects against stored deltas |
| `GET` | `/_/api/admin/audit[?limit=N]` | Snapshot of the two in-memory audit rings, newest first. Each entry has a `class`. The class follows the plane and the session, never the identity or a user name. The ring of class `record` holds the events that only a verified admin can cause, or that the proxy causes itself: an admin API action made with a verified admin GUI session (a config apply, a change of users, groups or providers, a session action, job control by an admin, a password change, a backup or restore, a successful `recover-db`), a successful login that creates an admin GUI session, and system events such as `iam_reconcile_*`, `iam_sync_conflict`, mode changes and boot events. The entry of a config apply names `config file` as its target, never the path of the file on the server. The ring of class `traffic` holds every other event, because anyone who holds a signed request, a presigned form or URL, or a session of a user without admin rights can repeat it. These are all S3 events, whoever signed the request: `login_failed` (a refused credential or signature, with the reason in `target`), `replay_rejected`, `public_read` (a request that an anonymous grant admitted), `access_denied`, `s3_post` and `s3_post_denied`. They are also the admin API events without a verified admin GUI session: `login_failed` of the admin API (the `target` is `bootstrap` for a wrong password, `unknown-key:` and a short hash for an unknown access key, the access key id of a known user with a wrong secret, or the name of the sign-in provider for a failed OAuth login, `oauth_callback` when the provider is not known yet), `browser_session_connect_denied`, `open_browser_connect_denied`, `external_login_refused`, `add_member` when the login of an external user matches a group mapping rule, a login that creates a browser session without admin rights, the bulk object routes of a session that is not an admin GUI session, and the start and end entries of every delete, copy or move job, because any browser session can start one. A traffic entry keeps the real user name when the proxy knows it. Each ring holds up to `DGP_AUDIT_RING_SIZE` entries (default 500, at most 100000). The rings are separate, so traffic entries never push out a record. A flood of requests can fill the traffic ring and push out older traffic entries, so the stdout `AUDIT` lines keep the full trail. The answer merges both rings by time, newest first. `limit` defaults to 100 and goes up to the size of both rings together. An entry can carry `extra`, an object of more fields: a `public_read` entry has `matched_block` and `method`. The end entry of a one-off job (`maintenance_<kind>_completed`, `_failed` or `_cancelled`) has `processed`, `failed` and `skipped`, the counts of the job's objects. A page of a delete, copy or move job in which the user's permissions or an admission rule refused keys writes `maintenance_<kind>_refused`: `refused` is the number of refused keys, and `rules` names the admission rules with their counts, as the warning line of the log does (for example `` `no-secret`×3 ``). A key that only the user's permissions refused counts in `refused` and names no rule. The proxy cleans every field of an entry. It cuts each field at 2048 bytes, and a cut field ends with `...(+N bytes)`, where N is the number of bytes left out. The log line has the same cut. Stdout `tracing::info!` is still the long-term audit source. |
| `GET` | `/_/api/admin/logs[?level=&target=&q=&limit=N]` | Filtered backlog of the in-memory operational-log ring (INFO+ floor), newest first. The proxy filters the whole ring and then keeps the newest `limit` matches (default 200, at most 2000). The ring holds up to `DGP_LOG_RING_SIZE` lines (default 2000, at most 100000). The answer is `{entries, limit, truncated, last_seq, boot_id}`. `truncated` is `true` when more entries matched than `limit`. `last_seq` is the `seq` of the newest line of the ring. `boot_id` identifies the proxy process. The `seq` numbers start again at 1 when the process restarts, so a client that keeps lines by `seq` must drop them when `boot_id` changes. Every entry has `seq`, a number that grows by one for each captured line, whether or not a filter lets the line through. A `level` that is not `error`, `warn`, `info`, `debug` or `trace` answers `400`. The proxy cuts the message and every string field of an entry at 2048 bytes, and a cut value ends with `...(+N bytes)`. |
| `GET` | `/_/api/admin/logs/stream[?level=&target=&q=&after=SEQ]` | Live tail of operational logs via server-sent events, with the same filters as the backlog. The first event of every connection is `hello` with `{"boot_id", "last_seq"}`: the id of the proxy process and the newest `seq` that it holds. Each line is an event `log` with the entry as JSON. With `after`, the stream then sends the lines of the ring with a `seq` above `after`, at most the newest 2000 that pass the filters; pass the `last_seq` of a backlog to continue it without a gap or a duplicate. When the client reads too slowly, the stream makes up the missed lines from the ring in the same way. A replay sends at most 2000 lines. If older lines with a `seq` above `after` are not sent, because the ring already dropped them or because of this bound, the stream first sends one event `gap` with `{"from_seq", "to_seq"}`, the range of `seq` values that were not sent. A `gap` event appears only when lines are not sent. An `after` above the newest `seq` of the ring (the proxy restarted) reads as `0`. The event `lagged` no longer exists. A `level` that is not a level name answers `400`. |
| `GET` | `/_/api/admin/event-outbox[?status=failed&limit=N&offset=N&sort=occurred_at&order=desc]` | Paged durable object-event outbox rows plus status counts. Each row carries `deliveries`, its per-endpoint delivery state. Delivery is background-only; delivered rows default to 24h/10,000-row retention; see [event-outbox.md](event-outbox.md). |
| `POST` | `/_/api/admin/event-outbox/:id/requeue` | Requeue a single failed outbox row. The row gets a full set of `max_attempts` tries again |
| `POST` | `/_/api/admin/event-outbox/requeue` | Bulk-requeue failed outbox rows: `{ids}`, at most 500 |
| `POST` | `/_/api/admin/event-delivery/test` | Send one [test event](event-outbox.md#test-event) to a saved destination: `{destination: <name>}`. It also works while the destination or the delivery is off. The answer is `{ok: true}`, or `{ok: false, error}` with status `200` when the receiver did not accept the event. `404` for an unknown name |
| `POST` | `/_/api/admin/event-outbox/purge-failed` | Delete the failed outbox rows that no replication consumer still needs: `{purged}`. `409` when event-driven replication may still read a failed row |
| `GET` / `PUT` / `DELETE` | `/_/api/admin/session/s3-credentials` | Per-session S3 credential store for the browse panel |
| `GET` | `/_/api/admin/sessions` | Live sessions on this instance, redacted: `{sessions}`. The caller's own session has `current: true` |
| `DELETE` | `/_/api/admin/sessions/:id` | End one session by its short id. `400` for the caller's own session (use logout), `404` for an unknown id |
| `POST` | `/_/api/admin/sessions/revoke-user` | `{identity}` (an IAM access key id, or `provider:user_id` for an external login): end every session of that identity on this instance, and on the other instances through the config sync |

## Object operations (browse panel)

Server-side helpers behind the embedded S3 browser's bulk actions.

| Method | Path | Purpose |
|---|---|---|
| `GET` | `/_/api/admin/objects/list` | List all keys under a bucket/prefix |
| `POST` | `/_/api/admin/jobs` | Start a delete, copy or move job (the kinds `delete`, `copy` and `move`; see [Starting a job](jobs.md#starting-a-job)) |
| `GET` | `/_/api/admin/objects/jobs/:id` | One delete, copy or move job of the session's user, and its first 100 failures (`key`, `detail` = the destination of a copy or move, `error`) |
| `POST` | `/_/api/admin/objects/jobs/:id/cancel` | Stop a delete, copy or move job of the session's user after its current page |
| `GET` | `/_/api/admin/objects/zip` | Stream selected objects as a ZIP |
| `GET` | `/_/api/admin/objects/search` | Find keys under a folder whose names hold a text |

When the disk of the destination is full (see [Disk watermarks](capacity-planning.md#disk-watermarks)), the start of a copy or move job answers `503` with the fixed message "Uploads are paused because the server's disk is full. Retry later.", the field `reason: "uploads-paused"` in the JSON body, and the header `x-deltaglider-reason: uploads-paused`. When the disk is full at the start of a page of a running job, the job waits and runs that page later. When the disk becomes full during a page, each item that the proxy could not copy is a failure of the job with the same message. The message names no path.

These endpoints accept an admin GUI session and also the browser session of a user without admin rights (the session that an access-key sign-in in the file browser creates). For an admin session, the session is the authorization boundary. For a user without admin rights, the proxy checks every key against that user's own IAM permissions before it touches the key, with the same rules as the S3 API, including `aws:SourceIp` conditions. A copy needs `read` on the source key and `write` on the destination key; a move needs `delete` on the source key too; a delete job needs `delete`; a ZIP needs `read`. A key that the user may not use is not touched: a copy or move job records it as a failure with an `AccessDenied` error, a delete job leaves it in place, and the other keys are processed. A job checks its user again before each page, so a user who is disabled, or an admin who loses the admin role, stops the job. A ZIP leaves such a key out and names it in the skip report inside the archive; when no selected key may be read, the ZIP answers `403`. A folder listing (`objects/list`) returns only the keys that the user can see, like an S3 `LIST`. It reads the backend in the same way as an S3 `LIST`: the proxy reads only the prefixes that the user's policy can reach, and when it must skip hidden keys, it reads pages of 1000 keys and the whole folder listing sends at most `advanced.filtered_list_max_engine_pages` backend requests (about 50,000 keys with the default). A folder that holds more hidden keys than that limit can read makes the request fail with `400`, because a partial folder must not become the selection of a copy, move or delete; select a narrower folder instead. Because a move deletes the sources of a page of 500 items only when every copy of that page succeeded, one denied key keeps all the sources of its own page in place. The file browser stops listing the selected folders as soon as the selection passes 10,000 objects, the limit of one job. In open mode (`authentication: none`) an open browser session may use the endpoints without checks, like the S3 API in open mode.

### Delete, copy and move jobs

`POST /_/api/admin/jobs` with the kind `delete` names one bucket, the folders to delete with everything under them, and the objects to delete directly:

```json
{ "kind": "delete", "params": { "bucket": "releases", "prefixes": ["builds/v1/"], "keys": ["notes.txt"], "expected": 12346 } }
```

Each folder must end with `/`. A request may name at most 1,000 folders and 10,000 objects, and a folder may hold any number of objects. `expected` is optional: it is the number of objects that the browser counted, and the job shows it as its total until it has deleted more than that.

#### Delayed delete (Undo)

A delete job can wait before it runs, so that the user can undo it. The new file browser uses this for the delete of one object or of a selection on one folder page: it starts the job with a delay of 10 seconds and shows an Undo button for the same time.

```json
{ "kind": "delete", "params": { "bucket": "releases", "keys": ["builds/v1/app.zip"], "etags": { "builds/v1/app.zip": "\"9b2cf535f27731c974343645a3985328\"" }, "modified": { "builds/v1/app.zip": 1796119200000 }, "delay_secs": 10, "expected": 1, "request_id": "4f1c2a9be0d34e7a8c5b6d7e8f901a2b" } }
```

- `delay_secs` is the number of seconds that the job waits before it runs. It is optional and defaults to `0`, which runs the job at once. The largest value is `60`; a larger value is refused with `400`. The proxy computes the start time from its own clock, so the clock of the browser does not matter. The answer carries this time as `not_before` (unix seconds) next to `job_id` and `id`, and `GET /_/api/admin/objects/jobs/:id` shows it as `job.not_before` while the job waits.
- `etags` is optional. It gives, for some of the selected `keys`, the ETag that the browser saw when it listed the object. The proxy deletes such a key only while the stored object still has that ETag. It reads the object under the write lock of that key, so a write that lands during the delay cannot be lost. When the ETag differs, the proxy keeps the object, counts it in `objects_skipped_changed`, and lists the key among the failures of the job with an error that starts with `changed:`. An `etags` entry for a key that is not in `keys` is refused with `400`.
- `modified` is optional too. It gives, for some of the selected `keys`, the `LastModified` time that the listing showed, in unix milliseconds. An object that a client writes again with the same bytes keeps its ETag but gets a new `LastModified` time, so the proxy deletes such a key only while the stored object has both the ETag and the time that the browser saw. On a filesystem backend, the listing shows the `created_at` time of the object, and the check compares it to the millisecond. On an S3 backend, the listing shows the `LastModified` time of the stored object, which the check can read only to the second, so a rewrite with the same bytes in the same second as the listed version is not told apart. The proxy takes the type of the backend from the place where the bucket really is: the backend that the bucket is routed to, or the backend where the proxy found the bucket, not the default backend. The proxy asks where the bucket is only for a start with `modified`, because only the times depend on the backend. When it cannot tell because a backend did not answer, it refuses such a start with `503`, and nothing is deleted. In a bucket that the proxy encrypts, the listing shows the ETag and the time of the object itself, not those of the encrypted bytes, so the check works the same way there. A `modified` entry for a key that is not in `keys` is refused with `400`.
- `request_id` is optional. It is a random id that the browser makes for each press of Delete: 1 to 64 characters of `A-Z`, `a-z`, `0-9`, `-` and `_`. Another value is refused with `400`. The proxy stores it on the job. When the same browser session sends a start with the same `request_id` again, the proxy creates no second job: it answers `200` with the `job_id` and `id` of the job that the first start created, and with `"repeat": true`. A start that creates a new job answers `202` and carries no `repeat` field, so the browser counts the 10 seconds of a new job from that request and those of a repeat from the first press. The answer carries `not_before` only while that job still waits; when the job already runs or has ended, it has none, and the browser reads the job to learn what it did. The proxy answers a repeat before it checks the write gates of the bucket, so a repeat gets its job even when a gate now refuses new deletes. A repeat must name the same selection as the first start: the same `prefixes`, `keys`, `etags` and `modified`. A start that reuses a `request_id` for another selection is refused with `409`, and nothing is started. So a browser that got no answer to its start can send the start again without the risk of a second delete. The `bulk` list of `GET /_/api/admin/jobs/bucket/:bucket` gives `request_id` back for the jobs of the asking session, and a browser whose start got no answer finds its job by this id. It never matches a job by its creation time, because the clocks of the browser and the proxy can differ.
- The job waits in the jobs database of the proxy, not in the browser. Closing the browser tab does not stop it, and a restart of the proxy keeps it: the job runs once, and never before `not_before`.
- To undo the delete, send `POST /_/api/admin/objects/jobs/:id/cancel` before `not_before`. The proxy writes the cancel to disk with a full sync before it answers, so a power loss after the answer cannot bring the job back. The answer is `{"status": "cancelled"}`, and no object is deleted, so no `ObjectDeleted` event is recorded. When the job has already started, the answer is `{"status": "cancelling"}`: the job stops before its next page, and the objects of the pages that ran are deleted; read the job to see how many. When the job is no longer active, the answer is `409`. A `409` does not say why: the job may have run, or another request (another tab, or the Jobs page) may have cancelled it. After a `409`, or after a cancel that got no answer, the new file browser reads the job and reports what its status says: the delete was undone, the delete ran with the number of objects that it deleted, or the outcome is not known.
- The proxy records which browser session started the job. It stores a one-way hash of the session token, never the token itself. In the `bulk` list of `GET /_/api/admin/jobs/bucket/:bucket`, each job carries `own`, which is `true` only for the session that started it. An admin may cancel the jobs of every user, but the browser shows the notice and the Undo button only for the jobs whose `own` is `true`. The proxy compares sessions, not users, because all holders of the bootstrap password share one user, and so do all users of open access.
- The job checks its user again when it runs. A user who lost the `delete` permission during the delay deletes nothing.
- A delete frees space, so a delayed delete also runs when the disk is at the critical level.

S3 `DeleteObject` and `DeleteObjects` requests from clients do not change: they delete at once, and there is no Undo for them.

The delayed delete has these limits:

- **Downgrade.** A proxy release from before this feature ignores `etags`, `modified` and `delay_secs`. A job that waits when the proxy is replaced by such a release runs without the version check, and a client that starts a delete on such a release gets no `not_before` and no Undo.
- **Clock steps.** The proxy compares `not_before` with its own wall clock. When that clock steps forward, the job runs early, and when it steps back, the job runs late. The browser counts its Undo time from its own clock, from the moment it sent the request, so a step on the proxy can make the job run while the browser still shows Undo; the cancel then answers `cancelling` or `409`, and the browser says that Undo came too late.
- **Delta objects on S3 without listing facts.** A delta object on S3 normally has listing facts, so the listing shows its own ETag and time and the check works as for any other object. When an S3 backend has no listing facts for a delta, a LIST can show the ETag and time of the stored delta instead of the object's own values. The check then does not match, so the proxy keeps the object and reports it as changed. Nothing is deleted by mistake; the user deletes the object again after the listing is healed.

Undo works only on the proxy node that holds the job, because the jobs database is local to each node. Behind a load balancer, the cancel request must reach the same node as the start request: use sticky sessions, which the admin GUI needs anyway because its sessions live in the memory of one node (see [the trade-offs of a scaled-out proxy](../how-to/scale-out-with-the-kubernetes-operator.md#know-the-trade-offs)).

The kinds `copy` and `move` name the source bucket, the destination, and the items:

```json
{
  "kind": "move",
  "params": {
    "source_bucket": "releases",
    "dest_bucket": "downloads",
    "dest_prefix": "archive/",
    "no_overwrite": true,
    "items": [
      { "source_key": "builds/v1/app.zip", "relative": "v1/app.zip" },
      { "source_key": "builds/v1/notes.txt", "relative": "v1/notes.txt", "replace": true }
    ]
  }
}
```

A request may name at most 10,000 items. The destination key of an item is `dest_prefix` followed by `relative`. With `no_overwrite`, the job writes no destination key that already holds an object, except for an item with `replace`.

The proxy checks the request before it starts the job. The request fails with `400` when it names nothing, when a folder does not end with `/`, or when it names too many entries. A copy or move fails with `409` when two items go to one destination key, or when the destination of an item is another selected source. The request fails with `403` when a bucket is the coordination bucket or accepts only replication writes, and when the session may not list one of the folders of a delete. When the checks pass, the proxy answers `202` with the job id:

```json
{ "job_id": 42, "id": "maintenance:42" }
```

The job then runs on the proxy, as described in [Delete jobs](jobs.md#delete-jobs) and [Copy and move jobs](jobs.md#copy-and-move-jobs). Its row is `maintenance:<id>` in `GET /_/api/admin/jobs`, and the `bulk` list of `GET /_/api/admin/jobs/bucket/:bucket` shows it while it runs. `GET /_/api/admin/objects/jobs/:id` answers `{job, failures}`: the job with its counts (`objects_done`, `objects_failed`, `objects_skipped`, and for a move `objects_deleted` and `objects_in_place`) and its first 100 failures.

`POST /_/api/admin/objects/jobs/:id/cancel` stops the job after its current page. An admin session can stop any of these jobs. The session of a user without admin rights sees and stops only the jobs that the user started, and gets `404` for the others, as for a job that does not exist. The answer is `{"status": "cancelling"}`, or `{"status": "cancelled"}` for a job that had not started yet. A job that already ended gets `409`.

### `GET /_/api/admin/objects/zip`

| Parameter | Value |
|---|---|
| `bucket` | The bucket that holds every object of the archive, for example `releases`. |
| `prefix` | Optional. A folder that every key is under, for example `builds/v1/`. The proxy puts it in front of each key. The file browser sends the deepest folder that the selected keys share, so that more keys fit in one request. |
| `keys` | A JSON array of keys below `prefix`, at most 10,000, for example `["a.zip","b, final.zip"]`. A JSON array keeps a key that contains a comma intact. The request line must stay below 64 KiB. |

The older form without `bucket` is still accepted in this release: `keys` is then a JSON array, or a comma-separated list, of `bucket/key` entries. A comma-separated list cannot name a key that contains a comma, and an entry without a `/` makes the request fail with `400`.

The response is `200` with `Content-Type: application/zip` and `Content-Disposition: attachment; filename="deltaglider-<date>.zip"`. The proxy streams the archive while it reads the objects, so the response has no `Content-Length` header and no size limit. Each object is read through the same path as an S3 `GET`, so a delta-stored object is reconstructed before its bytes enter the archive. The proxy does not hold a whole object or the whole archive in memory.

The proxy takes one snapshot of its storage configuration when the download starts, and it reads every object of the archive through that snapshot. A configuration change that is applied during the download, such as a changed backend or bucket route, therefore does not reach that archive. The next download uses the new configuration.

The archive uses these format choices:

- Every entry is stored without compression (method `STORE`). Most objects that the proxy holds are already compressed, so compression would cost CPU time and save little space.
- Every entry has a data descriptor, because the proxy computes the CRC-32 of an entry while its bytes pass through.
- An entry of 4 GiB or more, an entry that starts after the first 4 GiB, and an archive with 65,535 entries or more use ZIP64 records. Tools without ZIP64 support cannot open such an archive; Info-ZIP `unzip` 6 and Python's `zipfile` read it.
- Entry names are the keys below the deepest folder that all selected keys share. When the keys come from more than one bucket, each name starts with its bucket. A name that an extractor could place outside its target folder (one that starts with `/`, holds a `\`, or starts with a drive such as `C:`) is percent-escaped: `\` becomes `%5C`, a leading `/` becomes `%2F`, the drive colon becomes `%3A`, and `%` becomes `%25`.

Before the proxy sends the response headers, it checks every key against the caller's permissions and opens the first readable object. When no selected object can be read, the request fails with an error status instead of an empty archive: `404` when every object is missing, `403` when access to any object was denied, `413` when an object is too large to read, `503` when the proxy or the backend sheds load, and `502` for other backend failures. After the headers are sent, an object that cannot be opened is left out and named in a `_deltaglider-skipped-files.txt` entry at the end of the archive. An object that fails after some of its bytes are sent, or that ends with fewer bytes than its size, stops the response before the archive's central directory. The client then sees a failed or incomplete download, and never an archive that looks complete but lacks bytes. When the client closes the connection, the proxy stops at once: it opens and reads no more objects for the archive.

When the download starts, the proxy writes a `bulk_zip` audit entry. Its target names the buckets, the number of selected keys, and the number of keys that the caller's permissions denied. The entry also records the client IP address and User-Agent, like the audit entries of a bulk copy, move, or delete.

### `GET /_/api/admin/objects/search`

The file browser uses this request for **Search Bucket…**. It finds every key under a folder, subfolders included, whose name holds a text. The scan can take many requests on a large bucket, so each request scans a bounded part of the bucket and returns a cursor for the next part.

| Parameter | Meaning |
|---|---|
| `bucket` | The bucket to search. |
| `prefix` | The folder to search, for example `releases/`. An empty value searches the whole bucket. |
| `q` | The text to find, at most 1024 bytes. An empty text is refused with `400`. |
| `cursor` | Leave it out in the first request. In each next request, send the `cursor` of the previous response unchanged. |

A key matches when the part of its name after `prefix` contains `q`, after both are converted to lower case (Unicode lower case, so `LINUX` finds `app-linux.tar`). The text is a plain substring: `*`, `?` and `/` have no special meaning. The prefix itself is not part of the match, so a search for `rel` in the folder `releases/` does not match every key of that folder.

The response is `200` with this JSON body:

```json
{
  "matches": [
    { "key": "releases/v1/app-linux.tar", "size": 1048576, "last_modified": "2026-12-01T10:00:00.000Z" }
  ],
  "scanned": 20000,
  "cursor": "dgs1.…",
  "complete": false
}
```

- `matches` holds the keys that matched in this request, in key order. A request returns at most 500 matches.
- `size` is the size that the backend stores for the object. For a delta-stored object it is the size of the delta, not the size that a download returns, because the search reads the same listing as an S3 `LIST` without a `HEAD` request per key.
- `last_modified` is the time that the listing gives for the object.
- `scanned` is the number of keys that the caller can see and that this request examined. Keys that the caller may not see are not counted.
- `complete` is `true` when the scan reached the end of the folder. While it is `false`, the search is partial: a key that is not in the results so far can still be found by the next requests.
- `cursor` is `null` when `complete` is `true`. Otherwise it is an opaque, sealed value that continues the scan where this request stopped. A cursor is valid only for the same bucket, prefix and text. A cursor that was changed, or that is sent with another bucket, prefix or text, is refused with `400`.

Each request examines at most 20,000 keys that the caller can see, and it returns at most 500 matches. Both limits count only keys that the caller can see, and a request that reaches one stops right after a key that it returns or counts, so the place where a request stops does not depend on keys that the caller may not see. Keys that the caller may not see stop a request only at the threshold of a filtered S3 `LIST`: the proxy counts the backend requests of the scan in the same way, and it allows `advanced.filtered_list_max_engine_pages` backend requests (50 by default, about 50,000 hidden keys) on top of the pages that the visible keys need. A request that spends them first returns what it found, maybe nothing, with `complete: false`, and the next request continues after the last key that the proxy read. The limits are fixed and cannot be configured.

A request also stops for time. The proxy starts no new backend page after 2 seconds, and it drops a page that is still running 1 second later; the next request reads that page again. The first page always runs, so that every request moves the cursor, but a request whose first page takes longer than 10 seconds fails with `503`, and the client can send the same cursor again. A request therefore ends within about 3 seconds after its first page, and in no case later than 10 seconds. Because a stop for time comes after a number of pages, the response time and the place of such a stop can still depend on how many keys the backend holds, as for any S3 `LIST`. The proxy stops the scan when the client closes the connection.

The search sees exactly the keys that an S3 `LIST` by the same caller sees. The proxy first makes the same decision as for a `LIST` of the folder, so a caller that may not list the folder gets `403`. Then it runs the scan of a filtered S3 `LIST`, with the same rule for each key, so a key outside the caller's prefixes, or a key that a `Deny` rule hides, never appears. The search reads only the prefixes that the caller's policy can reach, unless the policy names a prefix that the proxy refuses as a key prefix (for example one with a `..` segment); then, like a `LIST`, it reads the whole folder of the request under the same budget and filters each key. The request accepts the same sessions as the other object operations. One session runs at most two searches at the same time: a third request answers `429` with a `Retry-After` header, and the file browser waits and sends the same request again. A failure of the backend answers `500` with the error, and the client can send the same cursor again.

## Jobs — one surface for everything background

Replication rules, lifecycle rules, and one-off maintenance jobs (re-encrypt,
bucket migration, metadata backfill) share a single read+action API. Job ids are namespaced:
`replication:<rule>`, `lifecycle:<rule>`, `maintenance:<n>`. Rules stay
YAML-authoritative under `storage.replication.rules[]` / `storage.lifecycle.rules[]`;
maintenance one-offs are DB-born. See [replication.md](replication.md) and
[lifecycle.md](lifecycle.md) for rule shapes and guardrails.

| Method | Path | Purpose |
|---|---|---|
| `GET` | `/_/api/admin/jobs` | Every job as one normalized row: kind, scope, status (`idle` / `queued` / `running` / `paused` / `cancelling` / `cancelled` / `deferred` / `completed` / `failed`; `idle` means that the rule never ran), pause flag, progress, last run. |
| `GET` | `/_/api/admin/jobs/:id` | One job row with the same shape as a row of `GET /jobs`. It also answers for a one-off job that the list no longer carries. `404` for an unknown id. |
| `GET` | `/_/api/admin/jobs/runs` | Every run, newest first: the runs of replication and lifecycle rules and the one-off jobs, with filters (`status`, `kind`, `rule`, `bucket`, `noop`) and a cursor. See [Jobs](jobs.md#the-runs-list). |
| `GET` | `/_/api/admin/jobs/:id/runs?limit=N&before=R` | Recent runs, newest first. `before` and `next_before` page to older runs. A maintenance one-off synthesizes a single run, because the job is its own run. |
| `GET` | `/_/api/admin/jobs/:id/failures?limit=N&run_id=R` | Recent per-object failures, newest first. With `run_id`, only the failures of that run of a rule. |
| `POST` | `/_/api/admin/jobs/:id/pause` / `/resume` | Replication and lifecycle rules. Persists across restarts. With a coordination bucket, it reaches every instance, and it answers `503` when the bucket does not confirm the write. |
| `POST` | `/_/api/admin/jobs/:id/run-now` | Replication and lifecycle rules. Starts the run in the background and answers `202` with `status: "running"`; poll `GET /jobs/:id/runs` for the result. Lifecycle returns the `run_id` of the new run. Replication opens its run row in the background, so its response has `run_id: 0`. Replication runs a disabled or paused rule once. Both answer `409` when the subsystem is disabled globally, when the rule is already running, or when a maintenance job is active on a bucket that the rule writes to. Lifecycle also answers `409` when the rule is disabled or paused. |
| `POST` | `/_/api/admin/jobs/:id/preview` | Lifecycle only: list the candidate keys as a dry run. Read-only: no deletes, no history rows. The answer includes `next_due_at`, the time at which the first scanned object that does not match now will match. |
| `GET` | `/_/api/admin/jobs/:id/preview` | Lifecycle only: the progress of the preview walk that runs now: `{running, started_at, objects_scanned, objects_affected}`. It starts no walk. |
| `GET` | `/_/api/admin/jobs/:id/verify` | Replication only: the newest `verify` job run of the rule and the result that the proxy keeps for it: `{status, job_id, scope, phase, progress_scanned, progress_total, scanned_at, outcome, previous_outcome, error}`. A verify starts at `POST /_/api/admin/jobs` with the kind `verify` and stops with `POST /_/api/admin/jobs/maintenance:<n>/cancel` (see [Verify jobs](jobs.md#verify-jobs)). |
| `POST` | `/_/api/admin/jobs/:id/kill?run_id=R&instance=I` | Replication and lifecycle rules: stop the run `R` of the rule (`202` with `{killing, run_id}`). `400` without `run_id`; `409` when that run is not in progress. `instance` is optional: it names another instance, from `peer_runs` of the row, when a coordination bucket is set. See [Stopping a run](jobs.md#stopping-a-run). |
| `POST` | `/_/api/admin/jobs/:id/delete` | Replication and lifecycle rules: remove the rule from the config and delete its run state (`204`). `409` while the rule has a run or an audit in progress. A finished maintenance one-off: remove the job and its failures from the list (`204`); this changes no object. `409` while the job is active. |
| `POST` | `/_/api/admin/jobs/:id/cancel` | Maintenance only: cancel a queued or running one-off, also one that another user started. A migrate cancel before the flip unwinds cleanly. |
| `POST` | `/_/api/admin/jobs` | Start a one-off job: `{"kind": "...", "params": {...}}`. The kinds, their `params` and who may start them are in [Starting a job](jobs.md#starting-a-job). The next four rows describe the admin kinds. |
| | kind `reencrypt` | `params`: `{"buckets": [...], "open_window": false, "purge_plaintext_versions": false}` (max 100 buckets) → one durable re-encrypt job per bucket: `{started: [{bucket, job_id}], errors: [{bucket, error}]}`. `open_window: true` first checks that no job is active on the bucket, then opens the bucket's conversion window, or keeps the marker of the bucket that is there with its run id and its cutoff (also one whose deadline passed), so that clients read its plaintext history while the job runs. The job gets the run id of the marker: it extends the deadline at its start, and it removes the marker when it converted every object. This is **Resume**. When the request created a marker and then cannot queue the job, it removes that marker. A job without `open_window` has no run id: it never extends or removes a marker, and in a bucket that encrypts it reports every object without encryption as adopted. `purge_plaintext_versions: true` makes the job delete the noncurrent plaintext versions of a versioned bucket after it converted every object ([Old versions on a versioned backend](encryption.md#old-versions-on-a-versioned-backend)). A bucket whose job would encrypt with a proxy key gets a fresh atomic-writes probe of its backend first, before a window opens; a backend without atomic writes refuses it with an entry `{bucket, error, atomic_writes}` in `errors`. When no job starts and a bucket was refused that way, the status is `409` (same body). |
| | kind `backfill-metadata` | `params`: `{"buckets": [...], "refresh_last_modified": false}` (max 100) → one durable metadata-backfill job per bucket, with the same response as re-encrypt. `409` while a bucket holds a conversion marker. See [Jobs](jobs.md#metadata-heal). |
| | kind `migrate` | `params`: `{"bucket": "...", "target_backend": "...", "delete_source": false, "target": "empty"}` → `202 Accepted` + `{job_id, id: "maintenance:<n>", bucket, from_backend, to_backend, target}`. `target: "empty"` (default) makes the job fail when the destination bucket already holds objects; `target: "mirror"` deletes the destination objects that the source does not hold. A bucket that would encrypt with a proxy key on the target gets a fresh atomic-writes probe of the target; a target without atomic writes answers `409 {"error": "atomic_writes_required", "message", "atomic_writes"}`. A move out of a read-only bucket is allowed. |
| | kind `verify` | `params`: `{"rule": "...", "scope": "all"}` → `202 Accepted` + `{job_id, id: "maintenance:<n>"}`: the parity audit of one replication rule as a job run. `scope: "unresolved"` reads again only the objects that the last audit could not read. `409` while a run of the rule is in progress, while a verify of the rule is active, or when there is nothing to re-check. See [Verify jobs](jobs.md#verify-jobs). |
| | kind `scan` | `params`: `{"bucket": "...", "what": "totals", "prefix": "..."}` → `202 Accepted` + `{job_id, id: "maintenance:<n>"}`: a count of the objects, the original bytes and the stored bytes of the whole bucket, or of the folder that `prefix` names (it ends in `/`). With `"what": "delta_efficiency"`, the compression-health report of the bucket ([Compression-health scans](jobs.md#compression-health-scans)). While a scan of the same bucket or folder is active, the answer names that scan instead of a new one. See [Bucket scans](jobs.md#bucket-scans). |
| `GET` | `/_/api/admin/jobs/bucket/:bucket` | The bucket's active maintenance job, if any, and in `bulk` its running delete, copy and move jobs that the session may stop: status, phase and counts only, no config detail. Session-light: browser-lift sessions can read it (the busy banner in the object browser uses it). A session that may not list the bucket gets `403`. |
| `GET` | `/_/api/admin/storage/status` | Whether the disks can take uploads. Session-light, with two views. An admin session gets `state` (`checking`, `healthy`, `filling_up`, `large_paused` or `backend_paused`), `largest_file` in bytes, and by state the tightest or full `disk` (`path`, `free_bytes`, `total_bytes`) or the full `backends` (`name`, `path`, `free_bytes`) with `large_uploads_paused`, plus `measured_secs_ago` (the age of the disk reports; `null` when the figures are live). While large uploads are paused, a single PUT at or under the spool threshold still passes and a new multipart upload of any size is refused. Any other session gets only `largest_file` and `uploads_paused` (true only when the spool refuses). |
| `POST` | `/_/api/admin/storage/cleanup/uploads` | Removes the multipart uploads that no client touched for one hour (this hour does not depend on `DGP_MULTIPART_IDLE_TTL_HOURS`) and that have no part in flight, and frees their relay files. It takes no body and no list of ids. Admin GUI sessions only. Answers `{removed, freed_bytes}` and writes the audit entry `storage_remove_unfinished_uploads`. The `cleanup.unfinished_uploads` object (`count`, `bytes`) of `GET /_/api/admin/storage/status` shows what a call removes. |
| `POST` | `/_/api/admin/storage/cleanup/cache` | Removes the cached large-delta reconstructions and the reference files that no request is reading. It takes no body. Admin GUI sessions only. Answers `{removed, freed_bytes}` and writes the audit entry `storage_clear_cached_files`. `cleanup.cached_bytes` of the status shows what a call frees. |

An action outside a kind's capability matrix returns `400`, and the error names
the actions that the kind supports. An unknown action returns `404`. Lifecycle
preview is read-only on purpose; scheduler and run-now executions persist
history/failure rows in the jobs DB (`deltaglider_jobs.db`) and take a per-rule lease, so two
workers never run the same rule at the same time. With a coordination bucket,
the replication and lifecycle rule leases and the bucket lease of a
re-encrypt, migrate or backfill job are shared by every instance, and a pause
and a kill reach every instance ([Several instances](jobs.md#several-instances)).
Delete, copy and move jobs, run rows and cursors stay node-local: the config sync
does not carry the jobs DB.

**Write gate.** While a re-encrypt, migrate or metadata-backfill job is active, S3 writes to
that bucket return `503 SlowDown` (SDKs back off and retry). Reads pass
untouched. The gate starts when the proxy creates the job and ends when the job finishes.
For a migration, the gate ends at the moment the bucket flips to the new backend.

## Resource limits (env vars)

| Variable | Default | Purpose |
|---|---|---|
| `DGP_MAX_OBJECT_SIZE` | `auto` | Largest single object (and, per upload, largest multipart upload): a number of bytes, or `auto` for the lower of the per-upload limit and what one principal can hold of the total multipart limit (37.5 % of the effective spool budget with the defaults). |
| `DGP_MAX_MULTIPART_UPLOADS` | `1000` | Maximum concurrent multipart uploads across the proxy. |
| `DGP_MAX_TOTAL_MULTIPART_BYTES` | half of the effective spool budget | Global in-flight byte cap across all multipart uploads, whose parts are spool files. The cap protects against the C3 DoS pattern, in which many uploads accumulate without completing. The proxy rejects a request with `SlowDown` when the cap is exceeded. |
| `DGP_REFERENCE_CACHE_MAX_BYTES` | 16 references of the largest size, at most the delta ceiling | Spool space of the reference files that the proxy keeps across requests and restarts. `0` keeps none. |
| `DGP_MULTIPART_IDLE_TTL_HOURS` | `24` | Idle-TTL for incomplete multipart uploads. The periodic sweeper drops uploads with no UploadPart activity for this long (excluding uploads currently being completed). |
| `DGP_AUDIT_RING_SIZE` | `500` | Capacity of each of the two in-memory audit rings (`record` and `traffic`). The largest value is `100000`: a larger value reads as `100000`, and `0` reads as the default. |
| `DGP_LOG_RING_SIZE` | `2000` | In-memory operational-log ring capacity (backs the admin Logs viewer). The largest value is `100000`; a larger value reads as `100000`. |
| `DGP_LOG_RING_LEVEL` | `info` | Minimum severity captured into the operational-log ring/stream (`error`/`warn`/`info`/`debug`/`trace`). The ring sees only the events that the global log level lets through, so this floor can narrow the capture but not widen it. |
| `DGP_LOG_FORMAT` | `text` | Stdout log format: `text` (human-readable) or `json` (one JSON object per line, `jq`-greppable). Startup-only. |
| `DGP_SESSION_TTL_HOURS` | `4` | Admin session cookie lifetime. |

## Keyboard shortcuts (app-wide)

Reachable via `?` anywhere in the UI (when focus is not in an input). `⌘` is `Ctrl` on non-Apple platforms.

| Key | Scope | Action |
|---|---|---|
| `⌘,` | Global | Open Settings |
| `⌘/` | Global | Open Docs |
| `?` | Global | This shortcuts reference |
| `↑` / `↓` | Object browser | Move between objects and folders |
| `Enter` / `→` | Object browser | Open folder / inspect object |
| `←` / `Backspace` | Object browser | Go up one folder |
| `Home` / `End` | Object browser | Jump to first / last row |
| `Esc` | Object browser | Close inspector, or go up one folder |
| `⌘K` | Settings | Command palette (fuzzy nav + shell actions) |
| `⌘S` | Settings | Apply the currently-visible dirty section |
| `↑` / `↓` + `Enter`, `Esc` | Palette | Navigate / run / close |

## Operational endpoints (no admin prefix)

These endpoints need no authentication, because load-balancer probes and Prometheus use them:

| Method | Path | Purpose |
|---|---|---|
| `GET` | `/_/health` | Liveness: the process answers. No backend I/O, and no version (anti-fingerprinting) |
| `GET` | `/_/ready` | Readiness: checks the storage backends, the config DB and the jobs DB; `200 {status:"ready"}` or `503`. Point LB readiness checks here; use `/_/health` for liveness. |
| `GET` | `/_/metrics` | Prometheus text format. When `DGP_METRICS_BEARER_TOKEN` is set, it answers only to `Authorization: Bearer <token>` or to an admin session, and `401` to other requests |

With `config_sync_bucket` set, the answer also has `encryption_witness: {status}`, where `status` is `agree`, `mismatch` or `unknown`. A mismatch does not make the node not ready: the node refuses writes to those buckets only. The details are in `GET /_/api/admin/encryption-witness` (admin session): `{status, mismatches, error, previous_key_entries}`, where each mismatch names the `bucket` (`*` for the buckets of the backend with no entry of their own), the `backend`, the `local` encryption (`{mode, key_id, kcv}`), and the `reason`: `differs`, `unauthenticated` (the signature of the entry does not verify) or `rolled_back` (the entry is older than one that this instance saw, or is gone). Only `differs` has the `published` encryption and the instance that published it (`set_by`); the text of an entry that does not verify is never sent. `previous_key_entries` is the number of entries that verify only with `DGP_CONFIG_DB_KEY_PREVIOUS`. `status` can also be `unavailable` (no client for the sync bucket). `POST /_/api/admin/encryption-witness/publish` with `{"storages": ["<bucket>", "backend:<name>", "route:default"]}` publishes this instance's encryption of those storages as the shared one (after a restart rollout; `deltaglider_proxy witness publish` sends it). A plaintext encryption needs `X-DGP-Confirm-Encryption-Downgrade: <subject>`. It answers `{published: [{backend, bucket, mode, key_id}], status}`, `400` for a subject that names no storage or an unconfirmed downgrade, `409` on a single instance, and `503` when the sync bucket does not answer. Each published storage writes the audit entry `bucket_encryption_witness_publish`. The answer of the GET is `null` on a single instance ([run multiple instances](../how-to/run-multiple-instances.md#8-keep-the-encryption-of-each-bucket-the-same-on-every-instance)).

`/_/ready` usually sends no request to the storage backends. The proxy already probes every backend once per health interval (`DGP_BACKEND_HEALTH_INTERVAL_SECS`, default 30 seconds). While the latest result of each backend is younger than twice that interval, `/_/ready` answers from those results. A backend that answers is `ready`, a backend that answers only with errors is `degraded` (the node stays ready), and when every backend is `unreachable` or `auth-rejected` the node reports `503 not_ready`. Because of this, a backend that dies makes the node not ready within two health intervals (60 seconds with the default), not at the next readiness check.

The proxy probes the backend directly in three cases: when the health loop is off (`DGP_BACKEND_HEALTH_INTERVAL_SECS=0` or `DGP_BOOT_BACKEND_PROBE=off`), when the loop has not finished its first round after a start, and when a result is older than twice the interval (for example, because a probe round hangs). That direct probe is a bounded, retried `ListBuckets`, so a brief provider latency spike does not flip readiness to a paging `503`: it reports not-ready only if every attempt fails. The direct probe runs as one task of its own, to its end, however long its attempts take, and it stores its verdict. It answers every readiness check for the next 5 seconds. A readiness check that arrives while it runs waits at most 3 seconds for its verdict. When the probe is still running after that, the check answers with the last verdict if that is younger than 60 seconds, and else with `timeout`. So many load balancers that check at the same time send one request to the backend, and a slow probe is never cut short or repeated.

The longest time that a node can answer `ready` after its storage backend stops is twice the health interval, 60 seconds with the default `DGP_BACKEND_HEALTH_INTERVAL_SECS` of 30. The health loop's verdicts serve `/_/ready` while they are younger than twice the interval, and the last verdict of a direct probe serves it while a newer probe runs for at most the same 60 seconds (the rule of the default interval). A node whose backend stops is ready for up to that long, and not ready after it. Tune the direct probe with `DGP_READY_TIMEOUT_SECS` (per attempt, default 3) and `DGP_READY_RETRIES` (extra attempts, default 2). Raise the timeout for a storage provider with a long tail latency. Raise the retries to ride out short blips.

The database part of the probe takes the lock of the config DB and the lock of the jobs DB, at the same time. The IAM sync and the admin API hold the lock of the config DB. Every S3 write holds the lock of the jobs DB for a moment, because it appends an event to the outbox, and replication, lifecycle, maintenance jobs and event delivery hold it too. So the probe waits up to one second for each lock. A node whose lock is only busy stays ready. Only a lock that stays held for longer than that wait reports `config_db: "locked"` or `jobs_db: "locked"`, and `503 not_ready`. A field is `absent` when the instance has no such database open.

The probe runs all its checks at the same time, and it answers within 3 seconds at the latest: a database lock or the spool check that is not done by then counts as failed. A kubelet probe must therefore wait more than 3 seconds; the Helm chart (`probes.readiness.timeoutSeconds`) and the operator set 5. Two more conditions make the node not ready, because the S3 API cannot serve the requests of such a node. When no config DB key opens the config DB, the S3 API answers every request with `503` and the message `Config database locked`. The probe then reports `config_db: "key_mismatch"` and `503 not_ready`. The `spool` field reports whether the node can make a spool file: the proxy makes a spool directory that somebody removed again, and the field is `unusable` only when that fails. Delta uploads and large downloads need the spool, so the node is `503 not_ready` then. With a `config_sync_bucket`, two more fields report the coordination state: `coordination` (`proven`, `unproven` or `absent`) and `iam_sync` (`confirmed`, `unconfirmed`, `unconfirmed_override` or `absent`). `unproven` means that no probe proved the conditional writes of the coordination bucket yet; it is information only, and the node stays ready (delta writes answer a retryable `503`). `unconfirmed` means that no pull or upload of the IAM database ended well in this process yet. The node is `503 not_ready` for that only while it refuses IAM users: the S3 API takes its users from the IAM database and the operator did not set `DGP_IAM_SERVE_UNCONFIRMED=true`. With the override, `iam_sync` is `unconfirmed_override` and the node is ready.

A full disk does not change the probe. The node still serves reads and deletes, and an upload to a full disk answers `503 ServiceUnavailable` with a message that names the full disk. A load balancer that removed the node would drop all of those reads.

The response also carries `atomic_writes` when a backend holds buckets that encrypt with the proxy: a map from each such backend to `checking` (no verdict yet), `unverified` (the probe could not reach it), `supported` or `unsupported` (its encrypted buckets are read-only). Writes to the encrypted buckets of a `checking` or `unverified` backend answer `503 SlowDown`. This state never makes the node not ready: reads and the other buckets work, and a pending check ends on its own, so a load balancer that removed the node would only lose service.

The response also carries `backends`, a map from each backend name to its live health (`healthy`, `unreachable`, `auth-rejected` or `erroring`). The proxy keeps this map current with the periodic health probe (`DGP_BACKEND_HEALTH_INTERVAL_SECS`) and with requests that find a backend unavailable. When every backend in the map is `unreachable` or `auth-rejected`, the node reports `503 not_ready`, because it cannot serve any bucket. When only some backends are down, the node stays ready: the other backends' buckets still work, and every node sees the same outage.

Admin-session-protected (reveals per-bucket sizes; `401` without a live session, `403` for a browser-lift session):

| Method | Path | Purpose |
|---|---|---|
| `GET` | `/_/stats` | Aggregate storage stats from the O(1) per-bucket counter (no scan, no object cap). 10s cache on the all-buckets aggregate; `?bucket=NAME` reads one bucket uncached. |
