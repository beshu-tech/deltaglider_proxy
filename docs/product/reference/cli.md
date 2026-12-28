# Command-line tools

The `deltaglider_proxy` binary is both the server and its CLI. With no subcommand it starts the server; with a subcommand (or one of the run-and-exit flags below) it runs to completion and exits without starting the server.

## Flags

| Flag | Effect |
|---|---|
| `-c, --config <FILE>` | Path to the config file (global; also honored by subcommands) |
| `-l, --listen <ADDR>` | Listen address, overrides config |
| `-v, --verbose` | Verbose logging (`trace`). `RUST_LOG`, `DGP_LOG_LEVEL` and a `log_level` that the config file sets win over it |
| `--init` | Interactive configuration wizard, then exit |
| `--set-bootstrap-password` | Read a password from stdin, write its bcrypt hash, then exit |
| `--show-env` | Print all `DGP_*` environment variables in `.env` format, then exit |
| `--version` | Version plus build timestamp |

## Exit codes

All subcommands share one set of exit codes: `0` OK, `2` usage, `3` I/O error, `4` parse error, `5` HTTP error, `6` rejected by validation/server, `7` authentication failure.

## `config lint`

```text
deltaglider_proxy config lint <FILE>
```

`config lint` validates a file offline. It uses the same pipeline as the admin API's `/config/validate`: deny-unknown-fields, shorthand normalization, admission-block semantics, `Config::check` warnings (including the cross-field [config advisories](configuration.md#config-advisories): shared rate-limit bucket, stale IAM template, frozen quota, redundant public prefix). The command first expands `${env:NAME}` / `${env:NAME:-default}` references against the environment. An unset variable without a default fails the lint. YAML is the only supported format. A `.toml` input fails with the TOML-removed error (TOML support was removed in v1.4.1; convert the file with `config migrate` on v1.4.0). Warnings go to stderr and are non-fatal. A file in the removed flat shape, with fields at the root of the document, fails with exit code `4`, and the command prints the converted sectioned document on standard output. The converted document keeps every `${env:NAME}` reference, but it does not keep comments. Exit: `0` valid (with or without warnings), `3` unreadable, `4` parse error (also an unknown key, an unset `${env:NAME}` without a default, and an empty or whitespace-only file, which an apply would refuse because it resets every field), `6` validation error (including an unparseable `log_level` filter, and a lifecycle or replication rule that an apply refuses, such as two replication rules with the same name).

## `config schema`

```text
deltaglider_proxy config schema [--out <OUTPUT>]
```

Emits the JSON Schema for the canonical sectioned document, with the `admission`, `access`, `storage` and `advanced` sections at the root. This is the shape that `config export` and every admin save write. The schema comes from the schemars derives, so it follows the code automatically. Every field that is not text, such as a boolean, a number or a choice from a list, also accepts a whole `${env:NAME}` or `${env:NAME:-default}` reference, because the proxy gives the expanded value the type of the field. CI and YAML LSP autocompletion consume the schema.

## `config defaults`

```text
deltaglider_proxy config defaults [--out <OUTPUT>]
```

Emits per-field defaults and doc-comment descriptions as JSON Schema. The output is currently identical to that of `config schema`. The two commands are separate entry points, and their output may diverge in future releases.

## `config apply`

```text
deltaglider_proxy config apply <FILE> [--server <URL>] [--timeout <SECS>] [--confirm-key-removal <KEY_ID>]... [--confirm-encryption-downgrade <SUBJECT>]... [--confirm-storage-change <TOKEN>]... [--confirm-open-access <TOKEN>]
```

Sends a full YAML document to a running server with `POST /_/api/admin/config/apply`. The server validates the document, swaps the runtime config atomically, and persists it. Before the command sends the document, it expands `${env:NAME}` references against the environment of the operator. The command refuses an empty rendered body.

The command reads the password from the `DGP_BOOTSTRAP_PASSWORD` environment variable. It does not take the password as a flag, because `ps` listings show the command line. The command logs in, holds the session cookie in memory only, and discards it on exit. Defaults: `--server http://127.0.0.1:9000`, `--timeout 30`. A cleartext `http://` URL to a non-loopback host produces a warning. The command echoes the warnings of the server to stderr verbatim.

`--confirm-key-removal <KEY_ID>` (repeatable) confirms that the apply may remove that legacy (decrypt-only) key id from the `encryption` block of a bucket or of a backend. The key that a bucket or a backend writes with cannot be removed in one apply: move it to `legacy_key` first. A key counts as kept when the new block holds the same key, under any id. The server refuses such an apply without the confirmation, because objects that still carry the id would become unreadable. Run the legacy-key usage scan first ([per-bucket encryption](encryption.md#changing-a-buckets-encryption)).

`--confirm-encryption-downgrade <SUBJECT>` (repeatable) confirms that the apply may make a bucket store new objects in plaintext where it encrypted them before. The subject is a bucket name, `backend:<name>` for every bucket that inherits the encryption of that backend, or `route:default` for the buckets that the config does not name (a new `default_backend`). With `config_sync_bucket` set, a confirmed subject is also published to the encryption witness when the config does not change, which finishes a downgrade that the instances got by restart. The server refuses such an apply without the confirmation ([a downgrade needs a confirmation](encryption.md#a-downgrade-needs-a-confirmation)).

`--confirm-storage-change <TOKEN>` (repeatable) confirms a change of where the proxy serves the objects that a bucket already holds: a bucket that moves to another backend, a backend that is removed, renamed or relocated, or a new `default_backend`. The token is `bucket:<name>`, `backend:<name>` or `route:default`, as the refusal prints it, or the one value `all@<digest>` of the refusal. The server refuses such an apply without the confirmation. The apply moves no objects ([the storage-change confirmation](admin-api.md#backends)).

`--confirm-open-access <TOKEN>` confirms a change that gives S3 requests with no key more access: open access that takes effect, a new public prefix, or a change of the `allow-anonymous` request rules. The token is the one that the refusal prints. The server refuses such an apply without the confirmation ([the open-access confirmation](admin-api.md#the-open-access-confirmation)). A token that is only an access level, such as `open`, is not bound to one change. A script that always sends `--confirm-open-access open` therefore confirms every later change that gives open access, so send the flag only for the change that you reviewed.

The values of the three confirmation flags are sent as they are. The server percent-decodes each one, so a value that holds `%` must be written encoded (`%25`).

Exit: `0` applied and persisted (with a stderr note when a restart-only field changed); `5` applied in memory but not persisted (also HTTP errors and login rate-limiting); `6` server rejected the apply; `7` missing/wrong `DGP_BOOTSTRAP_PASSWORD`; `3` local I/O error.

## `witness publish`

```text
deltaglider_proxy witness publish <SUBJECT>... [--confirm-encryption-downgrade <SUBJECT>]... [--server <URL>] [--timeout <SECS>]
```

With `config_sync_bucket` set, publishes the encryption that this instance uses for the named storages as the encryption that every instance must use. Use it after a rollout that restarted the instances with a changed config (a ConfigMap, a new environment key): a restart does not publish, so the changed buckets refuse writes until you run it. A subject is a bucket name, `backend:<name>` or `route:default`. A storage that this instance stores in plaintext needs `--confirm-encryption-downgrade <SUBJECT>`. The command reads the password from `DGP_BOOTSTRAP_PASSWORD`, like `config apply`, and prints the published storages as JSON. See [run multiple instances](../how-to/run-multiple-instances.md#change-the-encryption-of-a-bucket).

Exit: `0` published; `6` refused (a subject that names no storage, an unconfirmed downgrade, or a single instance); `5` the sync bucket did not answer, or another HTTP error; `7` missing/wrong `DGP_BOOTSTRAP_PASSWORD`.

## `admission trace`

```text
deltaglider_proxy admission trace --method <M> --path <P> [--query <Q>] [--header <NAME:VALUE>]... [--source-ip <IP>] [--user-id <ID>] [--form-key <KEY>] [--server <URL>] [--timeout <SECS>]
```

Follows a synthetic request through the live request path of the running server as a dry run, with `POST /_/api/admin/config/trace`. The command prints the trace (the admission decision, the IAM decision and the `outcome`) as pretty JSON on stdout, which you can pipe to `jq`. It uses the same `DGP_BOOTSTRAP_PASSWORD` authentication, `--server`/`--timeout` defaults, and exit codes as `config apply`.

| Flag | Meaning |
|---|---|
| `--method <M>`, `--path <P>` | The method and the path of the request. |
| `--query <Q>` | The query string, with or without a leading `?`. |
| `--header <NAME:VALUE>` | A request header. Repeat the flag for more headers. The command splits the text at the first colon and writes the name in lower case. A header without a colon is an error. An `Authorization` header makes the request signed. |
| `--source-ip <IP>` | The client address. Without it, the server uses the address of this client as it sees it. |
| `--user-id <ID>` | Trace the request as signed by this IAM user. Do not combine it with an `Authorization` header or a presigned query. |
| `--form-key <KEY>` | The `key` field of a browser form upload. |

The flag `--authenticated` no longer exists. Give an `Authorization` header with `--header`, or a user with `--user-id`. See [How to trace requests](../how-to/trace-requests.md) for the answer and [Admin API](admin-api.md#request-trace) for its fields.

## `--init`

`--init` starts an interactive wizard in the style of `npm init`. The wizard prompts for the output path (default `deltaglider_proxy.yaml`), listen address, log level, backend (filesystem or S3 with endpoint/region/credentials), delta settings (`max_delta_ratio`, max object size, cache size), optional SigV4 credentials, and optional TLS. Every file that the wizard writes starts the proxy. When you enable SigV4 authentication and leave the key prompts empty, the wizard generates the key pair and prints the secret. The proxy refuses to start without credentials unless the file sets `authentication: none`. For this reason, when you decline authentication, the wizard writes `authentication: none`. Use that file for development only. The wizard prints the generated config for confirmation before it writes the file. It asks for an explicit confirmation before it overwrites an existing file. The output is always canonical sectioned YAML (a `.toml` output path is refused).

## `--set-bootstrap-password`

Reads one line from stdin, validates password quality, and writes the bcrypt hash to `.deltaglider_bootstrap_hash` in the working directory. It also prints the base64-encoded hash for `DGP_BOOTSTRAP_PASSWORD_HASH` (avoids `$` escaping in Docker/env files). The flag does not change the IAM database, because the key of the database is `DGP_CONFIG_DB_KEY` or the key file next to the database. If the database is still encrypted with the old hash (a database from a release before the config DB key), the flag first re-encrypts it with the config DB key. Exit: `0`, or `1` on empty/weak password, or when the database opens with neither the config DB key nor the current hash (the hash is then not changed).
