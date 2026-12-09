# Consolidation release plan

Status: proposal, 2026-12-09. Baseline: v2.3.3 + `main` at `d234e127`.
Scope: one release with no new headline feature. The release unifies mechanisms and removes features.
Method: source read only. No build and no test ran for this plan. Line counts are `wc -l` on production code (before the first test module). Savings are estimates.

Fixed constraints, not touched: the xdelta3 CLI subprocess codec, s3s as the only S3 implementation, YAML as the only config format, client transparency of delta compression.

## 1. Verdict

1. **One job spine.** Replication, lifecycle, the four one-off jobs, Verify and three scans are one concept: a run that walks objects. Today they are five implementations. One run record, one status set, one control path, one lease, one walk driver. About 5,000 Rust lines and 800 TypeScript lines go away. The lifecycle and maintenance double-run under round-robin goes away too.
2. **One bucket census.** Five mechanisms answer "how large is this bucket". One durable totals store and one scan job replace them. About 1,500 Rust lines, one database file, one state directory and 8 endpoints go away.
3. **One write admission.** Nine gate kinds are checked by hand on 19 write paths. One `admit` call returns a permit that the engine requires. 13 source guards become compile errors.
4. **One object selector and one event destination list.** Replication, lifecycle, Slack and the delete job select objects in four ways. Webhook and Slack delivery are one feature with two configurations.
5. **One config surface.** One YAML shape, one backend list, two write granularities instead of three, one table for the 98 env-only settings.
6. **One claim primitive.** `S3Lease` and `S3ReferenceLock` are one TTL-owned CAS object written twice.

Cuts, ranked: the `s3` CLI family (about 7,200 source lines, a second writer outside the write lock), the flat YAML shape, the singleton backend, field-level `PUT /config`, the synchronous bulk copy/move/delete endpoints, the dead admission predicate `config_flag`, six compatibility aliases.

Total estimate: about 17,500 lines out of 323,773 in `src/` (about 5%), about 3,100 lines of tests and guards, about 1,950 lines out of 99,285 in the UI (about 2%). The larger gain is in concepts: 5 status vocabularies become 1, 19 jobs DB tables become 11, 3 backend declarations become 1, 2 YAML shapes become 1.

## 2. Feature map today

| Group | Operator-facing feature | Mechanism |
|---|---|---|
| S3 surface | Object, list, copy, multipart, form POST | s3s adapter, `engine/`, `ingest.rs`, `multipart.rs` |
| Storage | Backends (filesystem, S3), routing | 3 declarations: `storage.s3:` shorthand, `storage.backend` singleton, `storage.backends[]` |
| Storage | Delta compression | `engine/store.rs`, xdelta3, `file_router.rs` |
| Storage | Encryption (4 modes, backend and bucket level), conversion | `storage/encrypting/`, `coordination/atomicity.rs`, re-encrypt job |
| Storage | Quota | `object_helpers.rs::quota_used` reads the usage counter, else `UsageScanner` |
| Access | Bootstrap credentials, IAM users and groups, OIDC, mapping rules | config DB, `iam/`, declarative reconciler |
| Access | Public prefixes | `bucket_policy.rs`, synthesized admission blocks |
| Access | Admission chain | `admission/` (own glob use, own predicates) |
| Rules | Replication (scheduled and event-driven), Verify | `replication/` (walk, worker, event consumer, parity) |
| Rules | Lifecycle (delete, transition, retain-newest), preview | `lifecycle/` (planner, worker, scheduler, in-memory stop) |
| One-off jobs | Re-encrypt, migrate, backfill metadata, bulk delete | `maintenance/` (`paged_phase`, per-kind modules) |
| Request loops | Bulk copy, bulk move, synchronous bulk delete | `api/admin/objects.rs` (not jobs) |
| Scans | Bucket scan, delta efficiency, prefix usage, legacy-key usage, savings | 5 separate state machines and caches |
| Events | Webhook delivery, Slack delivery, event-driven replication | one outbox, three consumption models, one global `format` |
| Config | YAML (sectioned and flat), env vars, admin API (field, section, document) | `config/`, `config_sections.rs`, 130 registry entries |
| HA | IAM sync, replication lease, reference lock | `config_db_sync.rs`, `coordination/` |
| CLI | `config`, `admission trace`; `s3 cp/sync/rm/ls/stats/verify/migrate/purge` | `src/cli/` (8,261 lines; 1,023 are `config.rs`) |
| Kubernetes | Operator, Helm chart | `operator/` (2,479 lines) |

Product reading:

- **Rules and one-offs.** The operator learns "rule", "run", "one-off job", "Verify", "scan" and "bulk operation". The first three are already one page (`jobs-runs-and-rules.md`, done). Verify, the scans and bulk copy/move are the same thing with other names and other pages.
- **Usage, savings, scan, stats.** The operator sees four numbers for one bucket, from four sources, with four ages. This is one feature seen four times.
- **Webhook and Slack.** One outbox, one dispatcher, but a global switch makes them exclusive. A raw webhook receives every event with no filter. This is one feature with a missing parameter.
- **`s3` CLI.** The reference page tells the operator not to use the write verbs next to a running proxy. Every how-to uses `aws s3` against the proxy. The memory note `python-cli-deprecated` says the proxy is the only writer. The CLI contradicts that rule.
- **Backend declarations.** Three ways to say "my data is here". The operator must learn which one counts (`effective_backends`, `coordination_backend`).

## 3. Shared abstractions

### 3.1 One job spine

**Problem.** `admin-ui-taxonomy.md` §4 calls this "three copies of one machine". Step 1 (store helpers) and step 5 (migrate as a job) are done. The decider-trait step is done for maintenance only. What remains duplicated:

| Mechanism | Copies | Where |
|---|---|---|
| Rule state table | 2 with the same columns | `src/config_db/jobs_db.rs:462-679` (`replication_state`, `lifecycle_state`) |
| Run history table | 3 | `replication_run_history`, `lifecycle_run_history`, `maintenance_jobs` |
| Failure ring | 4 | `replication_failures`, `replication_object_failures`, `lifecycle_failures`, `maintenance_failures` |
| Lease columns | 4 | `replication_state`, `lifecycle_state`, `maintenance_jobs`, `replication_parity` |
| Store wrappers | 3 files, 3,176 lines | `replication/state_store.rs` (1,503, 57 functions), `lifecycle/state_store.rs` (668), `maintenance/store.rs` (1,005). Pairs such as `replication_try_acquire_lease` (`:409`) and `lifecycle_try_acquire_lease` (`:312`) differ in one table name. |
| Status vocabulary | 5 | normalized after the fact in `src/api/admin/jobs.rs:75-95` |
| Action dispatch | 12-arm match | `jobs.rs:1129-1217` |
| Run list | 3 queries merged by hand | `src/api/admin/job_runs.rs:248,280,325` |
| Stop | 3 mechanisms | replication: DB `cancelling` + 1 s tick (`replication/worker/driver.rs:783`); lifecycle: memory only (`lifecycle/live.rs`); maintenance: DB `cancelling`, no pause |
| Paged loop | 5 hand-written + 1 shared | shared: `maintenance/paged.rs::paged_phase`. By hand: `lifecycle/worker.rs:640,1056`, `maintenance/delete.rs:309`, `maintenance/worker.rs:1045`, `replication/parity.rs:1414` |
| Cross-instance lease | replication only | `coordination/lease.rs:44` (`LeaseSubsystem { Replication }`) |
| Background work outside the spine | 5 | Verify (own table, lease, status, routes), `api/admin/bucket_scan.rs` (805; own state machine, SSE, disk JSON), `api/admin/delta_efficiency.rs` (1,030; its doc says "Mirrors UsageScanner"), legacy-key scan (`api/admin/backends.rs:922-1185`), bulk copy/move loops (`api/admin/objects.rs:615,714,1024`) |

**Abstraction.**

```
jobs DB schema v2
  job_rules    (kind, name, paused, next_due_at, lifetime counters)          PK (kind, name)
  job_runs     (id, kind, rule NULL, origin, scope JSON, params JSON, status, phase,
                counters JSON, cursor, cursor_scope, lease_owner, lease_expires_at,
                started_at, finished_at, note)
  job_failures (run_id, object_key, error, at)                               ring per run

enum RunStatus { Queued, Running, Paused, Cancelling, Cancelled, Deferred, Completed, Failed }

trait JobKind {
    const KIND: &'static str;
    fn capabilities() -> Caps;                 // pause, preview, run-now, cancel
    async fn run(&self, ctx: &mut RunCtx) -> Result<Outcome, Stop>;
}

struct RunCtx   { run: RunHandle, control: Control, lease: LeaseKeeper, gate: &WriteGate }
enum   Stop     { Paused, Cancelled, LeaseLost, ShuttingDown, Deferred(Why), Failed(String) }
```

- `Stop` is today's `PhaseStop` plus `Paused` and `Deferred`. Every kind gets pause and resume from the cursor for free.
- `paged_phase` + `PageStep` (`maintenance/paged.rs:221`) becomes the default driver `ObjectWalk`. Lifecycle, the delete job and the purge loop move onto it.
- The replication `WalkMachine` (`replication/walk.rs:588`) stays. A two-sided directory walk is a different algorithm. It writes the same run record and reads the same `Control`.
- `LeaseSubsystem` becomes the job kind. Every kind takes its lease through `CoordinationLease`. `LocalLease` reads `job_runs`; `S3Lease` is unchanged.
- One `JobStore` replaces the three store files. Kind-specific data lives in `params` and `counters` JSON, as `maintenance_jobs.params` does today.

**Features it absorbs.** Replication runs, lifecycle runs, re-encrypt, migrate, backfill, bulk delete, Verify (kind `verify`), bucket scan and delta efficiency (kind `scan`, see 3.2), legacy-key scan, bulk copy and bulk move (kinds `copy`, `move`).

**Operator sees.**

- UI: the Jobs page lists Verify runs, scans and copy/move runs. Every run has the same Pause, Resume, Cancel buttons where the kind allows them. The Verify tab stays on the rule drawer but reads a run.
- Config: `advanced.jobs` holds `lease_ttl`, `heartbeat_interval`, `max_failures_retained`, `tick_interval`. `storage.replication.{lease_ttl, heartbeat_interval, max_failures_retained, tick_interval}` and `storage.lifecycle.{tick_interval, max_failures_retained}` are removed (load error that names the new field).
- API: `POST /jobs {kind, scope, params}` starts every one-off. `POST /jobs/reencrypt`, `/jobs/backfill-metadata`, `/buckets/:b/migrate`, `/objects/delete-jobs`, `/jobs/:id/verify`, `/jobs/:id/verify/cancel`, `/diagnostics/scan/*`, `/diagnostics/delta-efficiency/scan` are removed. `GET /jobs/runs` is one query.
- HA: lifecycle, maintenance and Verify no longer run twice behind a round-robin load balancer when a coordination bucket exists.

**Deleted (estimate).**

| Area | Today | After | Removed |
|---|---|---|---|
| Three store files | 3,176 | 1,500 | 1,676 (53%) |
| `api/admin/{jobs, job_runs, replication, lifecycle, maintenance}.rs` | 3,778 | 2,300 | 1,480 (39%) |
| Lifecycle loop, `live.rs`, scheduler pair | 2,952 | 2,300 | 650 |
| Parity state machine and lease | 2,213 | 1,700 | 500 |
| `bucket_scan.rs` + `delta_efficiency.rs` state machines | 1,835 | 1,200 | 635 |
| UI `jobsView.ts`, `VerifyTab.tsx`, `adminApi/jobs.ts` | 3,314 | 2,500 | 800 |

Concepts removed: 4 status vocabularies, 3 lease wrapper sets, 2 stop mechanisms, 8 tables (11 become 3), 9 endpoints.

**Risks.**

- Jobs DB schema v2 replaces the run tables. Run history and cursors of the old tables are lost. A replication walk restarts (idempotent, wasteful). See open decision 2.
- A rule that is paused today must stay paused after the upgrade. The schema step must copy `paused` and `next_due_at`.
- A migrate that is between `flip` and `cleanup` at upgrade time cannot resume from a dropped row. Boot must refuse while an active one-off exists.
- An S3 lease per lifecycle rule and per one-off adds requests to the coordination bucket (2 per free hold, 1 per heartbeat).
- The replication event consumer and the walk share one lease today. That contract must stay.

**Verified by.**

- The existing job integration tests (`maintenance_*`, `replication_*`, `lifecycle_*`) run unchanged against the new store. They are the contract.
- One table test per `JobKind`: capability matrix vs the routes that the API accepts.
- Source guard: no `job_runs` / `job_rules` SQL outside `JobStore` (extends `node_local_sql_never_runs_on_the_config_db`).
- Source guard: no production loop calls `Pager` directly outside the two drivers.
- A model proptest for `RunStatus` transitions (the pattern of `lock_protocol_model_tests`).

### 3.2 One bucket census

**Problem.** Five producers answer one question.

| Producer | Storage | Freshness | Path |
|---|---|---|---|
| Usage counter | own SQLite file `deltaglider_usage.db` | live | `src/bucket_usage.rs` (928) |
| Prefix scanner | memory, 300 s, LRU 1000 | scan | `src/usage_scanner.rs` (662) |
| Savings | moka, 300 s; an S3 PUT or DELETE does not invalidate it | scan | `src/api/admin/savings.rs` (651), `scan_totals :476` |
| Bucket scan | `.deltaglider_scans/<bucket>.json` | manual | `src/api/admin/bucket_scan.rs` (805) |
| Stats | 10 s cache | counter | `src/api/handlers/status.rs:19` |

- `quota_used` (`api/handlers/object_helpers.rs:504-518`) reads two of them and takes the larger value.
- `AnalyticsSection` (661) and `BucketScanCard` (407) show the same `useBucketScans` data on one page.
- The counter has its own file "because the config DB is synced". The jobs DB is node-local now. The reason is gone.

**Abstraction.**

```
jobs DB
  census        (bucket PK, objects, logical_bytes, stored_bytes, scanned_at, scan_run_id)
  census_prefix (bucket, prefix, objects, logical_bytes, stored_bytes, scanned_at)

trait Census {
    fn record(&self, bucket, delta: Totals);            // engine choke point, as today
    fn bucket(&self, bucket) -> Measured<Totals>;       // Measured = Exact | Unscanned
    fn prefix(&self, bucket, prefix) -> Option<Aged<Totals>>;
}
```

- The live feed is the existing engine choke point `record_commit` / `record_delete` (`engine/usage.rs:104,157,169`). The `WriteWindow` rule stays.
- One job kind `scan` (3.1) fills both tables. Its params select what it collects: totals, per-prefix totals, delta efficiency.
- Savings, stats, quota and the dashboard read `Census`. No reader owns a cache.

**Features it absorbs.** Usage counter, prefix usage, savings panel, bucket scan, `/_/stats`, quota measurement, delta-efficiency scan trigger.

**Operator sees.**

- UI: one "Storage and savings" card per bucket, with one age and one Rescan button. `BucketScanCard` merges into `AnalyticsSection`.
- API: `GET /usage` (all buckets), `GET /usage/{bucket}?prefix=`, `POST /jobs {kind: scan}`. Removed: `/usage/scan`, `/usage/buckets`, `/usage/refresh`, `/deltaspace/savings`, `/diagnostics/scan/{status,start,stop,stream}` + DELETE. `/_/stats` stays (the license check cites it).
- Disk: `deltaglider_usage.db` and `.deltaglider_scans/` go away. The first boot starts one scan per bucket.

**Deleted (estimate).** About 3,300 lines become about 1,800 (45% smaller). UI: about 600 lines. Concepts: 4 caches, 1 database file, 1 directory, 8 endpoints, `usage-scan-version`.

**Risks.**

- The jobs DB does not open on a config-DB key mismatch. The usage file opens always. Quota must have a defined answer in that state (pick: `Unscanned` = quota not enforced, as today before the first scan). See open decision 4.
- Counter writes move onto the jobs DB mutex. The counter batches today (`pending` map + flush). The batch must stay.
- A lost WAL commit can drop the last counter flush. The next scan repairs it. The quota must tolerate that drift (it does today for a missing scan mark).

**Verified by.** The existing guards `every_counter_change_of_the_engine_is_recorded_in_a_window` and `the_engine_locks_hold_the_write_window` stay. New source guard: `scan_totals` has one caller. `quota_test` and the `usage_scanner` window tests run unchanged.

### 3.3 One write admission

**Problem.** Nine gate kinds (maintenance, reserved bucket, backend health, atomic-write block, `replication_target_only`, disk level, spool level, quota, request slots) guard 19 write paths. No single entry point exists.

- Client path: `check_client_store_allowed` (`object_helpers.rs:406`), `check_verified_request_q` (`maintenance/gate.rs:926`, from `api/s3s_hooks.rs:158`), `store_client_write` (`:86`), quota at `api/body_ingest.rs:250`.
- Admin bulk path: three checks listed by hand (`api/admin/objects.rs:536,587,604`, called at `:629-635`, `:1038-1052`, `:1285-1290`). Source reading shows no backend-health check there (not verified at runtime).
- Background path: `admit_buckets` (`gate.rs:658`) returns the `Admitted` proof and `WriteRefusal`.
- 13 source guards exist only to check that a call site calls a gate (for example `background_writers_are_admitted` `gate.rs:1565`, `every_storing_verb_asks_the_store_gate_and_no_delete_does` `engine/disk_gate_tests.rs:390`, `client_entry_points_use_the_client_write_gate` `src/guards/auth.rs`).
- `MaintenanceGate` is the general bucket write gate. The name hides that.

**Abstraction.**

```
enum Writer { Client, Admin, Background(JobKind) }

impl WriteGate {                       // today: MaintenanceGate
    async fn admit(&self, w: Writer, targets: &[(Bucket, WriteKind)])
        -> Result<Admitted, WriteRefusal>;
}
// engine.store*, engine.delete*, transfer::copy_* take `&Admitted`
```

- `admit` runs every gate in one fixed order. The pure decision is `fn verdict(facts, writer, kind) -> Result<(), WriteRefusal>`, tested as a table.
- `Admitted` is the proof that exists today for background writers. The engine entry points require it. A write path without a permit does not compile.
- Quota stays where the body length is known, but as a method of the permit (`permit.reserve_bytes(n)`).
- Request slots stay in the `request_slots` middleware. They are a transport limit, not a bucket rule.

**Features it absorbs.** Maintenance gate, disk watermarks, read-only encrypted buckets, target-only buckets, backend health gating, quota.

**Operator sees.** One refusal vocabulary: every refused write names one reason from one list, in the S3 error message and in the admin error. Admin bulk writes obey backend health. No config change.

**Deleted (estimate).** About 500 production lines (three composers, the `reject_if_*` trio). About 1,200 lines of guards: 13 call-site guards become the type signature. The matrix of 9 × 19 becomes one function.

**Risks.**

- The gate order changes for some paths. A request can get another error code than before (for example 403 target-only before 503 maintenance). The order must be decided once and listed in the CHANGELOG.
- The engine signature change touches every writer (`transfer.rs`, the three workers, the s3s adapter, tests). It is wide and mechanical. It runs alone (phase P5b).
- The slice API `engine.store(&[u8])` in tests needs a test-only permit constructor (`#[cfg(test)]`).

**Verified by.** A truth-table test and a proptest for `verdict`. The compiler replaces the call-site guards. One remaining source guard: `Admitted` has one constructor outside tests.

### 3.4 One object selector and one event destination list

**Problem.**

- `src/glob_filter.rs:1-62` is THE filter for replication, lifecycle and Slack. `src/slack_format.rs:35-50` (`should_notify`) re-implements exclude-wins with raw `GlobSet::is_match`. `resolve_channels` (`:68`) builds the route globsets for every event (`:90`).
- Direct `globset::Glob` use outside the module: `admission/mod.rs:176`, `admission/spec.rs`, `config_sections.rs:2529,2538`, `cli/filter.rs:17` (other semantics).
- Four copies of "is this a user object": `replication/planner.rs:230`, `lifecycle/planner.rs:425`, `replication/event_consumer.rs:177`, `cli/stats.rs:288`. They do not agree (`.deltaglider/` vs `.dg`).
- `ReplicationEndpoint` and `LifecycleDestination` are two structs with the same fields (`config_sections.rs`).
- Both rule kinds default `exclude_globs` to `[".deltaglider/**"]` (`config_sections.rs:936,1360`). That namespace belongs to the removed Python tool. The proxy namespace is `.dg`, and a listing hides it already.
- Event delivery: `format` is global (`event_delivery.rs:158-170`). Raw mode sends every event to every webhook with no filter. Slack mode has filters and routes. `webhook_url` and `webhook_urls` are two fields for one list. Slack settings are flat `slack_*` fields. `SlackRoute` (`config_sections.rs:1085`) is a third selector shape. `EventDeliveryConfig` has 24 fields.
- UI: `RuleFilterFields.tsx` (440) + `useFilterPreview` serve replication and lifecycle. `SlackConnectorCard.tsx` (999) carries its own `GlobRowsField` (`:550`) and a client-side routing preview (`:757`).

**Abstraction.**

```
struct ObjectSelector { bucket: String, prefix: String, include: Vec<String>, exclude: Vec<String> }
struct CompiledSelector;   // compile once at config load
impl CompiledSelector { fn verdict(&self, bucket: &str, key: &str) -> Verdict }

listing_facts::is_user_object_key(key)        // the one predicate, next to is_own_file

advanced.event_delivery.destinations:
  - name: ops-webhook
    type: webhook            # webhook | slack
    url: https://…
    headers: { … }
    events: [created, deleted]
    select: { bucket: releases, include: ["**/*.tar"] }
  - name: releases-channel
    type: slack
    channel: "#releases"
    select: { bucket: releases }
```

- Replication and lifecycle keep their YAML field names. The Rust type behind them becomes `ObjectSelector` (serde flatten). See open decision 3.
- A Slack route becomes a destination of type `slack` with its own selector. Webhook and Slack destinations can exist together.
- The delete job scope gains the selector for free (prefix + globs).
- Admission keeps its own match model. It shares only `glob_filter::compile`.

**Features it absorbs.** Replication filters, lifecycle filters, Slack notification filter, Slack routes, webhook targets, delete-job scope, the "Which objects" preview.

**Operator sees.**

- Config: `advanced.event_delivery.{format, webhook_url, webhook_urls, slack_*, slack_routes}` are removed. `destinations[]` replaces them. The default `exclude_globs` becomes empty.
- UI: one selector editor with one server-side preview (`POST /jobs/filter-preview`) in the rule drawer and in the destination editor. The Slack card loses its own glob rows and its client-side preview.

**Deleted (estimate).** Rust: about 700 lines (filter copies, global format switch, route resolution, 14 config fields, `legacy_id`). UI: about 350 lines. Concepts: 1 global mode, 2 selector shapes, 3 predicates.

**Risks.**

- The event YAML break affects every deployment that delivers events. The load error must print the new shape for the old fields.
- A webhook endpoint id changes if it derives from the position in the old list. Deliveries in flight then repeat. The destination `name` becomes the id; pending `event_deliveries` rows of old ids are dropped at the jobs DB v2 step.
- The empty default exclude changes nothing for a bucket without `.deltaglider/` keys. A bucket with such keys starts to replicate them. CHANGELOG entry.

**Verified by.** One proptest: `CompiledSelector::verdict` equals the old replication, lifecycle and Slack decisions on generated keys (run before the old code is deleted, then dropped). Source guard: `globset::` appears only in `glob_filter.rs`. Source guard: one definition of `is_user_object_key`.

### 3.5 One config surface

**Problem.**

- Two YAML shapes load: sectioned and flat (`src/config/mod.rs:1252-1284` `classify_shape`, `:1412-1432`, `FLAT_ROOT_KEYS` `config_sections.rs:1639`). `docs/product/reference/configuration.md:37,126,143` documents two locations per field. `config-model.md` kept the flat shape for compatibility. The no-legacy rule is newer than that decision.
- Three backend declarations: shorthand `storage.s3:` / `storage.filesystem:` (`config_sections.rs:1405-1478`), singleton `storage.backend` + `storage.backend_encryption` (`:239-252`, "Default (legacy) single backend"), and `storage.backends[]`. 99 production sites in 23 files branch on `backends.is_empty()`, `backend_encryption` or `cfg.backend`. `effective_backends()` (`config/mod.rs:2341`) and `coordination_backend()` (`:2256`) apply different rules to the singleton.
- Three admin write granularities: field (`api/admin/config/field_level.rs:673`, 997 lines, `ConfigUpdateRequest` with 17 fields), section, document. The field endpoint has one UI caller (`BackendsPanel.tsx:860`, `max_delta_ratio`).
- 130 `ENV_VAR_REGISTRY` entries: 32 YAML-bound, 47 in `RuntimeTuning` (`config/tuning.rs:395-502`), 51 parsed at their owner (`startup.rs`, `storage/s3/client.rs`, `rate_limiter.rs`, `multipart.rs`, `session.rs`, `audit.rs`, …). Parse site, registry line and docs line are three hand-written places. `DGP_UPLOAD_CONCURRENCY` is read twice.
- `BackendsPanel.tsx`, `BucketEncryptionGroup.tsx` and `BucketsPanel.tsx` carry their own validate/apply code next to `useSectionEditor` (6 panels).

**Abstraction.**

- **One shape.** Only the sectioned document loads. A flat root field is a load error that names the section.
- **One backend list.** In memory there is only `backends: Vec<NamedBackend>` + `default_backend`. The shorthand stays as a pure YAML expansion to one backend named `default`. The singleton fields are removed from `Config`.
- **Two write granularities.** Section PUT and document apply. The field endpoint and `compute_tainted_fields` are removed. `BackendsPanel` uses `useSectionEditor`.
- **One tunables table.** One declaration per env-only setting produces the parse, the `RuntimeTuning` field, the registry entry and the docs row:

```
tunables! {
    SPOOL_ACQUIRE_TIMEOUT_SECS: u64 = 30, restart, "How long a write waits for spool space";
    …
}
```

This is `config-model.md` step 4 (env scalar table) applied to the remaining 98 entries. The request path already reads only `RuntimeTuning`.

**Features it absorbs.** Backend configuration, config import/export, env overrides, the "from env" badge.

**Operator sees.** One location per field in the docs. One way to declare a backend beside the shorthand. The reference page of env vars comes from the table. A config with flat fields or with `storage.backend` fails to load with a message that gives the replacement.

**Deleted (estimate).** Flat shape: 300. Singleton backend: 600 and 99 branch sites. Field endpoint: 450. Tunables: 300 (51 hand parsers). UI: 200. Concepts: 1 YAML shape, 2 backend declarations, 1 write granularity.

**Risks.**

- Every deployment with a flat file or `storage.backend` must edit its YAML before the upgrade. `config lint` of the new binary must print the full converted document on such a file. The operator CRD and the Helm chart write sectioned YAML already (operator preflight reads sectioned fields).
- The singleton has a special role as coordination backend (`config/mod.rs:2256`). The rule after the change: `config_sync_bucket` lives on `default_backend`. A deployment that relied on the singleton beside named backends moves one field.
- Storage identity of the singleton backend (lock object names, encryption `key_id` `fp-<hex>`, conversion marker AD) must not change when it becomes the backend named `default`. This needs a test before any code moves.

**Verified by.** `prod_shape_tests` and `prod_shape_matrix_test` (the fixture is sectioned with named backends). A new fixture pair: shorthand document and its expanded form give the same `Config` and the same storage identities. Source guard: `FLAT_ROOT_KEYS` and `backend_encryption` do not exist. Source guard: `env_parse` appears only in the tunables module and the YAML-bound table.

### 3.6 One claim primitive

**Problem.** `coordination/s3_lease.rs` (540) and `coordination/reference_lock.rs` (643) implement one thing: a JSON object with an owner and a TTL, created with `If-None-Match`, renewed and released with `If-Match`, expiry read from the server clock. The bodies differ in one field (`boot_id`). `read_lease` (`s3_lease.rs:278-315`) and `read_lock_unbounded` (`reference_lock.rs:380-412`) are the same 35 lines. The two `release` bodies are the same 30 lines. Both use `coordination/cas.rs` and `server_clock.rs` already.

**Abstraction.**

```
struct Claim { store: CasStore, key: String, owner: Owner, ttl: Duration }
impl Claim {
    async fn try_take(&self) -> Result<Held, Taken>;     // create or steal after TTL
    async fn renew(&self, held: &mut Held) -> Result<(), Lost>;
    async fn release(self, held: Held);
}
```

`S3Lease` = `Claim` under `_dgp/leases/<kind>/<name>.json` with `boot_id` reclaim. `S3ReferenceLock` = `Claim` under `_dgp/locks/reference/<hash>.json` with a wait loop and a fence. The policies stay separate; the protocol is one.

**Features it absorbs.** Replication lease, reference lock, and (through 3.1) the lifecycle, maintenance and Verify leases.

**Operator sees.** Nothing. Object names and bodies stay as they are (a body without `boot_id` already reads as corrupt for a lease; that rule stays per namespace).

**Deleted (estimate).** About 430 lines of 1,183 (36%).

**Risks.** This is the correctness core of the HA contract. A mixed-version cluster must read the same bodies during a rolling upgrade, so the wire format does not change.

**Verified by.** `lock_protocol_model_tests` runs against `Claim` for both namespaces. The MinIO lease and lock integration tests run unchanged.

## 4. Features to unify, simplify or remove

| Feature | Proposal | User impact | Breaking |
|---|---|---|---|
| `deltaglider_proxy s3 cp/sync/rm/migrate/purge/ls/stats/verify` (`src/cli/`, about 7,200 lines + 1,934 test lines) | Remove. Use an S3 client against the proxy. | Scripts that call these verbs stop. Direct backend access without a running proxy is gone. | Yes |
| Flat YAML shape | Remove | Flat files fail to load; `config lint` prints the sectioned form | Yes |
| `storage.backend` + `storage.backend_encryption` | Remove; shorthand or `backends[]` | One YAML edit | Yes |
| Field-level `PUT /_/api/admin/config` | Remove; section PUT | API scripts change the route | Yes |
| `POST /objects/delete` (synchronous; no UI caller) | Remove; delete job | API scripts use the job route | Yes |
| `POST /objects/copy`, `/objects/move` (request loops) | Job kinds `copy`, `move` | File browser shows progress in Jobs; a closed tab no longer stops the work | Yes (API) |
| Verify (parity) | Job kind `verify` | Verify runs appear in Jobs | Yes (API routes) |
| Bucket scan, delta-efficiency scan, legacy-key scan | Job kind `scan` | One Rescan button, one age | Yes (API routes) |
| Usage, savings, stats, scan results | One census | One number per bucket | Yes (API routes) |
| `event_delivery.format`, `webhook_url`, `webhook_urls`, `slack_*`, `slack_routes` | `destinations[]` | One YAML rewrite; webhooks gain filters | Yes |
| `storage.replication.{lease_ttl, heartbeat_interval, tick_interval, max_failures_retained}`, `storage.lifecycle.{tick_interval, max_failures_retained}` | Move to `advanced.jobs` | One YAML edit | Yes |
| Admission `config_flag` (`admission/evaluator.rs:262-264`: every predicate fails) | Remove | A block that used it never matched | Yes (load error) |
| Admission `source_ip` | Remove; `source_ip_list` with one entry | One YAML edit | Yes |
| Lifecycle action name `archive` (alias of `transition`, `config_sections.rs:795-850`) | Remove | One YAML edit | Yes |
| `--set-admin-password` (alias, `main.rs:65`) | Remove | Use `--set-bootstrap-password` | Yes |
| Default `exclude_globs: [".deltaglider/**"]` | Empty default | None for buckets without such keys | Yes |
| Six version endpoints (`iam/version`, `ext-auth/version`, `usage-scan-version`, `jobs/parity-version`, `jobs/replication-event-version`, `jobs/replication-run-version`) | One `GET /_/api/admin/versions`; `replication-run-version` has no caller | Test harness only | Yes (API) |
| `legacy_relay_parent_dir` sweep (`multipart.rs:1921,2038`) | Remove | A relay directory of a release before 2.3 stays on disk until removed by hand | No |
| Legacy flat replication cursor (`replication/walk.rs:206-212`) | Remove with jobs DB v2 | One walk restart | No |
| Empty job-table shells in the config DB | Drop (schema v30) | Sync with 2.2.x peers ends | Yes |
| `MetadataCache::invalidate_prefix` (no production caller) | Remove | None | No |
| `dg-ref-key` alias | Keep until the Heal metadata job converted the production deltas (memory `dg-ref-key-alias`) | None | No |
| Lifecycle `transition` without source delete | Keep. It overlaps replication, but age-based copy is a different trigger. | None | No |
| Guards in `src/lib.rs` (5,267 lines, 99 tests) | Split into `src/guards/<area>.rs`; one helper for "pattern X appears only in files Y" | None | No |

## 5. Release plan

Every phase ends with a green local gate and a push to `main`. `main` stays releasable after each phase. The release is cut after the last phase. All YAML breaks land behind load errors that name the replacement, so a half-done release is still coherent.

| Phase | Content | Depends on | Size | Main files |
|---|---|---|---|---|
| P0a | Split `src/lib.rs` guards into `src/guards/<area>.rs` (mechanical move) | — | S | `src/lib.rs`, `src/guards/` |
| P0b | Small cuts: `config_flag`, `source_ip`, `archive`, `--set-admin-password`, `invalidate_prefix`, relay sweep, synchronous `POST /objects/delete`, version endpoints merge | P0a | S | `admission/`, `main.rs`, `multipart.rs`, `api/admin/objects.rs`, `tests/common/` |
| P1 | `s3` CLI cut, docs `reference/cli.md` | P0a | S | `src/cli/`, `tests/cli_s3_*.rs`, `main.rs`, guard tables |
| P2a | Config: flat shape removed, one backend list, field endpoint removed, `BackendsPanel` on `useSectionEditor` | P0a | M | `src/config/`, `config_sections.rs`, `api/admin/config/`, UI backends panels |
| P2b | Config: tunables table | P2a | M | `src/config/tuning.rs`, the 51 parse sites |
| P3 | Object selector + event destinations | P2a (same file `config_sections.rs`) | M | `glob_filter.rs`, `slack_format.rs`, `event_delivery.rs`, planners, UI rule fields and Slack card |
| P4 | Claim primitive | P0a | S | `src/coordination/` |
| P5a | One `admit` for client and admin writers; rename to `WriteGate` | P0b | M | `maintenance/gate.rs`, `object_helpers.rs`, `api/admin/objects.rs`, `s3s_hooks.rs` |
| P6a | Jobs DB schema v2, `JobStore`, `RunStatus`; stores and API read the new tables | P0a | L | `config_db/jobs_db.rs`, `config_db/job_store.rs`, the three store files, `api/admin/jobs*.rs` |
| P6b | `JobKind`, `RunCtx`, `Control`; one stop path; leases for every kind | P6a, P4 | M | workers, schedulers, `lifecycle/live.rs`, `coordination/lease.rs` |
| P6c | `ObjectWalk` driver; lifecycle, delete job and purge move onto it | P6b | M | `maintenance/paged.rs`, `lifecycle/worker.rs`, `maintenance/delete.rs` |
| P6d | New kinds: `verify`, `scan`, `copy`, `move`; `POST /jobs`; UI Jobs page | P6c, P5a | L | `replication/parity.rs`, `api/admin/{bucket_scan, delta_efficiency, objects}.rs`, UI jobs |
| P7 | Census | P6d | M | `bucket_usage.rs`, `usage_scanner.rs`, `api/admin/savings.rs`, `engine/usage.rs`, UI analytics |
| P5b | Engine requires `Admitted`; call-site guards deleted | P6d, P7 | M (wide) | `engine/`, `transfer.rs`, all writers |
| P8 | Config DB schema v30, docs pass (`docs/product`), CHANGELOG break list, release | all | S | `config_db/`, docs |

Parallel lanes (separate agents, separate file sets):

| Lane | Sequence |
|---|---|
| A: config | P2a → P2b → P3 |
| B: jobs | P4 → P6a → P6b → P6c → P6d → P7 |
| C: gates | P5a, then waits for lane B, then P5b alone |
| D: cuts | P0b, P1 |

- P0a runs first and alone. It removes the one file that every phase edits.
- Lanes A, B and D do not share files after P0a. Lane C shares `api/admin/objects.rs` with P0b (run P0b first) and with P6d (P5a lands before P6d).
- P5b touches every writer. It runs with no other lane active.
- The host runs two heavy cargo jobs at once. Two lanes build at a time; the others wait.
- Each phase that deletes a duplicate first lands the shared code with a differential test (old vs new on generated input), then deletes the old code in the same phase.

## 6. Looked at and rejected

| Candidate | Reason |
|---|---|
| Generic cache trait for the about 25 caches | Index types, lifetimes and invalidation differ. A trait shares a name, not code. |
| Forwarding macro for `StorageBackend` wrappers | Measured and rejected in `storage-backend-split.md`. |
| Encryption modes and conversion restructure | Shipped recently, correctness-critical, little duplication. |
| `SectionedConfig` as the in-memory model; one field-table macro | `config-model.md` rejected options A and B. |
| One `ConfigView` in an `ArcSwap` | Rejected in `rust-audit-followup.md` A3. |
| IAM resource grammar on `glob_filter` | The AWS IAM grammar is a standard that clients know. |
| One storage model for the three outbox consumption modes | Claim rows, delivery rows and a cursor serve different retry rules. High risk, small gain. |
| Helm chart merged into the operator | Different users. The operator is 2,479 lines. |
| One loop for the four probe loops (atomicity, CAS, health, witness) | The verdict types differ. Only the delay function is shared, and it is shared already. |
| Registry for the about 17 periodic tasks | They share `spawn_supervised` and `spawn_periodic` already. |
| Migrate copy and verify on the replication walk and parity | Large possible gain (about 800 lines), but the flip depends on exact proofs (`Flushed`, `Durable`). Later release, after the spine. |
| One "object facts" table for `lifecycle_scan_cache` and `replication_parity_objects` | The index mapping is not verified. Later. |
| Rename `IamState::Legacy` | It is the real bootstrap mode (11 match sites). A rename only. |
| Pause merged into `enabled` | `enabled` is synced config. Pause is a node-local run control with a cursor. Two things. |
| Replication `WalkMachine` on `ObjectWalk` | A two-sided walk is another algorithm. Forcing it into the one-sided driver adds code. |
| Remove the `storage.s3:` shorthand | It is the first-run path of every tutorial. It costs one pure expansion. |

## 7. Open decisions for the owner

1. **Scope of the `s3` CLI cut.**
   A: remove every `s3` verb. B: keep read-only `ls`, `stats`, `verify` (keeps about 1,700 lines of engine factory and credential code). C: keep all.
   Pick: A. The proxy is the only reader and writer; `aws s3` covers the verbs; the admin UI covers stats.

2. **Database schema steps.**
   A: jobs DB v2 copies rule rows (`paused`, `next_due_at`, counters) in one SQL step, drops run history and cursors, and boot refuses while a one-off job is active; config DB v30 drops the empty shells in the same release. B: write a full migration of history and cursors. C: keep the old tables.
   Pick: A. A paused rule must stay paused; history is diagnostic data. Sync with 2.2.x peers ends.

3. **YAML breaks.**
   A: all in this release (flat shape, singleton backend, `destinations[]`, `advanced.jobs`), each as a load error that names the replacement; replication and lifecycle rule fields stay as they are. B: also move rule filters into a `select:` block. C: spread the breaks over two releases.
   Pick: A. One upgrade note. Rule files are the most hand-edited part; a rename there has cost and no gain.

4. **Home of the census.**
   A: tables in the jobs DB; quota is not enforced while the jobs DB is not open (key-mismatch recovery). B: keep `deltaglider_usage.db` as its own file and merge only the readers.
   Pick: A. One node-local database. The recovery state is an operator emergency; quota is not the concern then.

5. **Bulk copy and move as jobs.**
   A: job kinds; the file browser starts a job and shows its progress, as bulk delete does. B: keep the request loops.
   Pick: A. It removes the last write path that is not a job, and the work no longer depends on an open browser tab. The cost: a small copy of 3 files also goes through the queue.

## Evidence state

Verified by source read (file and line in this document): the job tables and store pairs, the status normalization, the stop mechanisms, the lease scope, the `paged_phase` call sites, the scan state machines, the five census producers and `quota_used`, the gate composers and the admin bulk checks, the filter copies, the event delivery global format, the admission dead predicate, the two YAML shapes, the three backend declarations, the single UI caller of the field endpoint, the env registry split, the CLI module set, the lease and lock duplication, the usage counter columns (`logical_bytes`, `stored_bytes`), `JOBS_SCHEMA_VERSION = 1`, and that the tutorials use the `aws` CLI.

Not verified: every runtime behaviour (nothing ran); all savings (estimates from line counts); the missing health gate on admin bulk writes (source reading only); guard counts (about ±4); whether S3 writes work at all in the key-mismatch recovery state; whether a webhook endpoint id depends on list position; storage identity stability of the singleton backend under a rename to `default`.
