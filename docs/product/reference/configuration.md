# Configuration

You configure DeltaGlider Proxy with a YAML file, with environment variables (`DGP_*` prefix), or with both. Environment variables always take precedence over the file contents. The admin GUI edits the same configuration and writes it back to the file; see [Two ways to configure DeltaGlider](../explanation/two-ways-to-configure.md) for how the GUI, the file, the environment and the IAM database relate.

YAML is the only supported format. TOML support was removed in v1.4.1. A `.toml` config makes the proxy fail at startup, whether you set it with `DGP_CONFIG` or the proxy finds it on the default search path. The error is `TOML configs are no longer supported (removed in v1.4.1)`. If you still carry a TOML config, run `deltaglider_proxy config migrate` **on v1.4.0** to convert it, then point the server at the YAML file before upgrading. See [How to upgrade the proxy](../how-to/upgrade.md).

Most readers need three sections of this page: the [YAML layout](#yaml-layout), the [full example](#full-example), and the [environment variable registry](#environment-variable-registry).

## YAML layout

The canonical YAML has four optional top-level sections:

```yaml
# fragment
# deltaglider_proxy.yaml

admission:   # pre-auth request gating (deny / reject / allow-anonymous)
  blocks: [...]

access:      # SigV4 credentials + iam_mode selector
  iam_mode: gui             # gui (default) or declarative
  access_key_id: admin
  secret_access_key: changeme

storage:     # backend(s) + per-bucket overrides
  s3: https://s3.example.com
  buckets: {...}

advanced:    # process-level tunables
  listen_addr: "0.0.0.0:9000"
  cache_size_mb: 2048
  log_level: deltaglider_proxy=info
```

Every section is optional. Canonical exports (`GET /api/admin/config/export`) leave out every field that equals its default, so GitOps diffs stay small.

The sectioned document is the only shape that loads. The proxy refuses an unknown key at every level, so a typo such as `cache_size_mbb` stops the start instead of keeping the default value. Earlier releases also loaded a flat shape, with fields such as `listen_addr:` and `backend:` at the root of the document. A file in that shape no longer loads: the error names each root field and the section that it belongs in. Run `deltaglider_proxy config lint <file>` on such a file, and the command prints the converted document on standard output.

The same document is editable from the admin UI. The form shows which section owns each field, and it shows the YAML path of a field on hover. A field that an environment variable sets is read-only, and it shows a "from env" badge that names the `DGP_*` variable.

### What happens to the file when the admin UI saves

When you apply a change in the admin UI, the proxy writes the whole configuration file again. It does not edit the file in place. The proxy serializes its running configuration into the canonical form and replaces the file with the result, in one atomic rename. As a consequence, the saved file differs from a file that you wrote by hand in these ways:

- Your comments and your blank lines are not kept, because the running configuration does not hold them.
- The keys appear in the canonical order.
- A field that equals its default value is left out of the file.
- A shorthand such as `public_prefixes: [""]` can come back as `public: true`.

Some values do survive the rewrite. An encryption key that you wrote into the YAML stays in the YAML. A `${env:NAME}` reference also survives, because the proxy records each reference by its place. At load time, the proxy records the path of every value whose text holds a reference, together with that text. At save time, it writes the recorded text back at the same path. These rules follow from that mechanism:

- A reference that is the whole value, such as `secret_access_key: ${env:S3_SECRET}`, stays a reference. A secret that came from the environment does not end up in the file.
- A reference inside a longer string, such as `endpoint: "https://${env:S3_HOST}:9000"`, also stays as you wrote it.
- The proxy decides by the place, not by the value. A literal that you write in another field stays a literal, also when it has the same value as a secret that a reference provides.
- A field whose text holds a reference cannot be changed through the admin API. See [the frozen set](admin-api.md) in the admin API reference.

If you manage the file in Git, keep your commented copy in the repository and treat the file on the server as generated output. To see the layout that the proxy writes, with its secrets redacted, request `GET /api/admin/config/export`.

## Shorthands

The proxy expands these operator shorthands into their canonical forms at load time.

### Storage shorthand for a single backend

```yaml
# validate
storage:
  s3: https://s3.example.com       # expands to backend: { type: s3, endpoint: ... }
  region: eu-central-1             # optional
  access_key_id: admin             # optional
  secret_access_key: changeme      # optional
  force_path_style: true           # optional
```

or

```yaml
# validate
storage:
  filesystem: /var/lib/deltaglider
```

Only one of `backend:` / `s3:` / `filesystem:` may be set. Companion fields (`region`, `access_key_id`, etc.) apply only to `s3:`.

### Bucket `public: true`

```yaml
# validate
storage:
  buckets:
    docs-site:
      public: true           # shorthand for public_prefixes: [""]
```

The canonical exporter collapses `public_prefixes: [""]` back to `public: true` when the result is unambiguous. The GUI "Public read" toggle maps 1:1 to the YAML.

Mixing `public: true` and a non-empty `public_prefixes` is a hard error.

## Config-file search order

`Config::resolve_config_path` returns the first match from:

1. `DGP_CONFIG` env var (returned unconditionally: when it is set, the proxy uses the path even when the file does not exist yet).
2. `./deltaglider_proxy.yaml`
3. `./deltaglider_proxy.yml`
4. `./deltaglider_proxy.toml` (tripwire: startup fails)
5. `/etc/deltaglider_proxy/config.yaml`
6. `/etc/deltaglider_proxy/config.yml`
7. `/etc/deltaglider_proxy/config.toml` (tripwire: startup fails)

The `.toml` entries are tripwires, because the proxy cannot load a TOML file. When the search matches a leftover TOML config (with no YAML earlier in the order), startup stops with an actionable error. The proxy does not skip the file.

CLI flags (`--config <path>`, `--listen <addr>`) take precedence over all of the above. Env vars take precedence over the file contents.

## Server / advanced

These are the process-level settings. In sectioned YAML, they live under `advanced:`.

### `listen_addr`

HTTP listen address.

| | |
|---|---|
| **Env var** | `DGP_LISTEN_ADDR` |
| **YAML** | `advanced.listen_addr` |
| **Default** | `0.0.0.0:9000` |
| **Hot-reload** | No (restart required) |

```yaml
# validate
advanced:
  listen_addr: "0.0.0.0:8080"
```

### `public_url`

The public base URL of the proxy, as users and the identity provider reach it. When it is set, the proxy builds the OAuth callback URL as `<public_url>/_/api/admin/oauth/callback`, and it ignores the `Host`, `X-Forwarded-Host` and `X-Forwarded-Proto` headers of the request. When it is not set, the proxy builds the callback URL from the `Host` header, so a client can choose the host in that URL, and only the redirect registration at the identity provider limits it. For this reason, the proxy logs a warning at startup when an OAuth provider exists and `public_url` is not set.

The value must be an absolute `http` or `https` URL with a host, for example `https://s3.example.com`. It cannot have a query or a fragment, and it cannot contain whitespace, quotes, a backslash or a control character, because the admin UI also writes it into the client configuration files that it shows after a user gets keys. The proxy refuses to start, and a config apply fails, when the value breaks these rules.

| | |
|---|---|
| **Env var** | `DGP_PUBLIC_URL` |
| **YAML** | `advanced.public_url` |
| **Default** | not set (the callback URL follows the `Host` header) |
| **Hot-reload** | Yes (read on each OAuth request) |

```yaml
# validate
advanced:
  public_url: "https://s3.acme.example"
```

### `log_level`

Tracing filter string (`tracing-subscriber` syntax). `RUST_LOG` overrides it when set. You can change it at runtime in the admin GUI (the **Log level** card of **System → System**), which hot-reloads the filter through the apply pipeline. When `RUST_LOG` or `DGP_LOG_LEVEL` is set, that variable decides the level, so the Log level card shows its value read-only and names the variable. An apply cannot replace that level, because the environment variable wins over the file at every apply, not only at startup.

Resolution order: `RUST_LOG` > `DGP_LOG_LEVEL` > `advanced.log_level` in the file > the `--verbose` CLI flag (`deltaglider_proxy=trace,tower_http=trace`) > default. A file `log_level` equal to the default counts as not set, so `--verbose` wins over it.

| | |
|---|---|
| **Env var** | `DGP_LOG_LEVEL` |
| **YAML** | `advanced.log_level` |
| **Default** | `deltaglider_proxy=info,tower_http=info` |
| **Hot-reload** | Yes (via admin GUI or `config apply`) |

```yaml
# validate
advanced:
  log_level: deltaglider_proxy=info,tower_http=warn
```

#### Structured logs and the in-GUI log ring

Three env-only knobs control log output and the admin **System logs** viewer (see [View live logs](../how-to/view-live-logs.md)):

| Env var | Default | Effect |
|---|---|---|
| `DGP_LOG_FORMAT` | `text` | `json` emits one JSON object per stdout line, which you can filter with `jq` by client IP, bucket or action. The proxy reads it only at startup. |
| `DGP_LOG_RING_SIZE` | `2000` | Capacity of the in-memory operational-log ring behind the admin Logs viewer. The largest value is `100000`: a larger value reads as `100000`, and `0` reads as the default. |
| `DGP_LOG_RING_LEVEL` | `info` | Minimum severity captured into the ring/live-tail stream. The ring sees only the events that the global log level lets through, so this floor can narrow the capture but not widen it. |

The ring is per-instance, in memory, and bounded. It is meant for triage. Point a log shipper at the `DGP_LOG_FORMAT=json` stdout stream for retention and aggregation.

### `request_timeout_secs`

Per-request deadline (HTTP 504 when exceeded). The deadline is the total time of a request, with two exceptions that keep a large upload from failing only because it is large. First, while the proxy reads a request body above the spool threshold (`DGP_SPOOL_THRESHOLD_BYTES`), the clock waits, and the body is bound by the stall rule instead: in each window of `DGP_RESPONSE_STALL_SECS` the client must send the minimum of `DGP_RESPONSE_MAX_HOLD_SECS`, or the request ends with `400 RequestTimeout`. Second, the clock waits while the proxy encodes or decodes the object with xdelta3, and while it uploads the object to the backend, because those steps have their own stall limits. A body at or under the spool threshold keeps the total deadline.

| | |
|---|---|
| **Env var** | `DGP_STATE_LOCK_WAIT_SECS` | 60 | How long, in seconds, a starting proxy waits for another proxy process to release the lock on the state directory (the folder of `deltaglider_config.db`). One process at a time may use a state directory, because two processes corrupt the job state and the usage counters. During a rolling deploy the old process is still stopping when the new one starts, so the new process waits and logs one warning. When the wait ends and the lock is still held, the proxy exits with an error that names the directory. `0` means do not wait. A file system that cannot lock files (`ENOLCK`, `EOPNOTSUPP`) gives a warning, and the proxy starts without the lock |
| `DGP_REQUEST_TIMEOUT_SECS` |
| **Default** | `300` (5 minutes) |
| **Hot-reload** | No |

### `max_concurrent_requests`

The most S3 API requests that the proxy serves at the same time. A request that finds every slot taken waits for a free slot, and the wait counts against the request deadline (`DGP_REQUEST_TIMEOUT_SECS`). With more than one storage backend, the requests to one backend can hold at most `DGP_BACKEND_SHARE_PERCENT` of the slots (75 % by default). A request to a backend whose share is full gets `503 SlowDown` at once, so a slow backend cannot make the requests to the other backends wait.

| | |
|---|---|
| **Env var** | `DGP_MAX_CONCURRENT_REQUESTS` |
| **Default** | `1024` |
| **Hot-reload** | No |

### `max_multipart_uploads`

The cap on concurrent multipart uploads. The proxy holds the parts of each open upload itself, in relay files in `DGP_SPOOL_DIR`, until the upload completes. A CreateMultipartUpload past the cap fails with `503 SlowDown`.

| | |
|---|---|
| **Env var** | `DGP_MAX_MULTIPART_UPLOADS` |
| **Default** | `1000` |
| **Hot-reload** | No |

These env-only variables set the other multipart limits and the sweeper:

| Env var | Default | Effect |
|---|---|---|
| `DGP_MAX_TOTAL_MULTIPART_BYTES` | half of the effective spool budget (15 GiB when 60 GiB are free; see [Auto-sized limits](#auto-sized-limits)) | Cap on the spool space that the parts of all open uploads hold together. Every part is a file in `DGP_SPOOL_DIR`, so the default leaves the other half of the spool budget to the other requests. The spool reserves whole MiB for each file, so each part counts at least 1 MiB, and a part counts from its admission, before its body arrives. A part past the cap fails with `503 SlowDown`. An upload that a client abandons holds its share until the idle sweep removes it |
| `DGP_MULTIPART_PRINCIPAL_SHARE_PERCENT` | 25 | The share of one principal of the open uploads (`DGP_MAX_MULTIPART_UPLOADS`) and of the part bytes (`DGP_MAX_TOTAL_MULTIPART_BYTES`), from 1 to 100. A principal is one access key, or all anonymous requests, or all requests when authentication is off. A request that would take a principal past its share gets `503 SlowDown` when a retry can succeed (the principal holds parts in other uploads, or other principals hold the cap), and the message says that the limit is the caller's own. A request that no retry can admit, because the parts of one upload alone are more than one principal can ever hold, gets `400 EntityTooLarge` instead. Its message names this variable and `DGP_MAX_TOTAL_MULTIPART_BYTES`. A principal is admitted up to its share whenever the whole cap has room. Above its share, it is admitted only while all principals together stay within the rest of the cap, so a principal that is alone can use 75 % with the default, and every other principal can still reach its own 25 %. An upload counts for the principal that created it. The bytes of a part count for the principal whose request sends the part, which can be another principal than the creator of the upload. The limit counts what is open now, so it ends when the uploads complete, abort or expire. The largest multipart object is what one principal can reach of `DGP_MAX_TOTAL_MULTIPART_BYTES`: 75 % with the default share. `100` turns the shares off |
| `DGP_MULTIPART_IDLE_TTL_HOURS` | 24 | An open multipart upload that receives no part for this many hours is garbage-collected |
| `DGP_MULTIPART_SWEEP_INTERVAL_SECS` | 300 | How often the multipart sweeper runs, in seconds |
| `DGP_MULTIPART_SWEEP_MAX_AGE_SECS` | 3600 | Age in seconds after which the sweeper removes an open multipart upload |
| `DGP_MULTIPART_COMPLETING_TIMEOUT_SECS` | `DGP_MULTIPART_SWEEP_MAX_AGE_SECS` | Seconds after which the sweeper releases an upload that is stuck in the completing state |
| `DGP_BUCKET_USAGE_FLUSH_SECS` | 10 | How often the per-bucket usage counters are written to storage, in seconds |

### `blocking_threads`

Tokio blocking thread-pool size. It controls how many CPU-bound operations (xdelta3 subprocesses) can run at the same time.

| | |
|---|---|
| **Env var** | `DGP_BLOCKING_THREADS` |
| **YAML** | `advanced.blocking_threads` |
| **Default** | tokio default (512) |
| **Minimum** | `1`. A value of `0` stops the proxy at startup with an error. |
| **Hot-reload** | No |

### `debug_headers`

Expose debug/fingerprinting headers: `x-amz-storage-type` and `x-deltaglider-stored-size` on the response to a `GetObject` or `HeadObject` request, and `x-deltaglider-listing-facts-misses` on a LIST. A write response carries its storage facts without this setting (see [Storage facts on write responses](s3-api-compatibility.md#storage-facts-on-write-responses)). Disable in production to prevent server fingerprinting.

| | |
|---|---|
| **Env var** | `DGP_DEBUG_HEADERS` |
| **Default** | `false` |
| **Hot-reload** | No |

### `cors_permissive`

Enable permissive CORS for cross-origin admin access. Use it only in development, because it opens the door to CSRF against the session-cookie endpoints.

A browser lets a page read only the response headers that the server names in `Access-Control-Expose-Headers`. With this setting, the proxy names `*` (every header, for requests without credentials), and it also names the headers that the S3 SDK and the browser UI read: `ETag` (a multipart upload needs it for every part), `Content-Range`, `x-amz-request-id`, `x-amz-version-id`, the write-fact headers and the `x-amz-meta-dg-*` metadata headers.

| | |
|---|---|
| **Env var** | `DGP_CORS_PERMISSIVE` |
| **Default** | `false` |
| **Hot-reload** | No |

### `config`

Path to the config file.

| | |
|---|---|
| **Env var** | `DGP_CONFIG` |
| **Default** | Auto-detect (search list above) |

When `DGP_CONFIG` is set, the proxy uses that path unconditionally. When the file is missing, the proxy does not fall back to the default search list. This prevents the admin API from persisting to a CWD-relative file that the operator never asked for.

## Delta engine

### `max_delta_ratio`

Store an object as a delta only if `delta_size / original_size` is below this ratio. A lower value saves space more aggressively. A higher value keeps more files as deltas.

| | |
|---|---|
| **Env var** | `DGP_MAX_DELTA_RATIO` |
| **YAML** | `advanced.max_delta_ratio` |
| **Default** | `0.75` |
| **Hot-reload** | Yes |

### `max_object_size`

Maximum object size, as a number of bytes or the word `auto`. The proxy enforces it as the HTTP request body limit, so it caps uploads of both delta and passthrough objects. It is also the per-object ceiling for delta processing (an xdelta3 memory constraint), and it sizes the multipart upload budget. `0` rejects all uploads, and the proxy logs a warning at startup.

With `auto` (the default), the limit is the lowest of these bounds (see [Auto-sized limits](#auto-sized-limits)): the per-upload limit, what one principal can hold of the total of all open multipart uploads (the total is explicit or derived; one upload belongs to one principal, which can reach the larger of its share and the rest of the total, 75 % with the default `DGP_MULTIPART_PRINCIPAL_SHARE_PERCENT`), the spool budget itself, and, when any configured backend is an S3 backend, 5 TiB (when an S3 backend hosts a bucket that the proxy encrypts, the largest object whose encrypted form, with its header and one 16-byte tag for each 64 KiB frame, fits in 5 TiB). A `DGP_MAX_TOTAL_MULTIPART_BYTES` of `0` admits no multipart part, and it is not a bound on a single PutObject, so the proxy leaves it out. A number always wins over `auto`. The proxy derives the `auto` value when it starts and again at every config apply, so a config apply that adds or removes an S3 backend changes it. The spool budget never changes while the proxy runs; `max_object_size` follows each config apply, and an open multipart upload uses the new value from its next part.

The 5 TiB bound exists because S3 stores at most 5 TiB in one object. An S3 backend takes at most 5 GiB in one PUT request, so the proxy stores an object above 5 GiB (a client multipart object, a delta or a delta baseline from a spool file, or the encrypted copy of an object) with a backend multipart upload of parts of 64 MiB. A larger object would fill the spool and then be refused by the backend. A filesystem-only deployment has no S3 bound. An explicit number above the lowest of the per-upload limit and what one principal can hold of the multipart total gets a warning at startup, because a multipart object of that size is refused with `400 EntityTooLarge` as soon as the parts of its upload add up to that limit. When any bucket is encrypted by the proxy, the body and its ciphertext file are in the spool together while the object is stored. The `auto` value does not change for this, because it applies to every bucket and the other buckets need no room for a ciphertext. A PutObject request into the encrypted bucket that cannot fit the spool is refused with `400 EntityTooLarge` before its body is read. An explicit number above the largest body that fits the spool beside its ciphertext (a little under half of the spool budget) gets a warning. An explicit number above 5 TiB with an S3 backend gets a warning from the config check for the same reason as the 5 TiB bound.

A request over `max_object_size` is refused with HTTP 400 `EntityTooLarge`, as on AWS. A delta-eligible object that is larger than the delta ceiling (a third of the spool budget, see below) but not larger than `max_object_size` is accepted and stored whole.

| | |
|---|---|
| **Env var** | `DGP_MAX_OBJECT_SIZE` |
| **YAML** | `advanced.max_object_size` (a number of bytes, or `auto`) |
| **Admin UI** | **Change the limit** in the **Storage** card of **System → System**: **Automatic** or **Set a limit** (GiB) |
| **Default** | `auto` |
| **Hot-reload** | Yes |

### Auto-sized limits

When you set nothing, the proxy derives the limits below from the disk that holds the spool directory (`DGP_SPOOL_DIR`). The rule is the same on every start, and it has these inputs: the free space of the filesystem of the spool directory, the spool files that stay after the start-up sweep, and whether the directory shares its device with a filesystem backend or with the data directory.

| Limit | Setting | Default (`auto`) |
|---|---|---|
| Spool budget | `DGP_SPOOL_MAX_BYTES` | 50% of the free space; 25% when the spool directory is on the same device as a filesystem backend root or the data directory |
| Largest multipart object (per upload) | `DGP_SPOOL_RELAY_UPLOAD_MAX_BYTES` | half of the spool budget |
| All open multipart uploads together | `DGP_MAX_TOTAL_MULTIPART_BYTES` | half of the spool budget |
| Largest file | `max_object_size` (`DGP_MAX_OBJECT_SIZE`) | the lowest of the per-upload limit, what one principal can hold of the multipart total (75 % of it with the default share; a total of `0` admits no multipart part and is left out), the spool budget, and 5 TiB when a configured backend is S3. With the defaults this is 37.5 % of the spool budget |
| Delta ceiling (not a setting) | none | a third of the spool budget; a quarter for a proxy-encrypted bucket and for a multipart upload |
| Reference cache | `DGP_REFERENCE_CACHE_MAX_BYTES` | 16 references of the largest size, and at most the delta ceiling |
| Multipart delta size | `DGP_MPU_DELTA_RECONSTRUCT_MAX_BYTES` | a quarter of the spool budget, at most 4 GiB |

Every variable in this table accepts the word `auto`. It means the same as leaving the variable unset.

The delta ceiling is the largest object that the proxy can store as a delta. The delta encode holds files in the spool at once, each up to the size of the object (for a reference of about the same size). In a plain bucket there are three: the body, the reference and the delta output, so the ceiling is the spool budget divided by 3. In a bucket that the proxy encrypts, the upload also holds the ciphertext file, and the delta of a multipart upload also holds its relay parts beside the joined file. That is four files, so the ceiling there is the spool budget divided by 4. An object above its ceiling is stored whole, and it carries the metadata `dg-passthrough-reason: delta-unavailable`. The proxy does not lower `max_object_size` for this, and it does not refuse the upload. The boot log line and the fields `limits.delta_ceiling`, `limits.delta_ceiling_encrypted` and `limits.delta_ceiling_multipart` show the ceilings.

The reference cache is the spool space of the reference files that the proxy keeps. A delta object is stored as the difference to the reference of its folder, so every GET of a delta object needs that reference. The proxy downloads the reference once, checks its SHA-256, and keeps the file in the directory `references` inside the spool directory. Later GETs and PUTs of the folder read the local file, and they send no request for the reference to the backend. The files stay when the proxy restarts: at the next start the proxy takes them back, and it checks the SHA-256 of each file again before the first use.

The default size follows from the other limits. A reference is an object that the proxy stored, so the largest reference is the lower of `max_object_size` and the delta ceiling. The cache holds 16 references of that size, and it never takes more than the delta ceiling, which is a third of the spool budget. With `max_object_size` of 512 MiB and a spool budget of 30 GiB, the cache is 8 GiB. With `max_object_size: auto`, the cache is the delta ceiling, so it holds one reference of the largest size and many smaller ones.

What to expect from the reference cache:

- The cache is part of the spool budget, and its files are optional. When an upload or a download needs the space, the proxy removes kept references first, and a kept reference never causes a `503` for another request.
- When the kept references pass the size of the cache, the proxy removes the reference that was not used for the longest time.
- A reference that is larger than the whole cache is not kept. It stays for 60 seconds only, and the proxy logs a line that says so.
- The proxy keeps references of S3 backends only. A filesystem backend is on a local disk already, so its references stay for `range_spool_ttl_secs` only.
- The proxy does not keep the references of a bucket that can hold an object that the proxy encrypted, because the kept file is plaintext on the local disk. This covers a bucket that encrypts now, a bucket that stopped and still has its old key, and every bucket of a backend that has a key. Such a reference stays for `range_spool_ttl_secs` only.
- When the encryption settings change (a key is added or removed, on a backend or on a bucket), the proxy deletes every kept reference, also when the change happened while the proxy was stopped.
- When a reference is deleted or written again, the proxy deletes its kept file. A deleted folder leaves no reference on the local disk.
- The first GET after a reference changed, or after the file was removed, downloads the reference from the backend again.
- `DGP_REFERENCE_CACHE_MAX_BYTES=0` turns the cache off. `range_spool_ttl_secs: 0` also turns it off.
- An explicit value larger than the spool budget is cut to the spool budget.
- A value below the largest reference is allowed, and the proxy logs a warning that names both sizes.
- While the disk of the spool directory is at level high or critical (see [Disk watermarks](capacity-planning.md#disk-watermarks)), the proxy keeps no new reference. When the level rises to one of these levels, the proxy removes every cached file of the spool once, kept references included. The disk monitor sees the freed space at its next measure.
- When the proxy starts with the cache off, it deletes the kept files of an earlier run.

The rules of the spool budget:

- The proxy measures the free space once, at start, after it removed the stale files from the spool directory. The spool files of the proxy that remain count as free space, because the proxy can reuse them.
- The budget is a whole number of MiB, rounded down, and at least 1 GiB.
- `DGP_SPOOL_MAX_BYTES=40%` takes that share of the same space, with the same rounding and the same minimum.
- A number of bytes is used as given. An explicit value always wins over the derived one, for every limit in the table.
- On a tmpfs, and under Kubernetes (the variable `KUBERNETES_SERVICE_HOST` is set), the free space does not show the real limit: on a tmpfs it is memory, and an `emptyDir` `sizeLimit` is not visible in it. If you set no value there, the proxy uses the 1 GiB minimum and logs a warning. Set `DGP_SPOOL_MAX_BYTES` to the space that the directory really has. The Helm chart and the operator do this for you.
- The proxy never changes a limit while it runs. A config apply derives the other limits again from the same measure, so a changed `max_object_size`, or an added or removed S3 backend, takes effect at once; an open multipart upload uses the new `max_object_size` from its next part. The spool budget never changes while the proxy runs: only a restart changes it.
- Every start measures the disk again, so a fuller disk at a restart gives smaller limits. Reads of objects that are already stored do not depend on these limits. If a config apply puts a filesystem backend on the device of the spool directory, the budget stays, and the proxy logs a warning that the 25% share applies at the next start.
- A value of `DGP_SPOOL_MAX_BYTES` that does not parse (for example `16GB`) is not fatal. The proxy logs a warning that names the value and the accepted forms, uses `auto`, and `limits.spool_budget.source` is `invalid-auto`.

The proxy logs a warning (it never refuses to start) in these cases. Each message names the directory, the measured numbers and the setting to change.

- An explicit spool budget is above 90% of the free space, or above the free space itself when the directory shares its device with backend data.
- An explicit `DGP_SPOOL_RELAY_UPLOAD_MAX_BYTES` or `DGP_MAX_TOTAL_MULTIPART_BYTES` is above the whole spool budget. An upload of that size can never fit.
- An explicit `max_object_size` is above the lowest of the per-upload limit and what one principal can hold of the multipart total, explicit or derived. A multipart object of that size is refused with `400 EntityTooLarge` as soon as the parts of its upload add up to that limit.
- An explicit `max_object_size` is above the largest body that fits the spool beside its ciphertext file, and a bucket is encrypted by the proxy. A single PutObject of that size is refused in that bucket with `400 EntityTooLarge` before its body is read. A multipart upload of that size is refused with the same answer when it completes, because its relay parts and the encrypted copy must fit the spool together.
- `auto` has to use the 1 GiB minimum because of a tmpfs, Kubernetes, or a disk that is smaller than that.

`GET /_/api/admin/config` shows the effective values in the field `limits`: for each limit the number of bytes, its source (`auto`, `explicit` for the YAML file, or `env` for a `DGP_*` variable) and the inputs in words, then the measured disk facts and the warnings. The field is `null` until the proxy has measured the disk. The start-up log has one line with the same values, for example `spool budget 23 GiB = auto: 50% of 46 GiB free on /var/spool/dgp at boot; per-upload limit 11.5 GiB; total multipart limit 11.5 GiB; max_object_size auto = 8.6 GiB (auto: what one principal can hold of the total multipart limit); delta ceiling 7.7 GiB (5.8 GiB in a proxy-encrypted bucket or for a multipart upload); an object above its ceiling is stored whole, reason delta-unavailable; reference cache 7.7 GiB (auto). The size is 16 files of the largest reference size, at most the delta ceiling. …`. The **Space limits** card of the System page in the admin GUI shows the same values, each with its source and the way that the proxy found it. The `400 EntityTooLarge` messages that name `DGP_SPOOL_MAX_BYTES` or `DGP_SPOOL_RELAY_UPLOAD_MAX_BYTES` say whether the value was derived.

### `cache_size_mb`

In-memory reference cache size in MB. Use 1024 MB or more in production. A cache smaller than 1024 MB causes a startup warning.

| | |
|---|---|
| **Env var** | `DGP_CACHE_MB` |
| **YAML** | `advanced.cache_size_mb` |
| **Default** | `100` |
| **Hot-reload** | Yes (triggers engine rebuild; the new cache starts empty) |

### `metadata_cache_mb`

In-memory `FileMetadata` cache size in MB. Set it to `0` to disable the cache. 50 MB holds about 125K-150K entries. Entries have a 10-minute TTL.

| | |
|---|---|
| **Env var** | `DGP_METADATA_CACHE_MB` |
| **YAML** | `advanced.metadata_cache_mb` |
| **Default** | `50` |
| **Hot-reload** | Yes (triggers engine rebuild; the new cache starts empty) |

### `filtered_list_max_engine_pages`

The number of backend requests that one filtered LIST request may send. A LIST is filtered when the caller's policy cannot be narrowed to key prefixes, for example an `Allow` on the whole bucket with a `Deny` exception. The proxy then reads the requested prefix in pages of 1000 keys, whatever `max-keys` is, and skips the keys that the caller cannot see. Each page costs the requests that it sends to the backend: on an S3 backend, one LIST request, plus one more for each extra backend page or confirmation request that the page needs. On a filesystem backend, each page counts as one request. With the default, one request can skip about 50,000 hidden keys. When a request uses up this limit before it fills its page, it returns the visible entries that it found (possibly none) as a truncated page with a sealed continuation token, and the next request continues from where the scan stopped (see [ListBucket prefix scoping](iam-permissions.md#listbucket-prefix-scoping)). The page that uses up the limit can send the extra requests of that one page beyond it. A lower limit makes each request cheaper and makes a listing with large hidden folders take more pages, some of them empty. It never loses a folder, and the set of entries that a client gets does not change. The page boundaries do change, and they depend on the hidden keys. A client that sends many `start-after` values can learn where a large hidden folder, or a long run of hidden keys, lies in relation to them, and which hidden key name ends a run. A lower limit makes this possible with fewer hidden keys, because the folder or the run needs to be only longer than the limit.

The same limit applies to the folder listing of the file browser (`GET /_/api/admin/objects/list`) for a user without admin rights. There, the limit is for the whole folder and not for one page, and a folder that the limit cannot read to its end makes the request fail with `400`.

| | |
|---|---|
| **Env var** | `DGP_FILTERED_LIST_MAX_ENGINE_PAGES` |
| **YAML** | `advanced.filtered_list_max_engine_pages` |
| **Default** | `50` |
| **Minimum** | `1`. A value of `0` stops the proxy at startup with an error. |
| **Hot-reload** | Yes |

### `codec_concurrency`

Maximum concurrent xdelta3 subprocesses. Auto-detected as `num_cpus * 4` (min 16).

| | |
|---|---|
| **Env var** | `DGP_CODEC_CONCURRENCY` |
| **YAML** | `advanced.codec_concurrency` |
| **Default** | `num_cpus * 4` (min 16) |
| **Minimum** | `1`. A value of `0` stops the proxy at startup with an error. |
| **Hot-reload** | Yes (triggers engine rebuild) |

### `range_spool_ttl_secs`

The number of seconds that a verified reconstruction of a large delta object stays in the spool for more range reads of the same object. A range GET of a delta object that is larger than `DGP_SPOOL_THRESHOLD_BYTES` reconstructs the whole object into a spool file and checks its SHA-256 before it sends the range. The proxy keeps that file for this long, so the other range reads of the object (a parallel downloader sends many) read the same file instead of reconstructing the object again. A range read that arrives while the reconstruction runs waits for it. A full GET of such an object reads the same cached file, so concurrent downloads of one object reconstruct it once. The proxy keeps the reference of the deltaspace in the same way: a delta read writes the reference into a spool file and checks it against the SHA-256 that the delta names, and the other delta reads of that deltaspace, small and large, decode against this file instead of downloading the reference again or writing it to disk again. A large upload that is stored as a delta uses the same file: it checks the reference before it encodes against it, so two large uploads into one folder download the reference once. An upload whose reference does not match its SHA-256 fails with `500 InternalError`, as a read of a delta of that reference does. A large upload that creates the reference of its folder keeps its own body as that file, so the next large upload or delta read of the folder downloads nothing. The file counts against `DGP_SPOOL_MAX_BYTES`, and the proxy deletes cached files first when another request needs spool space that is not free. At most 16 files (reconstructions and references together) are cached. A reference of an S3 backend in a bucket that cannot hold an object that the proxy encrypted does not use this TTL: it goes to the [reference cache](#auto-sized-limits) (`DGP_REFERENCE_CACHE_MAX_BYTES`), which keeps it with no time limit and across restarts, and it does not count toward the 16 files. `0` turns this cache and the reference cache off. Then every large delta read and every large delta upload downloads its own copy of the reference, and every small delta read writes the reference to a new spool file.

| | |
|---|---|
| **Env var** | `DGP_RANGE_SPOOL_TTL_SECS` |
| **YAML** | `advanced.range_spool_ttl_secs` |
| **Default** | `60` |
| **Hot-reload** | Yes (triggers engine rebuild) |

### `codec_timeout_secs`

Maximum time for an xdelta3 subprocess. The proxy kills a hung process after this time.

| | |
|---|---|
| **Env var** | `DGP_CODEC_TIMEOUT_SECS` |
| **Default** | `60` |
| **Hot-reload** | No |

## Storage backend

### Filesystem backend

Local filesystem. A backend entry in `storage.backends` with `type: filesystem` uses it. The `storage.filesystem` shorthand and the `DGP_DATA_DIR` variable set the backend named `default` to a filesystem backend.

The data directory and its bucket directories must be on ONE filesystem. At start the proxy probes only the root of the data directory to find out whether the filesystem ignores letter case, and it applies that result to every bucket directory below it. A bucket directory that is a mount point of another filesystem, with another letter case mode, gets the wrong rule.

#### `data_dir`

| | |
|---|---|
| **Env var** | `DGP_DATA_DIR` |
| **YAML (shorthand)** | `storage.filesystem: <path>` |
| **YAML (canonical)** | `storage.backends[].path` |
| **Default** | `./data` |
| **Hot-reload** | Yes (triggers engine rebuild) |

```yaml
# fragment
# Shorthand
storage:
  filesystem: /var/lib/deltaglider

# Canonical (equivalent)
storage:
  backends:
    - name: default
      type: filesystem
      path: /var/lib/deltaglider
```

The shorthand is a short way to write one backend that is named `default`. You cannot write the shorthand and `storage.backends` in the same file.

The proxy rejects a path that contains `..` components at load time.

#### The data directory marker

The proxy serves a data directory only when the directory holds an empty file named `.dg-root`. The file shows that the directory is the data directory, and not the empty folder that stays where a volume is not mounted. When the file is not there, a request that finds a bucket or an object missing gets `503 ServiceUnavailable` and not `404`, and the backend shows as unreachable in `/_/ready`. A missing object on a volume that is not mounted thus never looks like a deleted object.

At start, at each config apply, and when you add a backend, the proxy checks the directory with these rules. **Test connection** only reads the directory and never writes the file.

- When the directory holds the `.dg-root` file, the proxy serves it.
- When this proxy process served the directory before and the file is gone, the proxy refuses it. It does not write the file again, and it does not create the directory again.
- When the directory does not exist, the proxy creates it and writes the file. It does this only the first time that it sees the path after a start. When the directory disappears later, the proxy does not create it again, and the backend answers `503` until the directory is back.
- When the directory holds files or folders but no `.dg-root` file, the proxy writes the file. This is a data directory from an earlier release.
- When the directory is empty and is a mount point (it is on another disk than its parent directory), the proxy writes the file. This is a new volume.
- When the directory is empty and is on the same disk as its parent directory, the proxy refuses it. Such a directory is either new, or it is the folder of a volume that is not mounted, and the proxy cannot tell which. The backend answers `503`, and the log has one error line that names the file to create.

A refused backend answers `503` to every request, also to a CreateBucket of a new bucket name that no backend holds, because a volume that is not mounted can hold a bucket of that name. The backend serves as soon as the directory holds the `.dg-root` file. The first request that finds the file runs the start-up checks of the directory (extended attributes and letter case), so no restart and no config apply is needed. A volume that this proxy served before brings its own file when you mount it. In a new empty directory or a new empty volume, create the file. When every backend is refused or unreachable at start, the proxy does not start under the default `DGP_BOOT_BACKEND_PROBE=enforce`: it exits with code 1, and the log line names the file to create. With `DGP_BOOT_BACKEND_PROBE=warn`, it starts, and every request answers `503`.

To use a new empty directory on the same disk as its parent, create the file before you start the proxy, for example with `touch /var/lib/deltaglider/.dg-root`. When the log line names a directory where a volume belongs, mount the volume and do not create the file. Do not delete the file from a data directory that is in use.

In Docker, a new volume needs no change. With the default data directory `./data` (`/data/data` in the container), the directory does not exist at the first start, so the proxy creates it on the volume and writes the file. When the data directory is itself the mount point of a volume, the empty volume is a mount point, so the proxy adopts it. When the volume disappears while the proxy runs, requests for its buckets get `503` until the volume is back. The image does not ship a `.dg-root` file. An empty directory that you bind-mount from the host is refused when it is on the same disk as its parent directory in the container: create the file in the host directory before you start the container, for example with `touch ./data/.dg-root`.

The marker does not cover two cases. When the data directory is a folder inside a mount point, for example `/mnt/volume/data`, and the volume is not mounted at start, the directory does not exist, so the proxy creates it on the disk below the mount point. Point the data directory at the mount point itself to avoid this. When a mount point that is not mounted holds a stray file, the proxy adopts it, because the directory is not empty.

### S3 backend

AWS S3, MinIO, Hetzner, Backblaze, or any other S3-compatible service. A backend entry in `storage.backends` with `type: s3` uses it. When you set `DGP_S3_ENDPOINT` or `DGP_S3_REGION`, the proxy replaces the definition of the backend named `default` with an S3 backend built from the `DGP_S3_*` and `DGP_BE_AWS_*` variables, and a member without a variable takes its default. The encryption of that backend stays as the file writes it. When no backend is named `default`, the proxy ignores these variables and prints a warning at start. Without one of the two variables, the proxy ignores `DGP_S3_PATH_STYLE` and the `DGP_BE_AWS_*` keys. `DGP_BACKEND_ALLOW_LOCAL=true` applies to every S3 backend, named backends included, as if each one set `allow_local: true`.

#### `endpoint` / `region` / `force_path_style` / `access_key_id` / `secret_access_key`

| Field | Env var | YAML shorthand | YAML canonical | Default |
|-------|---------|----------------|----------------|---------|
| endpoint | `DGP_S3_ENDPOINT` | `storage.s3: <url>` | `storage.backends[].endpoint` | — (AWS default) |
| region | `DGP_S3_REGION` | `storage.region` | `storage.backends[].region` | `us-east-1` |
| force_path_style | `DGP_S3_PATH_STYLE` | `storage.force_path_style` | `storage.backends[].force_path_style` | `true` |
| allow_local | `DGP_BACKEND_ALLOW_LOCAL` | — | `storage.backends[].allow_local` | `false` (allow `http://`, private-IP and loopback endpoints, for MinIO, development and CI; a name that resolves to loopback needs it as well; cloud-metadata, container-credential and link-local addresses are never allowed) |
| access_key_id | `DGP_BE_AWS_ACCESS_KEY_ID` | `storage.access_key_id` | `storage.backends[].access_key_id` | — |
| secret_access_key | `DGP_BE_AWS_SECRET_ACCESS_KEY` | `storage.secret_access_key` | `storage.backends[].secret_access_key` | — |

The environment variables in this table set the backend named `default`.

```yaml
# fragment
# Shorthand
storage:
  s3: https://hel1.your-objectstorage.com
  region: hel1
  access_key_id: AKIAIOSFODNN7EXAMPLE
  secret_access_key: wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY

# Canonical
storage:
  backends:
    - name: default
      type: s3
      endpoint: https://hel1.your-objectstorage.com
      region: hel1
      force_path_style: true
      access_key_id: AKIAIOSFODNN7EXAMPLE
      secret_access_key: wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY
```

Endpoint URLs must start with `http://` or `https://`. The proxy rejects a value without a scheme at load time.

The admin API shows the `access_key_id` of every S3 backend in `GET /api/admin/config/export`, in the storage section, and in `GET /api/admin/backends`, because an access key id is an identifier and not a secret. The `secret_access_key` is never shown. When a document or section that you apply carries the same `access_key_id` and no `secret_access_key`, the proxy keeps the current secret, so an unedited export applies without change. A different `access_key_id` without a secret is a rotation that is missing its secret: the proxy does not pair the new id with the old secret, and it returns a warning.

## Access: authentication

The proxy **refuses to start** without credentials unless you set `authentication = "none"`.

### `authentication`

Explicit auth-mode selector. When the field is absent, the proxy detects the mode from the credentials. `"none"` means open access (dev only). In open access, the proxy still checks the signature of a signed request, with the access key as the secret, so a signed client must use the same value for both keys (see [Authentication and access](authentication.md#authentication-modes)).

| | |
|---|---|
| **Env var** | `DGP_AUTHENTICATION` |
| **YAML** | `access.authentication` |
| **Default** | None (auto-detect; a **fatal error** when both this field and the credentials are absent) |
| **Hot-reload** | No |

### `access_key_id` / `secret_access_key`

Proxy-level SigV4 credentials (the "bootstrap admin" credential pair).

| | |
|---|---|
| **Env vars** | `DGP_ACCESS_KEY_ID` / `DGP_SECRET_ACCESS_KEY` |
| **YAML** | `access.access_key_id` / `access.secret_access_key` |
| **Default** | None |
| **Hot-reload** | Yes |

```yaml
# validate
access:
  access_key_id: admin
  secret_access_key: changeme
```

### `bootstrap_password_hash`

Bcrypt hash of the bootstrap password (it signs session cookies and gates admin GUI access in bootstrap mode). The proxy generates it on the first run. It accepts base64-encoded hashes, so that you do not need to escape `$` in Docker and env vars. It does not encrypt the IAM config DB: that is the job of [`DGP_CONFIG_DB_KEY`](#config-db-key).

| | |
|---|---|
| **Env var** | `DGP_BOOTSTRAP_PASSWORD_HASH` |
| **YAML** | `advanced.bootstrap_password_hash` (an infra secret, which canonical exports strip) |
| **Default** | Auto-generated on first run |

### Config DB key

The SQLCipher key of the IAM config DB (`deltaglider_config.db`). When the variable is unset, the proxy uses the key file `deltaglider_config.db.key` next to the DB, and it generates that file (mode 0600) on the first start. When `config_sync_bucket` is set, the variable is required and must be identical on every instance, because all instances share one encrypted DB. The value needs at least 32 characters. See [Config database key](authentication.md#config-database-key).

| | |
|---|---|
| **Env var** | `DGP_CONFIG_DB_KEY` |
| **YAML** | none (env only, so that the key never lands in a config file or an export) |
| **Default** | Key file next to the DB, generated on first start |

To rotate the key, set `DGP_CONFIG_DB_KEY_PREVIOUS` to the old key and `DGP_CONFIG_DB_KEY` to the new one; see [Config database key](authentication.md#config-database-key).

### `DGP_BOOTSTRAP_PASSWORD`

Plaintext bootstrap password for the `config apply` / `admission trace` admin CLI commands. They read the password from this env var and not from an argument, because argv leaks through `ps`. The server itself does not read it.

| | |
|---|---|
| **Env var** | `DGP_BOOTSTRAP_PASSWORD` |
| **Consumer** | Admin CLI (`deltaglider_proxy config apply`, `... admission trace`) |

## Access: IAM mode

The `access.iam_mode` YAML selector controls where IAM state (users, groups, OAuth providers, mapping rules) lives. It is independent of the `authentication` selector.

| Mode | Meaning |
|------|---------|
| `gui` *(default)* | The encrypted SQLCipher DB is the source of truth. The admin GUI and the admin API change it. YAML `access.*` carries only the legacy SigV4 pair and the `authentication` selector. |
| `declarative` | YAML `access.iam_users`, `iam_groups`, `auth_providers`, and `group_mapping_rules` are authoritative. Admin API IAM mutation routes (`POST/PUT/PATCH/DELETE` on `/users`, `/groups`, `/ext-auth/*`, backup import, `/config/declarative-iam-apply`) return `403 { "error": "iam_declarative" }`. Read routes stay accessible. |

```yaml
# validate
access:
  iam_mode: declarative
```

The proxy audit-logs mode transitions at `warn` level on the `deltaglider_proxy::config` target. In declarative mode, every `/config/apply` or section-PUT on `access` runs a dry validation and a diff, and then reconciles the encrypted config DB to YAML in one SQLite transaction. Creates, updates, and deletes emit `iam_reconcile_*` audit entries.

The initial `gui → declarative` flip is guarded: if YAML contains no users or groups while the DB is non-empty, apply fails instead of wiping IAM by accident. To seed GitOps YAML from an existing DB, use `GET /_/api/admin/config/declarative-iam-export`; see [Declarative IAM](declarative-iam.md) for the full workflow.

## Admission chain

Request rules gate requests before authentication. Each entry of `blocks` is one rule. The proxy checks the rules from top to bottom, and the first rule that matches decides. The proxy checks your rules *before* the public-access rules that it creates from `storage.buckets[*].public_prefixes`.

```yaml
# validate
admission:
  blocks:
    - name: deny-known-bad-ips
      match:
        source_ip_list:
          - "198.51.100.17"
          - "198.51.100.0/24"
      action: deny

    - name: maintenance-mode
      match: {}              # empty = match every request
      action:
        type: reject
        status: 503
        message: "Planned maintenance — back at 18:00 UTC."

    - name: allow-public-zips
      match:
        method: [GET, HEAD]
        bucket: releases
        path_glob: "*.zip"
      action: allow-anonymous
```

### Block fields

| Field | Type | Notes |
|-------|------|-------|
| `name` | string (required) | 1-128 chars, `[A-Za-z0-9_:.-]`. Must be unique across the chain. `public-prefix:*` is reserved for the public-access rules. |
| `match` | object (default `{}`) | AND-combined predicates. Empty `{}` fires on every request. |
| `match.method` | `[string]` | HTTP methods: `GET` `HEAD` `PUT` `POST` `DELETE` `PATCH` `OPTIONS`. Case-insensitive on parse. A rule that also has a `bucket` or a `path_glob` treats `GET` and `HEAD` as one read: a list that names `GET` also matches a `HEAD` request, and a list that names `HEAD` also matches a `GET` request. `CreateMultipartUpload` and `CompleteMultipartUpload` are `POST` requests, and the parts are `PUT` requests, so a rule that denies `PUT` stops a multipart upload at its first part. |
| `match.source_ip_list` | `[IP \| CIDR]` | Accepts bare IPs (promoted to `/32` or `/128`) and CIDRs. Cap: 4096 entries. |
| `match.bucket` | string | Target bucket (lowercased on parse). |
| `match.path_glob` | string | Glob against the full object key: `*.zip`, `releases/**`, `docs/readme.md`. It decides keys only, never request text. See [Rules decide per resource](#rules-decide-per-resource). |
| `match.authenticated` | bool | `true` matches a request that carries credentials (an `Authorization` header or a presigned query); `false` matches a request that carries none; absent matches either. The rules run before the signature check, so `true` does not mean that the credentials are valid. For this reason a block with `action: allow-anonymous` cannot set `authenticated: true`: the proxy refuses such a configuration. An `allow-anonymous` block matches only requests that carry no credentials. A request with more than one `Authorization` header gets `400 InvalidArgument` before the rules run. |
| `action` | string \| object (required) | Simple: `allow-anonymous`, `deny`, `continue`. Tagged: `{ type: reject, status: <4xx\|5xx>, message?: <string> }`. |

The operator chain holds at most 1000 blocks. The proxy checks the blocks for every request, so it refuses a longer chain with an error that names the count. To gate many addresses, list them in the `source_ip_list` of one block.

`reject` answers the request with its `status` and an S3 XML error body, so that S3 clients can read the message. The `<Message>` of the body is the rule's `message`, or `The request was refused` when the rule has no message. The `<Code>` follows the status: `SlowDown` for `429` and `503`, `AccessDenied` for `403`, `InvalidRequest` for `400`, and `Rejected` for a status that has no S3 code. A `503` also carries a `Retry-After` header.

`deny` answers `403 AccessDenied` with the message `Access Denied`. The answer of a `deny` rule, and of a `reject` rule without a message, does not name the rule, also for a request without credentials, because a rule name can tell something about the policy. The server log names the rule (a WARN line with the target `deltaglider_proxy::admission`), and so does the trace (`POST /_/api/admin/config/trace`).

`continue` is an explicit terminal action that passes the request on to authentication. It is useful as the final block, because the trace output then shows where the chain ended.

`allow-anonymous` lets the request that matched the block through without credentials, as the `$anonymous` principal. It grants exactly that one request, and only when the request is a read: a `GET` or `HEAD` of the matched object, or a listing of the matched bucket with the requested `prefix`. It never grants a write. An object key that contains `*` or `?` gets no grant, because a permission reads those characters as wildcards and would then cover other keys too; such a request continues without credentials and is refused with `403`. A `PUT`, `POST` or `DELETE` that matches an `allow-anonymous` block continues without credentials and is refused with `403 AccessDenied`. In the example above, an unsigned `GET /releases/builds/app.zip` returns the object, and an unsigned `PUT` of the same key returns `403`. The trace (`POST /_/api/admin/config/trace`) shows the grant in its `anonymous_grant` field (`{"action": "read", ...}`, `{"action": "list", ...}`, `{"action": "public-prefixes", ...}` for a public-access rule, whose grant is the bucket's `public_prefixes`, or `null`), and the live request path uses the same function to decide.

#### Rules decide per resource

A `path_glob` is matched against object keys. It is never matched against the text of a request. A request can touch more keys than the one in its request line, so the proxy applies a rule to every resource that the request reads, writes, deletes or lists. It walks the rules again for each resource, from top to bottom, and the first rule that matches that resource decides. The conditions `source_ip_list` and `authenticated` describe the request as a whole, so they have the same value for every resource of the request. The condition `method` is different. For a resource that the request reaches beyond its request line, `method` names what the request does to that resource, as the table below lists. For a key that the request writes or deletes (the key of a browser upload and each key of a `DeleteObjects` request), a rule also matches when it names the method of the request line, which is `POST` for both. For a resource that the request only reads (a copy source, a listed key, an entry of a ZIP), only the effect counts. A `deny` or `reject` rule that has only a `method` (and, for example, a network), with no `bucket` and no `path_glob`, is applied to every resource in the same way. The proxy reads a copy source, a listed key and an entry of a ZIP or download. A `deny` or `reject` rule that names `GET` or `HEAD` matches such a read. An `allow-anonymous` or `continue` rule matches such a read only when it matches a `GET` request for the key: a rule with only `method: [HEAD]`, with no `bucket` and no `path_glob`, does not. It deletes each key of a `DeleteObjects` request, which `DELETE` matches. It writes the key of a browser upload, which `PUT` matches. For example, a `deny` rule with `method: [GET]` for `secret/**` refuses a `CopyObject` request whose source is below `secret/`, although the request line of that request is a `PUT`. The key in the request line keeps the method of the request. The bulk copy, move, delete and ZIP actions of the browser, the admin object listing and search, and the delete, copy and move jobs of a user have no request line: the proxy applies the rules to each key that they touch, with the client address of the session or job, and judges their listing as an S3 `LIST` (a `GET` of the bucket).

| The request touches | A `deny` or `reject` rule with a `bucket` or `path_glob` is applied to | `method` of the rule matches |
|---------------------|--------------------------------------------------------------------------|------------------------------|
| An object (`GET`, `HEAD`, `PUT`, `DELETE`) | The key in the request line. | The method of the request. |
| `CopyObject` or `UploadPartCopy` | The key in the request line and the source object. A refused source fails the whole request. | The request line: `PUT`. The source: `GET` or `HEAD`. |
| `DeleteObjects` | Each key of the body. A refused key gets `AccessDenied` in the answer, and the other keys are deleted. | The request line: `POST`. Each key: `DELETE`. |
| A browser upload (`POST` of a form) | The `key` field of the form. | The request line: `POST`. The key: `PUT`. |
| A listing | Each key of the answer. A key that a `deny` rule refuses is not listed. A listing ignores `reject` rules: it shows the keys that it shows without them, and a request for such a key gets the status of the rule. | `GET` or `HEAD`. |
| The bulk copy, move, delete and ZIP endpoints, and delete jobs, for a user session | Each key, with the same rules. A session of an admin is not held to the rules, because an admin can change them. | The source of a copy or move and each ZIP entry: `GET` or `HEAD`. The destination: `PUT`. Each key that is deleted: `DELETE`. |

Request rules apply to requests only. The deletes of a lifecycle rule and the mirror deletes of a replication rule are server actions that an admin configures, so a `deny` rule does not stop them. To keep the keys below a prefix, leave that prefix out of the lifecycle and replication rules.

Only a `deny` rule hides a key or a folder from a listing. A listing ignores `reject` rules: an answered listing contains the same keys and folders as without them. A `reject` rule does not hide a key: a client that synchronises a bucket, such as `aws s3 sync --delete` or `rclone sync`, deletes its own copy of every key that a listing leaves out, so a maintenance rule that only answers an error must not make keys disappear from the listing. A `reject` rule does not show a key either: a key that a later `deny` rule refuses, or that no `allow-anonymous` rule admits for an anonymous listing, stays out of the listing. To hide the names of keys, use a `deny` rule. A `GET`, a copy source and a delete of a key that a `reject` rule matches get the status of the `reject` rule. A listing shows a folder name (a `CommonPrefix`) only when a key that the caller may see exists below it. When the glob of a `deny` rule covers every key below the folder, the proxy hides the folder without reading its keys. When the glob covers none of them, the proxy shows the folder without reading its keys. In every other case, the proxy reads the keys below the folder and shows the folder only when one of them is visible.

For `allow-anonymous`, a `path_glob` limits an anonymous listing in the same way. The proxy admits an anonymous listing only when some key below the requested `prefix` can match the glob, and the answer contains only the keys that an `allow-anonymous` rule admits. A `GET` or `HEAD` of a key that the glob does not match stays refused. A request that names no key (a listing, a `DeleteObjects` request, `CreateBucket`, `HeadBucket`) meets a `deny`, `reject` or `continue` rule with a `path_glob` when the glob matches every key below the `prefix` of the request. A request with no `prefix` has the empty prefix, so only a glob such as `**` covers it. For example, a `reject` rule with status `503` for `db/**` answers a listing with `prefix=db/` with `503`, and a `deny` rule for `**` with a `source_ip_list` refuses `CreateBucket` from those networks. When the glob covers only some of the keys below the prefix, the keys decide, one by one: a listing leaves out the keys that a `deny` rule refuses and ignores the `reject` rules.

The trace (`POST /_/api/admin/config/trace`) reports the decision for the request line. Its field `per_resource_rules` is `true` when the chain has a rule, because every rule also applies to each resource that the request reaches beyond its request line, and `listing_filtered` is `true` when they can change what a listing of the bucket shows: a `deny` rule decides keys of the bucket, or an `allow-anonymous` rule admitted the request. It is `false` when the only rules that decide keys are `reject` rules, because a listing ignores them.

The `source_ip_list` condition matches the address of the TCP connection. The proxy reads the client address from `X-Forwarded-For` only when `DGP_TRUST_PROXY_HEADERS=true` and the connection comes from a network that `DGP_TRUSTED_PROXY_CIDRS` lists. Without the list the proxy cannot tell a header that a reverse proxy wrote from a header that the client forged, so it refuses to start with `DGP_TRUST_PROXY_HEADERS=true` alone.

When the proxy does not know the client address of a request or a job, a `deny` or `reject` rule with a `source_ip_list` matches it, and an `allow-anonymous` or `continue` rule with a `source_ip_list` does not match it. A delete, copy or move job that an older release queued can have no client address.

### Round-trip

`source_ip_list` entries round-trip verbatim (bare IPs stay bare, CIDRs stay CIDRs) so GitOps diffs do not change on every apply.

The admin UI page **Request rules** (`/_/admin/access/admission`) edits these rules. The `public-prefix:*` public-access rules show read-only below your rules; change them in **Storage → Buckets** instead.

## Security

### `trust_proxy_headers`

Trust `X-Forwarded-For` / `X-Real-IP` from the reverse proxies that `DGP_TRUSTED_PROXY_CIDRS` lists. Disable it when the proxy faces the internet without a reverse proxy.

A client can write any `X-Forwarded-For` value, so the proxy reads the header only on a connection from a network in `DGP_TRUSTED_PROXY_CIDRS`. On any other connection it uses the address of the TCP connection. The proxy uses the one resulting client address for every decision: the per-IP rate limit, the IP binding of admin sessions, the known-good exemption from the login lockout, admission `source_ip_list` rules, and IAM `aws:SourceIp` conditions. The proxy refuses to start when this setting is `true` and `DGP_TRUSTED_PROXY_CIDRS` is unset or holds no valid network. The same rule covers `X-Forwarded-Host` and `X-Forwarded-Proto`: they count for the same-origin check of admin requests, the `Secure` flag of session cookies, and the OAuth callback address only on a connection from a trusted proxy.

| | |
|---|---|
| **Env var** | `DGP_TRUST_PROXY_HEADERS` |
| **Default** | `false` (secure-by-default) |
| **Hot-reload** | No |

**Production-critical behind a reverse proxy.** If the proxy sits behind Coolify, Traefik, nginx, Caddy, or an ALB and this setting stays `false`, every request appears to come from the IP of the reverse proxy. All clients then share a single rate-limit bucket, and one busy client can lock out everyone else with `503 SlowDown`. Set it to `true` whenever a trusted reverse proxy injects `X-Forwarded-For` / `X-Real-IP`. The save-time config advisories (see [Config advisories](#config-advisories)) flag the combination of rate limiting on and this setting off. Leave it `false` only when the proxy faces the internet directly, because there a client could spoof the headers.

### `session_ttl_hours`

Admin GUI session TTL.

| | |
|---|---|
| **Env var** | `DGP_SESSION_TTL_HOURS` |
| **Default** | `4` |
| **Minimum** | `1`. The proxy reads `0` as `1`. |
| **Hot-reload** | No |

### `clock_skew_seconds`

SigV4 clock skew tolerance. The minimum is `1` second: the proxy reads `0` as `1`, because a tolerance of zero refuses every signed request.

| | |
|---|---|
| **Env var** | `DGP_CLOCK_SKEW_SECONDS` |
| **Default** | `900` (15 min) |
| **Hot-reload** | No |

### `replay_window_secs`

SigV4 replay detection window. The proxy treats a mutating request as a replay when it already saw the same signature within this many seconds. The default is twice the clock skew tolerance (`DGP_CLOCK_SKEW_SECONDS`, 900 s). The proxy accepts a signature that is dated up to the skew in the future, so a signature can stay valid for up to twice the skew after its first use. The default therefore refuses a captured mutation for its whole valid life.

- The proxy rejects a replayed mutating request (PUT, POST, DELETE and the other mutating methods) with `400 Request replay detected`.
- The proxy serves a PUT or DELETE that the client retries inside its signing second. SigV4 timestamps have 1-second granularity, so when an SDK retries a PUT or DELETE within the same second in which it signed it, the retry carries the same signature. This happens, for example, when a load balancer loses the response of a PUT that succeeded. The proxy serves a duplicate PUT or DELETE that arrives less than one second after the first copy, measured on the proxy's own clock, so client clock skew cannot stretch that second. Repeating a PUT or DELETE repeats the same effect. A duplicate that arrives one second or more after the first copy is rejected, and every other mutating method (POST) stays strict.
- The proxy does not track idempotent reads (GET and HEAD). Their signatures never enter the cache, and the proxy serves a duplicate normally. This is deliberate. SigV4 timestamps have 1-second granularity, so boto3 and botocore emit byte-identical SigV4 signatures when they send the same request (or auto-retry it) within one signing second. A replayed read only reads the same bytes again, so it has no double effect to guard against.
- Presigned URLs are fully exempt, because they are designed for reuse during their whole expiry.
- Only a request that succeeds (2xx or 3xx) keeps its signature in the cache. When a request fails, for example with `503 SlowDown` while a maintenance job holds the bucket, the proxy forgets its signature, so the SDK can retry it with the same signature inside the same second. A duplicate POST that arrives while the first request still runs is rejected.
- The signature of a replayed request is valid, so a replay rejection is not an authentication failure. The proxy audits it as `replay_rejected`, and it does not count toward the per-IP brute-force lockout.

Set `DGP_REPLAY_WINDOW_SECS=0` to disable replay rejection entirely (the window never matches). This is useful in CI, or as an escape hatch when a client sends mutations closer together than the default tolerates.

| | |
|---|---|
| **Env var** | `DGP_REPLAY_WINDOW_SECS` |
| **Default** | twice the value of `DGP_CLOCK_SKEW_SECONDS` (`1800`) |
| **Hot-reload** | No |

### `secure_cookies`

Controls the `Secure` flag on admin session cookies. `true` always sets it and `false` never sets it. When the variable is unset, the proxy sets the flag when its own listener serves TLS (`advanced.tls.enabled: true` or `DGP_TLS_ENABLED=true`), or when `DGP_TRUST_PROXY_HEADERS=true` and the request carries `X-Forwarded-Proto: https`.

| | |
|---|---|
| **Env var** | `DGP_SECURE_COOKIES` |
| **Default** | unset (automatic, as described above) |
| **Hot-reload** | No |

### Config advisories

At save time, the proxy runs a set of cross-field checks in the admin **Apply** dialog and in `config apply` / `config lint`. It shows a warning for each combination of settings that are valid one by one but suspicious together. The advisories never block a save. The current rules are:

| Advisory | Fires when | Why it matters |
|---|---|---|
| Shared rate-limit bucket | Rate limiting is enabled but `trust_proxy_headers` is `false` | Behind a reverse proxy, every client appears with the IP of the reverse proxy and shares one bucket, so one client can lock out all others. |
| Frozen bucket quota | A bucket's `quota_bytes` is `0` | A zero quota rejects all writes to that bucket. |
| Redundant public prefix | `public_prefixes` are set while `authentication: none` | Auth is already open, so the public-prefix rules add nothing. |

### Rate limiting

Per-IP brute-force protection for auth endpoints. See [Rate limits and concurrency](rate-limits.md) for the full model.

| Setting | Env var | Default |
|---------|---------|---------|
| Max failures before lockout | `DGP_RATE_LIMIT_MAX_ATTEMPTS` | `100` |
| Quiet time that ends a count | `DGP_RATE_LIMIT_WINDOW_SECS` | `300` (5 min) |
| Lockout duration | `DGP_RATE_LIMIT_LOCKOUT_SECS` | `600` (10 min) |

## TLS

When TLS is enabled, both the S3 API and the admin GUI serve HTTPS on the single listener.

```yaml
# validate
advanced:
  tls:
    enabled: true
    cert_path: /etc/ssl/certs/proxy.pem
    key_path: /etc/ssl/private/proxy-key.pem
```

| Field | Env var | YAML | Default |
|-------|---------|------|---------|
| enabled | `DGP_TLS_ENABLED` | `advanced.tls.enabled` | `false` |
| cert_path | `DGP_TLS_CERT` | `advanced.tls.cert_path` | Auto-generate self-signed |
| key_path | `DGP_TLS_KEY` | `advanced.tls.key_path` | Auto-generate |

When `cert_path` and `key_path` are both absent, the proxy generates a self-signed certificate at startup.

The proxy binds TLS once, at startup. When you apply a `tls.*` change at runtime (admin API or `config apply`), the proxy persists it, but the change does **not** take effect until you restart the proxy. The apply response flags this with a `requires_restart` warning.

## Config sync

Config sync coordinates several instances through an S3 bucket. When you enable it, the shared bucket has these roles:

- The proxy replicates the encrypted config DB file to it (IAM sync).
- It hosts the per-rule replication leader leases (`_dgp/leases/replication/…`, automatic failover) and the cross-instance `reference.bin` locks (`_dgp/locks/reference/…`).
- Setting it turns on the boot-time conditional-write validation of this bucket and of every named S3 backend that hosts client-writable buckets. When one of them is not CAS-capable, the proxy refuses to start (see [backend capability validation](../how-to/backend-capability-validation.md)).

| | |
|---|---|
| **Env var** | `DGP_CONFIG_SYNC_BUCKET` |
| **YAML** | `advanced.config_sync_bucket` |
| **Default** | None (disabled) |

`DGP_CONFIG_SYNC_KEY` (YAML `advanced.config_sync_object_key`) sets the object key of the synced DB in the sync bucket. The default is `.deltaglider/config.db`.

```yaml
# validate
advanced:
  config_sync_bucket: dgp-iam-sync
```

Every instance that shares the bucket must set `DGP_CONFIG_DB_KEY` to the same value, because the proxy encrypts the synced DB with that key. The proxy refuses to start with a sync bucket but without the variable. For the same reason, the admin API refuses a configuration change that sets or changes `config_sync_bucket` when the instance runs without `DGP_CONFIG_DB_KEY`. An instance whose key does not open the synced DB refuses to merge it and logs an error that names `DGP_CONFIG_DB_KEY`.

The sync bucket lives on an S3 backend, and the proxy uses the endpoint and the credentials of that backend. The proxy routes the sync bucket like any other bucket: a `backend:` route under `storage.buckets.<sync bucket>` names its backend, and without a route the backend in `default_backend` hosts it.

Sync needs that backend to be S3, because a filesystem backend is local to one node. On every IAM mutation, the proxy uploads the DB to `s3://<bucket>/.deltaglider/config.db` (`advanced.config_sync_object_key` or `DGP_CONFIG_SYNC_KEY` changes the key). The other instances poll the ETag of that object every 5 minutes and download the DB when the ETag changes.

The sync bucket is reserved for the proxy itself. The proxy refuses every S3 request to it with `403 AccessDenied`, for every identity including administrators, because an object that a client writes there could replace the synced IAM database or a lease on every instance. For the same reason, ListBuckets and the admin bucket list do not show it, and the admin bulk endpoints refuse it. A configuration that makes it public, gives it an alias, aliases another bucket onto it, or uses it in a replication or lifecycle rule is refused. A `backend:` route for it is allowed, because that only says which backend hosts it.

Every upload carries a sync generation, a number that the uploading instance takes one above every copy that it merged before. A later copy therefore always has a higher number than the copy that it replaces. A downloaded copy whose generation is lower than the generation of the copy that this instance last synced is a copy put back from the past, so the instance refuses it as a rollback and logs both numbers. The instance clocks play no part in this decision, so an instance whose clock runs behind its peers does not look like a rollback.

The instance also keeps a generation floor for each sync target (the endpoint, the bucket and the object name) in its jobs database (`deltaglider_jobs.db`, never synced). The floor is the generation of the last copy that the instance confirmed: the last copy that it uploaded successfully or accepted from the bucket. A failed upload attempt does not raise it. The instance refuses a copy below the floor, also when the merge base file is missing. The floor lives in the data directory of the node, next to the merge base, so a node with a wiped data directory has neither. At each start, the instance raises the floor to the generation of its merge base, when it can read the base. An instance that has neither a merge base nor a floor cannot recognise an old copy, because it has never seen a newer one: start such a node only against a bucket that you trust, and never let a writer without the database key reach the sync bucket. After you restore the sync bucket from a backup, an instance that is ahead of the restored copy refuses it until you send `POST /_/api/admin/config/sync-floor/reset` to that instance, which forgets its floor for the current target and deletes its merge base (see [Run multiple instances](../how-to/run-multiple-instances.md)).

A copy or a merge base whose generation is 0 cannot be ordered, so the instance merges such a copy as a union with no deletes. A copy below config DB schema v29 is not merged, and the next upload of the instance replaces it. A copy on schema v29 (releases 2.2 and 2.3) is moved to schema v30 on a temporary file and then merged. An instance on an older release does not merge a copy from an upgraded instance (it logs that the copy has a newer schema), so upgrade every instance at the same time.

The sync poller starts once, at boot. When you enable or change `config_sync_bucket` at runtime, the proxy persists the change, but it does **not** take effect until a restart. The apply response flags this with a `requires_restart` warning. Before the restart, copy the synced object (the config sync object key) from the old bucket to the new one. An instance that synced before never creates that object, because a copy made from its own rows could undo changes that another instance made. When the new bucket does not hold the object, every such instance keeps its changes, uploads nothing and shows "The synced copy '…' is not in the sync bucket '…'" in its sync status until you copy the object.

## Multi-backend routing

You can route different buckets to different storage backends. When `backends` is non-empty, the proxy ignores the legacy single `backend` at runtime.

```yaml
# validate
storage:
  default_backend: hetzner-fsn1
  backends:
    - name: hetzner-fsn1
      type: s3
      endpoint: https://fsn1.your-objectstorage.com
      region: fsn1
      access_key_id: HETZNER_KEY
      secret_access_key: HETZNER_SECRET
    - name: aws-dr
      type: s3
      endpoint: https://s3.eu-west-1.amazonaws.com
      region: eu-west-1
      access_key_id: AWS_KEY
      secret_access_key: AWS_SECRET
    - name: local-disk
      type: filesystem
      path: /var/lib/dgp-local
  buckets:
    db-archive:
      backend: hetzner-fsn1
      alias: acme-db-archive-prod
```

A backend name has 1 to 64 characters. Each character is a letter, a digit, a dot (`.`), a dash (`-`) or an underscore (`_`), and the name cannot be `.` or `..`. The proxy refuses any other name, in the YAML file and in the admin API, because the name goes into URLs and `backend:<name>` confirmation tokens. The name also gives the names of the environment variables that hold the secrets of the backend: the proxy writes the name in capitals and replaces each `-` and `.` with `_`, so the backend `hetzner-fsn1` reads `DGP_BACKEND_HETZNER_FSN1_ENCRYPTION_KEY`. Two names can give the same variable, for example `hetzner-fsn1` and `Hetzner.FSN1`. The proxy refuses a config with two such backends, because one secret would then go to both backends.

You can add and remove backends in the admin GUI (**Storage → Backends**) without a restart. At load time, the proxy checks `default_backend` against the `backends` list. It clears an invalid reference and logs a warning.

## Bucket policies

Bucket policies are per-bucket overrides. All fields are optional.

```yaml
# fragment
storage:
  buckets:
    releases:
      compression: true
      max_delta_ratio: 0.9
      backend: hetzner-fsn1
      alias: acme-prod-releases-fsn1
      quota_bytes: 10737418240    # 10 GiB
    downloads:
      public_prefixes: ["public/"]
    docs-site:
      public: true                # shorthand for public_prefixes: [""]
    releases-mirror:
      backend: b2-archive
      replication_target_only: true
```

| Field | Type | Default | Description |
|-------|------|---------|-------------|
| `compression` | bool | global | Enable/disable delta compression for this bucket |
| `max_delta_ratio` | float (0-1) | global | Override the delta-keep threshold |
| `delta_extensions` | `{add: [string], remove: [string]}` | — | Change the file types that the bucket tries as deltas: the built-in list plus `add`, minus `remove`. Entries are extensions without the dot (`pkl`, `tar.zst`). See [Delta-eligible file types](#delta-eligible-file-types) |
| `backend` | string | default | Route to a named backend from `storage.backends` |
| `alias` | string | same as bucket name | Virtual → real bucket name mapping on the backend |
| `public_prefixes` | `[string]` | `[]` | Anonymous read (GET/HEAD/LIST) scoped to these key prefixes |
| `public` | bool | — | Shorthand for `public_prefixes: [""]` (entire bucket public) |
| `quota_bytes` | u64 | — | Soft storage quota in stored bytes; `0` freezes the bucket. Before each write, the proxy compares the bucket's running usage counter plus the new bytes with the quota. The bucket can still go over the quota for two reasons: concurrent writes each check the counter before any of them stores its bytes, and each instance of the proxy keeps its own counter, so it does not see the writes of the other instances. See [set a soft quota](../how-to/set-bucket-compression-and-quotas.md#5-set-a-soft-quota). |
| `replication_target_only` | bool | `false` | Client writes return 403; replication is the only writer. This makes a non-CAS backend (e.g. Backblaze B2) a safe mirror (see [backend capability validation](../how-to/backend-capability-validation.md)) |
| `encryption` | encryption block | the backend's | The bucket's own encryption at rest, with the same fields as a backend's `encryption` block. Only `aes256-gcm-proxy` and `none`; `key_id` is required. See [Encryption at rest](#encryption-at-rest) |

### Delta-eligible file types

The proxy tries a delta only for a key that ends in one of these extensions. The match ignores case.

To look up how well a format works with deltas, including formats that are not on this list, see [File formats and delta compression](file-formats.md).

| Group | Extensions |
|---|---|
| Archives and ZIP-based packages | `zip` `tar` `jar` `war` `ear` `apk` `aab` `ipa` `whl` `nupkg` `vsix` `xpi` `aar` `xapk` `apks` `egg` `snupkg` `crx` `hpi` `jpi` `appx` `msix` `appxbundle` `msixbundle` `llamafile` `keras` `gz` `tgz` |
| ZIP-based documents | `docx` `docm` `dotx` `xlsx` `xlsm` `xltx` `pptx` `pptm` `potx` `vsdx` `odt` `ods` `odp` `odg` `pages` `numbers` `epub` `usdz` `3mf` `sketch` `kmz` |
| Disk and firmware images | `dmg` `iso` `img` `bin` `raw` `fw` `rom` `vhd` `vhdx` `vmdk` `vdi` `qcow2` |
| Executables and libraries | `exe` `dll` `so` `dylib` `wasm` |
| Model weights and checkpoints | `safetensors` `gguf` `onnx` `ckpt` `pt` `pth` `h5` `npy` `npz` |
| Database dumps and files, backups | `sql` `dump` `sqlite` `db` `bak` `backup` |

A bucket changes the list with `delta_extensions`:

```yaml
# fragment
storage:
  buckets:
    releases:
      delta_extensions:
        add: [pkl, tar.zst]   # also try these as deltas
        remove: [sql]         # store these whole
```

An entry is an extension without the dot: letters, digits, `-`, `_` and inner dots, at most 32 characters. The proxy refuses a config with an entry in both lists, and with `sha1`, `sha256` or `sha512`, because checksum sidecars are always stored as they are. An eligible file still needs a delta that is small enough (`max_delta_ratio`), and an eligible file that is larger than `max_object_size` is stored whole. `GET /_/api/admin/config` returns the built-in list as `delta_extensions_default`.

A bucket policy refuses an unknown field. The proxy does not start, `config lint` exits with code `4`, and an apply is refused, and each error names the field. Before this release, the proxy ignored an unknown bucket field and kept running without it. The refusal is deliberate: when a later release adds a bucket field, an older binary refuses a config that uses it, instead of running without the setting after a downgrade. A release without per-bucket encryption therefore refuses a config with a bucket `encryption` block.

### Public prefixes

When `public_prefixes` (or `public: true`) is set, anonymous users can GET, HEAD, and LIST objects under the prefix. Writes always require authentication. Use trailing `/` for directory-aligned matching (`"public/"` matches `public/installer.zip` but not `publicity/`). The empty string `""` makes the entire bucket public, and the proxy logs a warning. The proxy rejects prefixes that contain `..`, null bytes, or `//`. The proxy creates `public-prefix:<bucket>` request rules from this setting.

## Lifecycle rules

Expiration (delete) and transition/archive rules live under `storage.lifecycle`. Lifecycle is disabled by default. Every delete and copy goes through the DeltaGlider engine.

```yaml
# validate
storage:
  lifecycle:
    enabled: false
    tick_interval: "1h"
    max_failures_retained: 100
    rules:
      - name: expire-nightly-dumps
        enabled: false
        bucket: db-archive
        prefix: "nightly/"
        action: delete
        expire_after: "90d"
        include_globs: ["nightly/**/*.dump"]
        exclude_globs: ["nightly/golden/**"]
```

Use `POST /_/api/admin/jobs/lifecycle:<name>/preview` (or the **Preview** button on the Lifecycle page, **Storage → Lifecycle**) before enabling a rule. See [Lifecycle rules](lifecycle.md) for API details, skip rules, and limitations.

## Job leases

A background job holds a lease while it runs, so that two runners never run the same job at the same time. The runner renews the lease at a fixed interval. When a runner dies, its lease lapses after the TTL, and another runner can then take the job. `advanced.jobs` sets one TTL and one renewal interval for the leases of maintenance jobs (a verify of a replication rule is one), lifecycle rules and rule deletes.

```yaml
# validate
advanced:
  jobs:
    lease_ttl: "2m"
    heartbeat_interval: "40s"
```

| Field | Default | Meaning |
|---|---|---|
| `lease_ttl` | per job kind: maintenance `60s`, lifecycle `5m`, rule delete `60s` | How long one renewal holds the lease (humantime, minimum `15s`). A shorter TTL lets another runner take a dead runner's job sooner. A longer TTL gives a slow runner more time between renewals. |
| `heartbeat_interval` | a third of `lease_ttl` when you set `lease_ttl`, else per job kind: maintenance `20s`, lifecycle `60s` | How often a running job renews its lease (humantime, minimum `5s`). It must be lower than `lease_ttl`. The proxy replaces a value at or above it with half the TTL. |

The proxy refuses a change that sets a value that does not parse, or that is below the minimum, with the name of the field and the allowed values, and nothing is stored. A value that the config already holds is ignored with a config warning, and the default of the job kind then applies. Replication rules do not use `advanced.jobs`: they keep `storage.replication.lease_ttl` and `heartbeat_interval` (see [Replication](replication.md)), because their lease can be a cross-instance S3 lease with its own failover window.

## Event delivery

The proxy appends durable object mutation events to the encrypted jobs DB
(`deltaglider_jobs.db`) while something reads them: event delivery with a
target, replication with an enabled rule, or a replication cursor that moved
in the last hour. HTTP delivery is disabled by
default. When you enable `advanced.event_delivery`, a background dispatcher
starts, and it sends each event to every destination that selects it.

```yaml
# validate
advanced:
  event_delivery:
    enabled: true
    destinations:
      - name: audit
        type: webhook
        url: "https://events.example.com/deltaglider"
        headers:
          authorization: "Bearer redacted-token"
          x-dgp-env: "prod"
      - name: releases-chat
        type: slack
        url: "https://hooks.slack.com/services/T000/B000/XXXX"
        username: "DeltaGlider"
        icon_emoji: ":package:"
        events: [ObjectCreated]
        select:
          bucket: releases
          include: ["firmware/**"]
          exclude: ["**/*.tmp"]
      - name: backup-alerts
        type: slack
        channel: "C_BACKUPS"
        bot_token: "xoxb-redacted"
        select:
          bucket: db-archive
    tick_interval: "10s"
    batch_size: 50
    request_timeout: "5s"
    max_attempts: 8
    retry_base: "5s"
    retry_max: "5m"
    stale_claim_after: "60s"
    delivered_retention: "24h"
    delivered_max_rows: 10000
    prune_batch: 100
```

Each entry of `destinations` is one receiver:

| Key | Notes |
|-----|-------|
| `name` | A unique name of 1 to 64 characters from `A-Z a-z 0-9 _ . -`. The proxy uses the name to identify the destination in the delivery log, so a rename makes the destination a new receiver. |
| `type` | `webhook` sends the raw `{schema, event}` JSON envelope. `slack` sends a Slack message (Block Kit with a text fallback). |
| `enabled` | `false` turns the destination off (default `true`). The proxy sends no event to it and keeps no event for it, but a [test event](event-outbox.md#test-event) still goes to it. |
| `url` | The receiver URL. A `webhook` destination needs it. A `slack` destination uses it for an Incoming Webhook URL. The export masks the URL of every destination, because its path, its query or its user part can hold a credential. |
| `headers` | Request headers for a `webhook` destination. The export masks every value. A `slack` destination refuses headers. |
| `channel` / `bot_token` | A `slack` destination without a `url` posts with the Slack Web API (`chat.postMessage`) to this channel (`C0123` or `#name`). The token needs the `chat:write` and `chat:write.public` scopes, and the export masks it. |
| `username` / `icon_emoji` | Optional sender name and icon of a `slack` destination. |
| `events` | The event kinds that the destination gets, for example `[ObjectCreated, ObjectDeleted]`. An empty list means every kind. |
| `select` | The objects that the destination gets: `bucket`, `prefix`, `include` and `exclude`. It is the same object selector that replication and lifecycle rules use. An include or exclude glob matches the whole key from the bucket root, `*` crosses `/`, and an exclude wins over an include. An empty selector selects every object. |

A destination never gets an event for a folder marker or for a file that the
proxy keeps for itself, such as a file below `.dg/` or `.deltaglider/`. When two destinations post to
the same receiver (the same URL, or the same Slack channel), the proxy sends
one request for the event, with the settings of the first of them.

A destination that the proxy cannot use (no URL, a bad selector, a duplicate
name) is a warning at startup. The proxy then skips that destination. An apply
that changes the destination list refuses such a destination.

A duration of event delivery that does not parse or lies outside its range, a `batch_size` outside `[1, 500]` and a `max_attempts` of 0 are refused when a change sets them. The error names the field and the allowed values, and nothing is stored. The ranges are: `tick_interval` from 1s to 1h, `request_timeout` from 500ms to 10m, `retry_base` and `retry_max` from 1s to 1d, `stale_claim_after` from 1s to 1d, and `delivered_retention` from 0s to 10 years.

`batch_size` is the number of rows that the dispatcher claims at one time, not
the most rows that one tick delivers. Every `tick_interval`, the dispatcher
claims one batch after the other, for as long as the last batch was full, more
than half of its rows were delivered, and less than one `tick_interval` has
passed. When no destination is a Slack destination, it posts up to 8 rows at
the same time. When one destination is a Slack destination, it posts one row
at a time, because Slack limits the rate of each channel. So a receiver gets
continuous traffic while many events wait. To protect a slow receiver, set a
lower `batch_size` and put a rate limit in front of the receiver.

The proxy marks a row delivered only after every destination that selects it
returns 2xx. A failed row backs off, and you can requeue it from the admin API
or UI. When a row is retried, a Slack destination that already got the message
does not get it again. See [Event log](event-outbox.md) for payload and
diagnostics details.

You can edit all of these settings in the admin GUI at **Integrations →
Event delivery**. Like the rest of the configuration file, these settings
belong to one proxy instance. When you run several instances, give each of
them the same `event_delivery` settings.

## Encryption at rest

Per-backend encryption with four modes: `none`, `aes256-gcm-proxy`, `sse-kms`, `sse-s3`. Each backend has its own `encryption` block. Operators can therefore mix modes (e.g. SSE-KMS for the production backend and plaintext for a public-CDN backend), and no single key has every backend in its blast radius.

YAML for the named-backends path:

```yaml
# validate
storage:
  backends:
    - name: hetzner-fsn1
      type: s3
      # endpoint, region, credentials …
      encryption:
        mode: aes256-gcm-proxy
        key: "${env:DGP_BACKEND_HETZNER_FSN1_ENCRYPTION_KEY}"
        key_id: hetzner-2026-06   # optional; fp-<16 hex> from the key's fingerprint when absent
    - name: aws-dr
      type: s3
      # region, credentials …
      encryption:
        mode: sse-kms
        kms_key_id: arn:aws:kms:eu-west-1:123456789012:key/abcd-ef01
        bucket_key_enabled: true
```

YAML for a backend named `default`, whose key comes from `DGP_ENCRYPTION_KEY`:

```yaml
# validate
storage:
  backends:
    - name: default
      type: filesystem
      path: /var/lib/deltaglider
      encryption:
        mode: aes256-gcm-proxy
        key: "${env:DGP_ENCRYPTION_KEY}"
```

Environment variables (infra secrets) are the recommended key source. Canonical exports strip every `key` / `kms_key_id` field from the YAML.

| Env var | Binds to |
|---|---|
| `DGP_ENCRYPTION_KEY` | `backends[name=default].encryption.key` |
| `DGP_BACKEND_<NAME>_ENCRYPTION_KEY` | `backends[name=<NAME>].encryption.key` |
| `DGP_SSE_KMS_KEY_ID` | `backends[name=default].encryption.kms_key_id` |
| `DGP_BACKEND_<NAME>_SSE_KMS_KEY_ID` | named SSE-KMS override |

Name normalisation: the proxy uppercases `<NAME>` and replaces `-` and `.` with `_`. For example, `hetzner-fsn1` becomes `DGP_BACKEND_HETZNER_FSN1_ENCRYPTION_KEY`.

When the `encryption` block is absent, the mode is `none` (plaintext).

A bucket can carry its own `encryption` block, which replaces the encryption of its backend for that bucket's writes:

```yaml
# validate
storage:
  backends:
    - name: local-disk
      type: filesystem
      path: /var/lib/deltaglider_proxy/data
  buckets:
    db-archive:
      backend: local-disk               # required when storage.backends is used
      encryption:
        mode: aes256-gcm-proxy          # or sse-kms / sse-s3 (S3 backends), or none
        key: "${env:DB_ARCHIVE_AES_KEY}"    # any variable name; no DGP_* variable exists for a bucket
        key_id: db-archive-2026         # required on a bucket
```

The proxy refuses a bucket `encryption` block in `aes256-gcm-proxy` mode without `key_id`, with `legacy_key` but without `legacy_key_id`, in a native SSE mode on a filesystem backend, without `backend:` when `storage.backends` is used, with a key id that another key already uses, or on an alias that disagrees with the other names of its stored bucket. With `config_sync_bucket` set, the encryption witness keeps the instances in agreement ([run multiple instances](../how-to/run-multiple-instances.md#8-keep-the-encryption-of-each-bucket-the-same-on-every-instance)). The [encryption reference](encryption.md#per-bucket-encryption) explains each rule.

`key` / `legacy_key` are 64-character lowercase hex strings (256 bits). `kms_key_id` is a KMS key ARN or alias ARN, an alias name (`alias/<name>`), a key id (UUID) or a multi-Region key id (`mrk-...`); on MinIO, `arn:aws:kms:<key name>`. Any other value is a fatal config error. `key_id` (optional) must match `[A-Za-z0-9_.-]{1,64}`. Without it, a backend key gets the id `fp-` followed by the 16 hexadecimal characters of the key's fingerprint. One key has one id on a backend: the proxy refuses a config that gives the same key bytes two ids on one backend.

The proxy does not automate key rotation within a single mode. To rotate, use the `legacy_key` / `legacy_key_id` shim fields (decrypt-only, for proxy→native transitions), or copy the objects to a new backend. See the [encryption reference](encryption.md) for the format, the key fingerprints, the read rule, and the shim lifecycle.

## CLI subcommands

See [Command-line tools](cli.md).

## Full example

This YAML example covers every top-level section. The fields that it leaves out keep their defaults.

```yaml
# validate
# deltaglider_proxy.yaml

# Request rules (checked before authentication)
admission:
  blocks:
    - name: deny-known-bad-ips
      match:
        source_ip_list: ["198.51.100.0/24"]
      action: deny

    - name: allow-public-zips
      match:
        method: [GET, HEAD]
        bucket: releases
        path_glob: "*.zip"
      action: allow-anonymous

# SigV4 credentials + IAM mode
access:
  iam_mode: gui               # or declarative
  access_key_id: admin
  secret_access_key: changeme

# Backends + per-bucket overrides
storage:
  default_backend: hetzner-fsn1
  backends:
    - name: hetzner-fsn1
      type: s3
      endpoint: https://fsn1.your-objectstorage.com
      region: fsn1
      force_path_style: true
      access_key_id: HETZNER_KEY
      secret_access_key: HETZNER_SECRET
    - name: aws-dr
      type: s3
      endpoint: https://s3.eu-west-1.amazonaws.com
      region: eu-west-1
      access_key_id: AWS_KEY
      secret_access_key: AWS_SECRET
  buckets:
    releases:
      backend: hetzner-fsn1
      compression: true
    db-archive:
      backend: aws-dr
      alias: acme-db-archive-prod
      compression: false
    downloads:
      public_prefixes: ["public/"]

# Process-level tunables
advanced:
  listen_addr: "0.0.0.0:9000"
  log_level: deltaglider_proxy=info,tower_http=warn
  max_delta_ratio: 0.75
  cache_size_mb: 2048
  metadata_cache_mb: 100
  codec_concurrency: 32
  config_sync_bucket: dgp-iam-sync
  event_delivery:
    enabled: true
    destinations:
      - name: audit
        type: webhook
        url: "https://audit.example.com/deltaglider"
        headers:
          authorization: "Bearer redacted-token"
  tls:
    enabled: true
    cert_path: /etc/ssl/certs/proxy.pem
    key_path: /etc/ssl/private/proxy-key.pem
```

Equivalent environment variables for container deployments:

```bash
DGP_LISTEN_ADDR=0.0.0.0:9000
DGP_MAX_DELTA_RATIO=0.75
DGP_MAX_OBJECT_SIZE=104857600
DGP_CACHE_MB=2048
DGP_METADATA_CACHE_MB=100
DGP_CODEC_CONCURRENCY=32
DGP_LOG_LEVEL=deltaglider_proxy=info,tower_http=warn
DGP_ACCESS_KEY_ID=admin
DGP_SECRET_ACCESS_KEY=changeme
DGP_BOOTSTRAP_PASSWORD_HASH=JDJiJDEyJENYbDVPRm84bDg2...
DGP_CONFIG_SYNC_BUCKET=dgp-iam-sync
DGP_S3_ENDPOINT=https://fsn1.your-objectstorage.com
DGP_S3_REGION=fsn1
DGP_S3_PATH_STYLE=true
DGP_BE_AWS_ACCESS_KEY_ID=HETZNER_KEY
DGP_BE_AWS_SECRET_ACCESS_KEY=HETZNER_SECRET
DGP_TLS_ENABLED=true
DGP_TLS_CERT=/etc/ssl/certs/proxy.pem
DGP_TLS_KEY=/etc/ssl/private/proxy-key.pem
```

## Environment variable registry

This section lists the `DGP_*` variables that the server reads. The unit test `every_dgp_literal_in_src_is_registered` in `src/config/tests/general.rs` scans the source code and fails when the code reads a variable that neither the hand-written registry (`src/config/registry.rs`) nor the table of env-only settings (`src/config/tuning.rs`) lists. `deltaglider_proxy --show-env` prints both lists as one registry.

The server reads these variables when it starts, and again when an admin apply rebuilds the engine. A request never reads the environment itself: it uses the values of the running config. The environment of a running process does not change, so a changed variable takes effect only after a restart.

### Server / advanced variables

| Variable | Default | Description |
|----------|---------|-------------|
| `DGP_CONFIG` | auto | Path to the YAML config file (`.yaml` / `.yml`) |
| `DGP_LISTEN_ADDR` | `0.0.0.0:9000` | HTTP listen address |
| `DGP_PUBLIC_URL` | not set | Public base URL of the proxy (`advanced.public_url`). The OAuth callback URL uses it and ignores the request headers |
| `DGP_LOG_LEVEL` | `deltaglider_proxy=info,tower_http=info` | Tracing filter (overridden by `RUST_LOG`) |
| `DGP_LOG_FORMAT` | `text` | Stdout log format: `text` or `json` (one JSON object per line) |
| `DGP_LOG_RING_SIZE` | `2000` | In-memory operational-log ring capacity (admin Logs viewer); at most `100000` |
| `DGP_LOG_RING_LEVEL` | `info` | Minimum severity captured into the log ring/stream |
| `DGP_AUDIT_RING_SIZE` | `500` | Capacity of each of the two in-memory audit rings, `record` and `traffic` (admin Audit log viewer); at most `100000` |
| `DGP_BLOCKING_THREADS` | 512 | Max tokio blocking threads |
| `DGP_SHUTDOWN_TIMEOUT_SECS` | 10 | How long, in seconds, the proxy waits for work on its blocking threads when it stops. When the proxy gets SIGTERM, it first stops accepting connections and waits for the running requests (up to 10 seconds). Then it waits, at the same time and for up to 15 seconds in total, for the backend writes of clients that have already left and for a running maintenance job to stop. A second SIGTERM or Ctrl-C ends this wait at once. After that, the proxy writes the queued events (up to 10 seconds). Only after these steps does the process wait for blocking work, for example an xdelta3 run, which can take up to two hours. After this many seconds the process exits and the operating system ends any child xdelta3 process, because the pipes to it close. The longest stop is the sum of the steps: 10 + 15 + 10 + 10 = 45 seconds with the default, so a stop takes up to 45 seconds. Set `terminationGracePeriodSeconds` in Kubernetes to more than that sum, because the Kubernetes default of 30 seconds is shorter; the Helm chart uses 60. The minimum is 1 |
| `DGP_REQUEST_TIMEOUT_SECS` | 300 | How long, in seconds, a request may run before the proxy ends it with `504`. A large upload body, an encode or decode, and a transfer to or from the backend do not count, because they end when they stall (`DGP_RESPONSE_STALL_SECS`). |
| `DGP_READY_TIMEOUT_SECS` | 3 | Per-attempt backend timeout for the direct `/_/ready` probe. The proxy sends that probe only when the health loop has no recent result for a backend (see the admin API reference). |
| `DGP_READY_RETRIES` | 2 | Extra attempts of the direct `/_/ready` backend probe before reporting not-ready (short backoff) |
| `DGP_READY_CACHE_TTL_SECS` | 0 | Last-known-good window for `/_/ready`, in seconds. `0` keeps the strict behaviour: the `ListBuckets` probe must succeed or the node reports not-ready. When you set a value above zero and the list fails, the proxy first tries a much cheaper `HeadBucket` reachability check, and then accepts a backend request that succeeded within this many seconds. A storage provider that throttles `ListBuckets` therefore does not pull a node out of rotation while that node is still serving reads and writes. |
| `DGP_MAX_CONCURRENT_REQUESTS` | 1024 | The most S3 API requests that the proxy serves at the same time. A request that finds every slot taken waits for one, up to the request deadline |
| `DGP_HEADER_READ_TIMEOUT_SECS` | 30 | The number of seconds that a client has to send the head of each request (the request line and the headers). The proxy closes a connection whose head does not arrive in that time. The same limit closes an HTTP/1.1 keep-alive connection that sends no new request for that long, and an HTTP/2 connection that has not sent any request for that long. A value of `0` counts as `1`. The proxy reads it only at startup. See [Connection limits](rate-limits.md#connection-limits) |
| `DGP_H2_IDLE_TIMEOUT_SECS` | 120 | The number of seconds that an HTTP/2 connection that has already received a response with a status below 400 stays open while it has no request in flight. The proxy closes the connection after that time. Keep the value longer than the time for which a reverse proxy keeps an idle connection to the proxy (Traefik keeps it for 90 seconds by default), so that the proxy does not close a connection at the moment the reverse proxy sends a request on it. A connection that has received no such response (it sent no request, or only requests that the proxy refused) is closed after `DGP_HEADER_READ_TIMEOUT_SECS` instead. A value of `0` counts as `1`. The proxy reads it only at startup. See [Connection limits](rate-limits.md#connection-limits) |
| `DGP_MAX_CONNECTIONS` | 4 × `DGP_MAX_CONCURRENT_REQUESTS`, at least 4096 | The most client connections that the proxy keeps open at the same time. The proxy closes a connection above this cap at once, before the TLS handshake, and counts it in `deltaglider_connections_refused_total`. A value of `0` counts as `1`. The proxy reads it only at startup |
| `DGP_MAX_CONNECTIONS_PER_IP` | A quarter of `DGP_MAX_CONNECTIONS`, at least 1 | The most client connections that the proxy keeps open at the same time from one TCP peer address. The proxy closes a connection above this cap at once, before the TLS handshake, and counts it in `deltaglider_connections_refused_total`. An IPv6 peer counts by its /64 network. A peer in `DGP_TRUSTED_PROXY_CIDRS` is not counted. Behind a reverse proxy, set `DGP_TRUSTED_PROXY_CIDRS` to the proxy, or raise this value: otherwise every client counts as the proxy's address, and the proxy closes the connections above the cap (the reverse proxy answers `502`). A value of `0` counts as `1`. The proxy reads it only at startup |
| `DGP_BACKEND_SHARE_PERCENT` | 75 | With more than one storage backend: the most of the request slots (`DGP_MAX_CONCURRENT_REQUESTS`), and of the spool budget (`DGP_SPOOL_MAX_BYTES`), that the requests to one backend can hold, from 1 to 100. A request to a backend whose share of the slots is full gets `503 SlowDown` at once, and S3 clients retry it. A request that needs spool space while its backend's share of the spool is full waits for that backend's own spool space. A request that already holds spool space (the parts of a multipart upload, the source of a copy) does not wait; when what it holds together with what it needs is more than the share, no retry helps, and it gets `400 EntityTooLarge` with a text that names this variable. The other backends keep the rest, so one slow backend cannot stall them. `100` turns the shares off |
| `DGP_SPOOL_READ_SHARE_PERCENT` | 25 | The share of one principal (an access key, or all anonymous requests) of the read cap (`DGP_SPOOL_READ_MAX_PERCENT` of `DGP_SPOOL_MAX_BYTES`), from 1 to 100. Only a live response stream counts, not a file that waits in the range-spool cache. A read is admitted when the principal stays within its share, or when all principals together stay within the rest of the read cap (75 % of it with the default, so a principal that is alone can use 75 % of the read cap), or when nobody holds any read space (so one huge file can run on an idle proxy). The proxy asks this before a download that must make a new spool file reserves, downloads or decodes anything. A read that is not admitted gets `503 SlowDown` at once, without a wait. The writes of other principals are not counted. `100` turns the shares off; the read cap stays |
| `DGP_SPOOL_READ_MAX_PERCENT` | 75 | The most of the spool budget (`DGP_SPOOL_MAX_BYTES`) that all reads together can hold, from 1 to 100. Writes always keep the rest, 25 % with the default, however many large downloads run. An upload that needs more than that part can get a retryable `503 SlowDown` while reads hold their cap. `max_object_size: auto` does not take this part into account (see [Auto-sized limits](#auto-sized-limits)). One read on an idle proxy can be larger than the cap. `100` turns the cap off |
| `DGP_RESPONSE_STALL_SECS` | 60 | The length in seconds of one window in which a body that holds spool space must move at its minimum rate, from 1. This covers a response body (a GET of a delta object whose reconstruction is a spool file, also a small delta against a large reference) and a request body above the spool threshold (a PutObject, an UploadPart or a form upload). A body that does not move at that rate in a whole window ends and gives its spool space back, unless the body has ended. A request body that ends this way gets `400 RequestTimeout`. The minimum per window is 64 KiB, and more for a large file (see `DGP_RESPONSE_MAX_HOLD_SECS`). Time that the proxy spends to wait for the backend or the codec does not count against the client |
| `DGP_RESPONSE_MAX_HOLD_SECS` | 21600 | The time in seconds in which a body that holds spool space (a response body, or a request body above the spool threshold) is released whatever its client does, from 1 (6 hours by default). In each stall window the client must move at least the smaller of the held bytes and the bytes that the response sends, times the window length, divided by this value, and at least 64 KiB. With the defaults the minimum is 48.5 KiB per second for a 1 GiB file and 1.2 MiB per second for a 25 GiB file |
| `DGP_MAX_MULTIPART_UPLOADS` | 1000 | Concurrent multipart upload cap |
| `DGP_MULTIPART_PRINCIPAL_SHARE_PERCENT` | 25 | The share of one principal of the multipart upload cap and of the multipart part bytes, from 1 to 100. A principal alone can use the rest too (75 % by default). A request past that gets `503 SlowDown` that names the caller's own limit, unless one upload alone is past what one principal can ever hold: then it is `400 EntityTooLarge`, which a client must not retry. `100` turns it off |
| `DGP_DEBUG_HEADERS` | false | Expose fingerprinting headers |
| `DGP_CORS_PERMISSIVE` | false | Enable permissive CORS (dev only) |
| `DGP_METRICS_EXPOSE_VERSION` | false | Put the exact build version in the `version` label of `deltaglider_build_info` on the unauthenticated `/_/metrics` endpoint. Off by default so that anonymous callers cannot fingerprint the deployment; the version stays available through the authenticated admin API |
| `DGP_METRICS_BEARER_TOKEN` | unset | When set, `/_/metrics` answers only to `Authorization: Bearer <token>` (the Prometheus `authorization:` scrape setting) or to an admin session. Unset keeps the scrape endpoint public. See [Monitor with Prometheus](../how-to/monitor-with-prometheus.md) |
| `DGP_USAGE_CACHE_TTL_SECS` | 300 | Age, in seconds, after which the quota check of a bucket that a scan did not reconcile starts a new scan of the bucket. The check starts at most one scan per bucket per minute, or per this time when it is shorter. With `0`, the check starts a scan, at most one per second, until a scan reconciles the counter ([Quota scans](jobs.md#quota-scans)) |
| `DGP_RELAY_FOREIGN_MIN_AGE_SECS` | 3600 | Minimum age, in seconds, before startup removes a multipart relay directory that another process left behind. The proxy removes such a directory only when the process that made it is no longer running, so the uploads of another live proxy on the same host are never removed. The relay directories are in `DGP_SPOOL_DIR`; startup also sweeps the relay directory of earlier releases in the system temp dir |

### Delta engine variables

| Variable | Default | Description |
|----------|---------|-------------|
| `DGP_MAX_DELTA_RATIO` | 0.75 | Keep delta only if `delta/original < ratio` |
| `DGP_MAX_OBJECT_SIZE` | `auto` | Largest object that a client can upload (the request body limit), and the largest object that the proxy delta-encodes: a number of bytes, or `auto` (the lowest of the bounds that the page names; 37.5 % of the spool budget with the defaults); see [`max_object_size`](#max_object_size) |
| `DGP_CACHE_MB` | 100 | Reference cache size in MB |
| `DGP_SPOOL_DIR` | `<system temp>/dgp-spool` | Directory for every scratch file of the proxy: upload bodies larger than `DGP_SPOOL_THRESHOLD_BYTES`, the delta codec's files, the multipart relay parts, and the temporary files of encrypted uploads. Put it on a real disk that can hold `DGP_SPOOL_MAX_BYTES`, not on a tmpfs or a Kubernetes `emptyDir` without a size limit. The codec files and the relay parts hold plaintext, also for buckets that encrypt, so keep this directory on a local disk that no backup copies and no other host mounts. The proxy creates the directory with mode `0700`. It sets an existing directory that only its group can write to to `0700`, and it does not start when another user owns the directory or when all users can write to it |
| `DGP_SPOOL_MAX_BYTES` | `auto` | Byte budget for all the files in `DGP_SPOOL_DIR`: `auto`, a percent such as `40%`, or a number of bytes. See [Auto-sized limits](#auto-sized-limits) for the rule of `auto`. Concurrent uploads larger than `DGP_SPOOL_THRESHOLD_BYTES` each hold their size here (twice their size for a bucket that the proxy encrypts) until they are stored, so size it for the large uploads that arrive at the same time. An upload whose declared size is larger than this budget gets `400 EntityTooLarge`, and the text names this variable; in a bucket that the proxy encrypts, the body and its encrypted copy must fit together. The completion of a multipart upload in such a bucket needs its relay parts and the encrypted copy together, and gets the same answer when they can never fit. A request that needs spool space while it holds none waits for it (up to `DGP_SPOOL_ACQUIRE_TIMEOUT_SECS`), before the proxy reads its body; this wait counts toward the 300-second request timeout. A request that already holds spool space, or that holds a lock, does not wait: it fails with `503 SlowDown`, and S3 clients retry it. Every multipart upload holds its parts here until it completes; see `DGP_SPOOL_RELAY_UPLOAD_MAX_BYTES` and `DGP_MAX_TOTAL_MULTIPART_BYTES`. With more than one storage backend, the requests to one backend can hold at most `DGP_BACKEND_SHARE_PERCENT` of the budget |
| `DGP_RANGE_SPOOL_TTL_SECS` | 60 | Seconds that a verified reconstruction of a large delta object stays in the spool for more range reads of it; see [`range_spool_ttl_secs`](#range_spool_ttl_secs). `0` turns it off |
| `DGP_REFERENCE_CACHE_MAX_BYTES` | 16 references of the largest size, at most the delta ceiling (8 GiB with `max_object_size` of 512 MiB) | Spool space of the verified reference files that the proxy keeps across requests and restarts, so that a delta GET does not read its reference from the backend again. `0` keeps none. See [Auto-sized limits](#auto-sized-limits) |
| `DGP_SPOOL_RELAY_UPLOAD_MAX_BYTES` | half of the effective spool budget (15 GiB when 60 GiB are free) | The most spool space that one multipart upload can hold, which makes it the largest multipart object that the proxy accepts. The proxy stages every client multipart upload itself: each part goes from the request straight to a file in `DGP_SPOOL_DIR` (the relay), and no part is held in memory. Each part counts the spool space that it reserves (whole MiB, at least 1 MiB), from its admission on. A part that would take one upload past this limit fails with `400 EntityTooLarge`, and the error message names this variable and the limit. So with an effective spool budget of 30 GiB, a multipart object larger than 15 GiB is refused. The message also says whether the limit is auto-derived, and from what. Only the copies that replication and lifecycle make use the backend's own multipart upload, and they use no spool space. Set `0` to remove the per-upload limit; then only `DGP_SPOOL_MAX_BYTES` and `DGP_MAX_TOTAL_MULTIPART_BYTES` apply, and one large upload can use the whole budget, so the requests of other clients that need spool space fail with `503 SlowDown` until it completes. The largest object is also limited by `max_object_size`, and one part by S3's limit of 5 GiB |
| `DGP_METADATA_CACHE_MB` | 50 | `FileMetadata` cache size in MB (0 to disable) |
| `DGP_FILTERED_LIST_MAX_ENGINE_PAGES` | 50 | Backend requests that one filtered LIST request may send before it returns a truncated page with a sealed continuation token (see `filtered_list_max_engine_pages`) |
| `DGP_LIST_SIZE_CACHE_MB` | 32 | Listing-size cache in MB: the original size and ETag of stored deltas, for listings |
| `DGP_LISTING_FACTS_GC` | true | On an S3 backend, every six hours each instance reads part of each bucket's listing-facts namespace (`.dg/facts/`) and deletes the entries whose object is gone or was overwritten. An entry younger than one hour is never deleted. Set `false` to turn this off, for example to save the requests on a large bucket |
| `DGP_CODEC_CONCURRENCY` | `num_cpus * 4` (min 16) | Max concurrent xdelta3 subprocesses |
| `DGP_CODEC_TIMEOUT_SECS` | 60 | Per-subprocess timeout |
| `DGP_CODEC_STALL_SECS` | 30 | Streaming codec: the proxy stops an xdelta3 process that makes no progress for this many seconds |
| `DGP_CODEC_ABSOLUTE_SECS` | 0 (off) | Streaming codec: the longest time one operation may take, in seconds, even while it makes progress. With the default, only the stall rule (`DGP_CODEC_STALL_SECS`) ends an operation, so a large object that makes steady progress is never cut. Set a number to add a hard ceiling |
| `DGP_SPOOL_ACQUIRE_TIMEOUT_SECS` | 120 | How long, in seconds, a request that needs spool space (a large PUT or POST, a copy, a delta GET) waits for spool budget before it fails with `503 SlowDown` |
| `DGP_DISK_MONITOR_INTERVAL_SECS` | 30 | How often, in seconds, the proxy measures the free space of the spool directory, of the root of every filesystem backend and of the data directory. At least 1. See [Disk watermarks](capacity-planning.md#disk-watermarks) |
| `DGP_DISK_LOW_PERCENT` | 15 | Disk level low starts when the free space of a disk is below this percent of the disk, or below twice the largest spool reservation of one upload, whichever is more, and never above `DGP_DISK_LOW_MAX_BYTES`. The range is 1 to 50 |
| `DGP_DISK_HIGH_PERCENT` | 10 | Disk level high starts when the free space is below this percent of the disk, or below the largest spool reservation of one upload, whichever is more, and never above `DGP_DISK_HIGH_MAX_BYTES`. At this level the proxy refuses new spool reservations with `503 ServiceUnavailable` and the header `x-deltaglider-reason: uploads-paused`. The range is 1 to 50 |
| `DGP_DISK_CRITICAL_PERCENT` | 5 | Disk level critical starts when the free space is below this percent of the disk, or below 1 GiB (at most twice this percent of the disk, so that a disk smaller than 10 GiB is not always at this level), whichever is more, and never above `DGP_DISK_CRITICAL_MAX_BYTES`. At this level the proxy also refuses the writes that store bytes into the buckets of a filesystem backend on that disk (deletes and reads still work). The range is 1 to 50 |
| `DGP_DISK_RECOVER_POINTS` | 2 | A disk level ends when the free space is this many percentage points of the disk above the entry threshold of the level, and the level then falls by one step at each measure. The range is 1 to 50 |
| `DGP_DISK_LOW_MAX_BYTES` | 53687091200 (50 GiB) | The most free space, in bytes, at which disk level low starts, whatever `DGP_DISK_LOW_PERCENT` says. 5% of a 10 TiB volume is 512 GiB, which is no reason to warn. `0` turns level low off |
| `DGP_DISK_HIGH_MAX_BYTES` | 26843545600 (25 GiB) | The most free space at which disk level high starts. `0` turns level high off, and then the free space of the disk never makes the spool refuse a new upload |
| `DGP_DISK_CRITICAL_MAX_BYTES` | 10737418240 (10 GiB) | The most free space at which disk level critical starts. `0` turns level critical off, and then no write to a filesystem backend is refused for want of space |
| `DGP_DISK_MEASURE_TIMEOUT_SECS` | 5 | Seconds that the monitor waits for the free space of one directory. A hung network mount keeps the last level of its role, and the proxy logs one warning for it. At least 1 |
| `DGP_SPOOL_THRESHOLD_BYTES` | 16 MiB (`16777216`), or `max_object_size` when that is smaller | A delta GET of an object larger than this reconstructs the object to a spool file and streams the file, instead of reconstructing it in memory. The delta of such an object is also read into a spool file before the decode. A delta-eligible upload larger than this is encoded from a spool file, and a delta that it keeps is written from that file. A `reference.bin` larger than this is never held in memory: a GET of an object stored as a reference reads it into a spool file and checks its SHA-256 before the first byte is sent, and a smaller upload or GET in the same folder reads it as a file too. An upload body larger than this is read into a spool file, and a smaller one into memory while `DGP_INGEST_MEMORY_MAX_BYTES` has room for it. Objects of this size or smaller use the in-memory path |
| `DGP_INGEST_MEMORY_MAX_BYTES` | 1073741824 (1 GiB) | The most memory that the proxy uses for upload bodies at once. The proxy reads a body that is at most `DGP_SPOOL_THRESHOLD_BYTES` into memory when this budget has room for the length that the request declares, and it gives that room back when the request ends. When the budget is full, the proxy writes the body to a file in `DGP_SPOOL_DIR` instead, so the upload still succeeds and only costs a disk write. A body larger than `DGP_SPOOL_THRESHOLD_BYTES` always goes to the spool. The proxy reads this variable once at startup; a config reload does not change it. `0` sends every body to the spool. The metrics `deltaglider_ingest_memory_bytes` and `deltaglider_ingest_bodies_total` show how the budget is used |
| `DGP_MPU_DELTA_RECONSTRUCT_MAX_BYTES` | auto | The largest multipart upload for which CompleteMultipartUpload tries a delta. This value decides only whether the proxy tries a delta. It does not decide how much memory an upload uses, because every part is a relay file in the spool. When an upload completes, the proxy joins its relay files into one spool file and delta-encodes that file as a stream, so memory does not grow with the size of the object. The join needs spool space of twice the size of the object for a short time: the relay files and the joined file. When other requests use the spool, or the spool budget cannot hold the joined file beside the parts, the proxy stores the object whole and sets `x-amz-meta-dg-passthrough-reason` to `delta-unavailable`. An upload larger than this value, or one that tries no delta, is stored from its parts without a delta, and its object records the reason in `x-amz-meta-dg-passthrough-reason`. Unset (the default) or the word `auto` means auto: the multipart delta ceiling, which is a quarter of the spool budget, and at most 4 GiB. The value `0` means that no multipart upload tries a delta. A number sets the limit. The effective value and its source are in `limits.mpu_reconstruct_max`. Keep an explicit value below `max_object_size` and below `DGP_SPOOL_RELAY_UPLOAD_MAX_BYTES`, because a delta needs the whole upload in the spool |

### Storage variables

| Variable | Default | Description |
|----------|---------|-------------|
| `DGP_DATA_DIR` | `./data` | Filesystem backend data directory |
| `DGP_S3_ENDPOINT` | — | S3 endpoint (activates S3 backend when set) |
| `DGP_S3_REGION` | `us-east-1` | AWS region |
| `DGP_S3_PATH_STYLE` | true | Use path-style URLs (MinIO/LocalStack) |
| `DGP_BE_AWS_ACCESS_KEY_ID` | — | Backend S3 access key |
| `DGP_BE_AWS_SECRET_ACCESS_KEY` | — | Backend S3 secret key |
| `DGP_MAX_PASSTHROUGH_OBJECT_SIZE` | auto | Largest passthrough (non-delta) object that the proxy stores from a spool file or a streaming copy: replication, lifecycle transitions, bucket migrations, and copies. A client upload is limited first by `DGP_MAX_OBJECT_SIZE`. A number of bytes sets the limit. `auto` (the default) uses the higher of 64 GiB and the effective `max_object_size`, so the limit is never below what the proxy stores. The effective value and its source are in `limits.max_passthrough` |
| `DGP_S3_CONNECT_TIMEOUT_SECS` | 10 | Backend S3 connect timeout |
| `DGP_BACKEND_REQUEST_TIMEOUT_SECS` | 30 | Deadline for one S3-backend request that carries no large body (HEAD, GET until the first byte, LIST, DELETE), including the SDK's retries. When a backend does not answer in time, the client gets `503 ServiceUnavailable` naming the backend, and the proxy probes the backend at once. The health probe waits this long too. Only when that probe cannot connect, or the backend refuses the credentials, does the proxy mark the backend unhealthy, so that the next requests to its buckets get the 503 at once. An upload (PutObject, UploadPart) gets this deadline plus one second for each MiB of its body, because its duration grows with the object size. Server-side copies are not capped by this value. `0` turns the deadline off |
| `DGP_BACKEND_SLOW_REQUEST_SECS` | 5 | An S3 request that takes this many seconds or more, including the SDK's retries, logs one WARN line `slow backend request`. An upload (PutObject, UploadPart) gets one more second for each MiB of its body, because its duration grows with the object size. The line names the backend, the S3 operation, the bucket, and the object key or the listing prefix, and it gives the total time, the number of attempts, the time before the first attempt was sent, and the final HTTP status. The requests of the storage backends and the requests to the coordination bucket are timed. `0` turns the log off. See [Metrics](metrics.md#backend-request-timing) |
| `DGP_BOOT_PLAINTEXT_CHECK` | true | At startup, in the background, check each bucket that encrypts with a proxy key and has no open conversion window: list the whole bucket and send a HEAD request for each stored form of each object and for each baseline (only the first 100 objects when the proxy recorded that the bucket encrypts). When the read rule refuses one of them because it is not encrypted, the proxy logs a warning that names the bucket and the object, and the request that converts the bucket. A bucket that holds plaintext only, and that the proxy never encrypted, starts its conversion here. `false` turns the check off, for example when the start must send no requests to the backends |
| `DGP_BOOT_CREATE_DECLARED_BUCKETS` | true | At startup, create every bucket declared under `storage.buckets` that its backend does not have: a directory on a filesystem backend, or a `CreateBucket` (after a `HeadBucket`) on an S3 backend. A failure is a warning, not fatal. `false` turns this off for every backend |
| `DGP_BACKEND_HEALTH_INTERVAL_SECS` | 30 | How often the proxy probes every storage backend, healthy or not. A backend that hangs or goes down turns unhealthy within one interval even with no traffic, and an unhealthy backend reopens when a probe succeeds. `/_/ready` answers from these results while they are younger than twice the interval. `0` turns the loop off; `DGP_BOOT_BACKEND_PROBE=off` also turns it off |
| `DGP_S3_READ_TIMEOUT_SECS` | 60 | Backend S3 read timeout: the longest time from the start of a request to its response headers, so the time that the request body needs to leave counts. A PutObject or UploadPart that the proxy sends carries its own, longer limits (its deadline, or one hour), and the stalled-stream protection ends a body that does not move |
| `DGP_S3_OPERATION_ATTEMPT_TIMEOUT_SECS` | 300 | Per-attempt backend S3 operation timeout |
| `DGP_S3_COMPLETE_TIMEOUT_SECS` | 900 | How long one attempt of a backend CompleteMultipartUpload (an object above 5 GiB, the Complete of a server-side copy) waits for its answer; the backend joins the parts before it answers. The SDK sends at most 3 attempts, so the worst case is 3 times this value (45 minutes by default), during which the object lock, the request slots and the spool stay held |
| `DGP_S3_STALL_GRACE_SECS` | 20 | Backend S3 no-progress stall grace |
| `DGP_PARITY_HEAD_CONCURRENCY` | 15 | Concurrent HEADs during a replication Verify (parity) audit on an S3 backend; raise to speed up a large audit, lower to be gentler on a throttling backend (clamped to 1 to 64) |
| `DGP_PARITY_MAX_OBJECTS` | 1000000 | Max objects a Verify audit scans across both sides before it caps and reports a partial ("scan capped") result. It is a safety ceiling against a runaway scan (about 500k objects per side). Raise it for larger mirrors (minimum 1000) |
| `DGP_BOOT_BACKEND_PROBE` | enforce | Boot-time backend health gate: `enforce` probes the connectivity and credentials of every configured backend at startup, and refuses to start when all of them fail; `warn` probes and logs but never exits; `off` skips probing. Unhealthy backends' buckets answer 503 until recovery (every backend is re-probed every `DGP_BACKEND_HEALTH_INTERVAL_SECS`) |
| `DGP_BACKEND_LIST_COOLDOWN_SECS` | 30 | After a backend fails a bucket listing, skip it for this long before it probes the backend again. This way, one dead backend does not add a connect timeout to every `ListBuckets`. Meanwhile an S3 `ListBuckets` still lists the buckets that the backend held at its last successful listing, and the admin bucket list shows them flagged unavailable |
| `DGP_BACKEND_LIST_TIMEOUT_SECS` | 5 | Per-backend timeout for a single bucket-listing request. It bounds the wait for a hung (not refusing) backend |
| `DGP_BACKEND_LIST_FRESH_SECS` | 5 | The browser sends `ListBuckets` and the origins lookup back to back. The proxy serves a bucket listing that it fetched this recently without probing upstream again, so the two requests become one upstream request per backend. A bucket create or delete through the proxy invalidates the listing immediately. `0` disables it |

### Replication / streaming copy variables

These variables tune the streaming multipart copy of large objects (replication and lifecycle transitions). The defaults suit most deployments. Raise the concurrency only when the backend and the network have headroom.

| Variable | Default | Description |
|----------|---------|-------------|
| `DGP_STREAM_COPY_THRESHOLD` | 64 MiB | Object size at/above which a passthrough copy streams via multipart (floored at 1) |
| `DGP_MULTIPART_PART_SIZE` | 64 MiB | Part size for the streaming copy (clamped to the 5 MiB S3 minimum) |
| `DGP_UPLOAD_CONCURRENCY` | 4 | In-flight parts per streaming object. Overrides `storage.replication.upload_concurrency` (1 to 16). It is also the value for every other streaming copy: event-driven replication, lifecycle transitions, bucket migrations and admin copies |
| `DGP_REPLICATION_TRANSFERS` | 4 | Concurrent objects per replication run. Overrides `storage.replication.transfers` (1 to 64) |

### Authentication variables

| Variable | Default | Description |
|----------|---------|-------------|
| `DGP_AUTHENTICATION` | — | `"none"` for open access; absent = auto-detect |
| `DGP_ACCESS_KEY_ID` | — | Proxy SigV4 access key |
| `DGP_SECRET_ACCESS_KEY` | — | Proxy SigV4 secret key |
| `DGP_BOOTSTRAP_PASSWORD_HASH` | auto | Bcrypt hash |
| `DGP_CONFIG_DB_KEY` | key file | Encryption key of the IAM config DB, at least 32 characters; required and identical on every instance when `config_sync_bucket` is set |
| `DGP_CONFIG_DB_KEY_PREVIOUS` | — | The previous config DB key during a key rotation; a DB or synced copy that opens only with it is re-encrypted with `DGP_CONFIG_DB_KEY`. Remove it after the rotation |
| `DGP_BOOTSTRAP_PASSWORD` | — | Plaintext password for admin CLI only |

### Security variables

| Variable | Default | Description |
|----------|---------|-------------|
| `DGP_TRUST_PROXY_HEADERS` | false | Trust `X-Forwarded-For` / `X-Real-IP` from the `DGP_TRUSTED_PROXY_CIDRS` networks for the client address |
| `DGP_TRUSTED_PROXY_CIDRS` | unset | Comma-separated networks of trusted reverse proxies. Only a connection from these networks can name the client in `X-Forwarded-For`. Required when `DGP_TRUST_PROXY_HEADERS=true` |
| `DGP_IAM_SERVE_UNCONFIRMED` | false | With a `config_sync_bucket`: serve IAM users from the local IAM database before one sync confirmed it. Off by default, so the S3 API answers `503` to IAM users until a pull or an upload ends well, because a peer may have removed a user since the last run. Set it to `true` for a single instance that must restart while the sync bucket is down |
| `DGP_OUTBOUND_USE_SYSTEM_PROXY` | false | Send webhook, Slack and OIDC requests through the system proxy (`HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`). The proxy then resolves the target name itself, so the address check of the target cannot run; only the check of the URL text applies. Use it only where an egress proxy is the sole way out |
| `DGP_SESSION_TTL_HOURS` | 4 | Admin session lifetime |
| `DGP_CONFIG_ENV_ALLOWLIST` | — | Comma-separated names (a trailing `*` matches a prefix) that an admin apply, import, restore or section PUT may resolve as `${env:NAME}` from the server environment, as the whole value of one of three fields only: the `secret_access_key` of an S3 backend, and the encryption `key` and `legacy_key`. No read path returns these fields in clear, and the proxy never sends them to an address that an admin sets. Every other `${env:NAME}` in a request is accepted only at the place where the boot config file has the same text, and that place stays frozen (see [the admin API reference](admin-api.md)). A `DGP_*` name never matches a `*` pattern (list it exactly), and a `DGP_*` name that contains `BOOTSTRAP_`, `ENCRYPTION_KEY`, `SECRET`, `DB_KEY`, `PASSWORD` or `TOKEN` never matches |
| `DGP_CLOCK_SKEW_SECONDS` | 900 | SigV4 clock skew tolerance |
| `DGP_REPLAY_WINDOW_SECS` | 2 × clock skew (1800) | SigV4 replay detection window for mutating requests (0 disables) |
| `DGP_SECURE_COOKIES` | auto | `Secure` flag on session cookies: `true` always, `false` never; unset = when the listener serves TLS or a trusted `X-Forwarded-Proto: https` arrives |
| `DGP_RATE_LIMIT_MAX_ATTEMPTS` | 100 | Max auth failures before lockout |
| `DGP_RATE_LIMIT_WINDOW_SECS` | 300 | A failure count ends after this many seconds with no failure (at least 30) |
| `DGP_RATE_LIMIT_LOCKOUT_SECS` | 600 | Lockout duration |
| `DGP_RATE_LIMIT_ACCOUNT_MAX_ATTEMPTS` | 10 | Failed logins for one account, from any IP address, before that account locks |
| `DGP_RATE_LIMIT_ACCOUNT_WINDOW_SECS` | 3600 | The per-account count of failed logins ends after this many seconds with no failure (at least 30) |
| `DGP_RATE_LIMIT_ACCOUNT_LOCKOUT_SECS` | 3600 | Per-account lockout duration |

### TLS / config sync / encryption at rest / misc variables

| Variable | Default | Description |
|----------|---------|-------------|
| `DGP_TLS_ENABLED` | false | Enable HTTPS |
| `DGP_TLS_CERT` | auto self-signed | PEM cert path |
| `DGP_TLS_KEY` | auto self-signed | PEM key path |
| `DGP_CONFIG_SYNC_BUCKET` | — | S3 bucket for encrypted-DB multi-instance sync |
| `DGP_CONFIG_SYNC_KEY` | `.deltaglider/config.db` | Object key of the synced config DB inside the sync bucket (`advanced.config_sync_object_key`) |
| `DGP_REFERENCE_LOCK_TTL_SECS` | 120 | Lifetime of the cross-instance `reference.bin` lock, when config sync is on |
| `DGP_ENCRYPTION_WITNESS_POLL_SECS` | 30 | How often each instance compares its per-bucket encryption with the encryption that the instances share in the sync bucket. A verdict holds two intervals; then the witnessed buckets refuse writes until a check succeeds. See [How to run multiple instances](../how-to/run-multiple-instances.md#8-keep-the-encryption-of-each-bucket-the-same-on-every-instance) |
| `DGP_REFERENCE_LOCK_ACQUIRE_TIMEOUT_SECS` | 30 | How long a PUT waits for the cross-instance reference lock before it fails |
| `DGP_NODE_ID` | `HOSTNAME`, else generated | Stable node label for coordination leases. When `DGP_NODE_ID` is unset, the proxy uses the `HOSTNAME` variable. When that is unset too, the proxy generates an id and saves it in the `node-id` file next to the config database. A restarted instance takes back its own live lease at once only when the `boot-id` file next to the config database names the process that wrote the lease, so two live instances with one node id never take a lease from each other |
| `DGP_BUCKET_USAGE_FLUSH_SECS` | 10 | How often the per-bucket usage counters are written to the jobs database (`deltaglider_jobs.db`), in seconds |
| `DGP_ENCRYPTION_KEY` | — | The AES-256 key (64 hex characters) of the backend named `default`. Other backends use `DGP_BACKEND_<NAME>_ENCRYPTION_KEY`. |
| `DGP_SSE_KMS_KEY_ID` | — | The SSE-KMS key ARN or alias of the backend named `default`. Other backends use `DGP_BACKEND_<NAME>_SSE_KMS_KEY_ID`. |

### Consumed only by tests / build

| Variable | Consumer |
|----------|----------|
| `DGP_BUILD_TIME` | `build.rs` (compile-time timestamp) |
| `DGP_BUCKET` | historical comment in tests; no longer read |
