# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Project

DeltaGlider Proxy — an S3-compatible proxy with transparent delta compression for versioned binary artifacts. Clients see a standard S3 API; the proxy silently deduplicates using xdelta3 against a per-prefix reference baseline.

## Build & Dev Commands

```bash
# Rust
cargo build --release
cargo fmt --all                # fix formatting
cargo clippy --locked --all-targets --all-features -- -D warnings

# Demo UI (must be built before cargo build — rust-embed embeds dist/)
cd demo/s3-browser/ui && npm ci && npm run build
npm run dev                    # dev server on :5173, proxies /api to :9001

# Tests
# Merge gate (see `.github/workflows/ci.yml`): `cargo test --lib`, curated
# integration batches, delta/memory, frontend lint/tsc/knip,
# vitest unit + component tests, E2E smoke — not a single `cargo test --all`.
cargo test --lib --locked
./scripts/check-integration-tests-in-ci.sh   # every tests/*.rs appears in ci.yml
cargo test --test all -- delta_test::        # one integration-test file (all live in tests/all.rs)
cargo test --test all -- delta_test::test_name  # single test
cargo test -- --nocapture                    # show println output

# Before a release or when touching integration tests, run the full matrix locally
# (needs MinIO on localhost:9000 — same as CI):
cargo test --all --locked

# Nightly CI also runs `test-all-nightly.yml` (`cargo test --all` default + s3s, coverage,
# supply-chain, tokio_unstable, the Playwright QA pass `scripts/qa-e2e.sh`). A red nightly
# opens (or comments on) ONE `nightly-failure` issue; the next green run closes it.

# Benchmarks (local/manual only — NOT in the CI merge gate, like coverage)
cargo bench --bench codec    # criterion harness for delta encode/decode hot paths (needs xdelta3)

# Docker (multi-stage: UI build → Rust build → slim runtime)
docker build -t deltaglider-proxy .
```

## Documentation (Diátaxis)

`docs/product/` follows Diátaxis strictly — every page is exactly ONE of: `tutorials/` (lessons, executed end-to-end before merge), `how-to/` (goal-named recipes), `reference/` (austere facts), `explanation/` (concepts). Manifest groups mirror the quadrants (Start here · 3× Guides · Reference · Concepts · Releases). The marketing site loads content by Vite glob over `docs/product/**/*.md` (`marketing/src/lib/docContent.ts`); the in-product viewer gets the same files from the binary (rust-embed of `docs/product/` in `src/demo.rs`, served session-gated at `GET /_/api/docs`, shaped by `demo/s3-browser/ui/src/docsBundle.ts`) — there is NO hand-maintained import list on either surface, and the markdown never enters the public JS bundle (`scripts/check-bundle-fingerprints.sh` fails the build if it does). Adding a doc = drop the .md + add its manifest entry; manifest.json must stay in parity with disk (CI: check-docs-registry.sh); `# validate` YAML blocks are linted. Running examples use ONE fixed cast (backends hetzner-fsn1/local-disk/aws-dr; buckets releases/db-archive/downloads; users ci-uploader/backup-bot/dana; group Engineering) — never invent new example names. Marketing 301s for old slugs live in marketing/astro.config.mjs REDIRECTS (sitemap filter derives from it). New docs: pick the quadrant first; mixed-type pages are a regression. Task pages (how-to and tutorial steps that change configuration) follow `docs/dev/writing-task-pages.md`: UI steps with annotated screenshots first, then "The same change in YAML", then Verify.

**Prose style (docs/product + user-facing READMEs — user-mandated):** write plain, fully-formed English. Say "requests", never "calls", for HTTP/S3 traffic. Complete sentences with articles and prepositions — no telegraphic/compressed phrasing, no noun piles. Explain the mechanism behind every claim before its consequence (e.g. "no other pod knows that this upload exists" before "so the request fails with `NoSuchUpload`"). One idea per sentence. Terseness stays right for code comments and chat replies, but not for documentation.

Frontend tests are vitest (`npm run test:all` = `vitest run`, in the CI Frontend Lint job). Two projects: `unit` runs `src/**/*.test.ts` in Node; `dom` runs `src/**/*.test.tsx` in jsdom for hooks and components. Helpers in `src/test/`: `renderWithQuery` / `renderHookWithQuery` (no-retry QueryClient), `mockFetch` (route-table `fetch` stub; an unmatched request fails the test — mock HTTP there, not `adminApi`), and a setup file with AntD layout shims. AntD animations are off in tests because jsdom never ends them.

CI merge gate (the jobs run in parallel; most wait only for `build-ui` or `build-bin`): `verify-integration-test-registry`, `fmt`, `clippy -D warnings` + `cargo doc` (`RUSTDOCFLAGS=-D warnings`), parallel test jobs (lib, curated integration + extended admin/IAM/replication, delta), `e2e-smoke` (open access AND bootstrap auth, Playwright `retries: 0`), frontend (`lint:strict` zero-warning ESLint incl. the UI rules, tsc, knip, `npm run test:all` = vitest), docs/schema. The Claude review workflow is advisory, not part of the gate. See `ci.yml` for the exact `--test` lists. RustSec (`cargo audit`) and `cargo deny` run in the nightly (`test-all-nightly.yml`) and in the release `verify-ci` job, not in the merge gate.

## Architecture

The S3 protocol surface is served by the **s3s** framework (the `s3s` crate),
NOT hand-rolled axum handlers. `api/s3_router.rs::build_s3_router(RouterDeps)` mounts
`s3_adapter_s3s::DeltaGliderS3Service` (impls `s3s::S3`, ~32 verb methods) as the
axum `fallback_service`. The legacy axum S3 handlers were retired; `s3s` is the
only S3 implementation. The admin API + demo UI stays axum, mounted under `/_/`.

```
HTTP request (axum Router; cross-cutting layers: TraceLayer, body limit, timeout, concurrency cap, CORS)
  → admission/middleware.rs  Pre-auth admission chain (deny / reject / allow-anonymous)
  → api/auth.rs              SigV4 + IAM authorization middleware (bootstrap or per-user IAM), runs before storage
  → HEAD-`/` + POST form-data interceptors (shapes s3s rejects: Cyberduck probe, browser PostObject → api/handlers/form_post.rs)
  → s3_adapter_s3s/          fallback_service: the `s3s::S3` adapter (mod.rs = one-line delegations to free fns in object/list/copy/
                             multipart/bucket.rs) — owns S3 parse/DTO/XML only; `From<S3Error> for s3s::S3Error` is the one error bridge.
                             No S3 request work is spawned (guard `request_work_is_never_spawned`): DeleteObjects runs inline and a Complete's store runs in the response body that the keepalive polls, so a dropped connection stops it; the `request_slots` middleware (`api/s3_router.rs`) holds the global and backend-share slots until a `LateBody` response ends.
                             Product logic lives below it: conditional writes + the per-key object write lock in
                             `engine/conditional.rs` (`store_conditional`, reached by PutObject, CopyObject, form POST via
                             `object_helpers::store_client_write`). EVERY object write takes that lock (client, multipart, admin
                             bulk, every `transfer.rs` copy, delete, backfill): the store methods ask for the
                             `ObjectWriteGuard` (only `lock_object_write` makes one; `store()`, delete and `copy_object_*` lock
                             themselves — not re-entrant). Lock order: object → deltaspace prefix → cross-instance reference
                             (source guards in conditional.rs). A client body is ingested BEFORE every lock (source guard
                             `client_writes_take_the_object_lock_after_the_body`). A passthrough write holds the object lock ONLY (P7.4: one
                             folder's passthrough PUTs run in parallel; the filesystem's `WriteDir::temp` re-creates a folder
                             a sibling DELETE pruned); delta writes keep the deltaspace lock (reference RMW),
                             filtered-LIST algebra in `iam/listing.rs`
                             (budget = `advanced.filtered_list_max_engine_pages`, default 50)
  → api/handlers/            Survivors after the s3s consolidation:
      mod.rs                 AppState (shared by s3s adapter + admin API), audit_log_s3, ensure_bucket_exists helpers
      object_helpers.rs      Shared quota gate + per-object event-outbox enqueue (called by s3s adapter & form_post)
      form_post.rs           Browser multipart/form-data PostObject upload (s3s doesn't model this shape): streamed; fields
                             before the file (≤64 KiB each, 1 MiB total), signature + policy + gates checked BEFORE the file is
                             ingested (guards `request_bodies_are_never_collected_whole`, `no_form_part_is_read_whole`,
                             `the_file_is_ingested_only_after_the_signature_and_the_policy`)
      status.rs              /_/health, /_/stats
  → deltaglider/engine/      Orchestration split into submodules:
      mod.rs                 Core types: DeltaGliderEngine, EngineError, RetrieveResponse, ListObjectsPage, StoreContext; re-exports
      construction.rs        DynEngine::new, backend build + per-backend encryption wrapping (`one_id_per_key`; a key without `key_id` gets `fp-<hex>` of its fingerprint), builders
      metadata.rs            validated_key, metadata resolution, HEAD, verified reference cache (get_reference_cached)
      locking.rs             prefix_locks, ReferenceLockGuard + the `reference_writes` module (RefWriteProof), with_dest_prefix_lock
      list.rs / delete.rs    ListObjects + pagination helpers / delete paths + reference reclamation
      raw.rs / resources.rs  raw deltaspace blob accessors / spool + codec permits + accessors (also usage.rs, buckets.rs)
      store.rs               PUT pipeline: delta encoding, migration, reference management; takes an `IngestedBody` (memory or
                             spool); `store_spooled_delta` (streaming PUT > spool threshold; a kept delta commits from its spool
                             file); relayed-parts stores (multipart complete from relay files); every passthrough names its
                             `PassthroughReason`
      retrieve.rs            GET pipeline: delta reconstruction, streaming, range requests; `reconstruct_delta_to_spool` (streaming GET)
  → deltaglider/ingest.rs   THE request-body ingest: read ONCE, before any lock, into memory (≤ threshold, on the no-wait
                             `MemoryBudget`) or a spool file whose reservation also covers the storage write's temp files
                             (`file_put_spool_bytes`); declared length required (411), capped at it; multipart parts always spool
                             (`Destination::MultipartPart`). `api/body_ingest.rs` = the S3 checks around it (pre-body / streamed / after).
  → deltaglider/memory_budget.rs  `MemoryBudget`: request-lifetime RAM budget of bodies, try-only (never waits), `DGP_INGEST_MEMORY_MAX_BYTES`
  → deltaglider/spool.rs    Quota'd temp space for streaming codec ops (SpoolDir byte-budget semaphore; `acquire_group` for the deadlock-safe multi-file reservation (ref+out, body+storage temp) in ONE permit;
                             `acquire_group` = one reservation for N files (large delta GET: reference + output + delta); `keep_as` renames a spool file into
                             place (a relay part) and keeps its reservation; age-based startup orphan sweep; `SpoolBudget` hands a storage write — the encrypting wrapper's ciphertext temp — the caller's held spool + a reservation taken BEFORE the deltaspace lock, and a storage write never waits for budget; multipart relay parts and the buffered codec's source file are spool files too — `encrypted_file_put_temp_is_inside_the_spool_budget` tests the wrapper's). DGP_SPOOL_DIR/`_MAX_BYTES`/`_THRESHOLD_BYTES`/`_ACQUIRE_TIMEOUT_SECS`. `DGP_SPOOL_MAX_BYTES` is `auto` (default), a percent or bytes: THE rule is the pure `config/limits.rs::derive_limits(DiskFacts, ExplicitLimits)` (auto = 50% of free + own spool files, 25% on a device shared with backend data, 1 GiB floor, whole MiB; tmpfs/Kubernetes without a value = floor + warning; explicit always wins, warnings never fatal). `SpoolDir::claim_shared` (startup) sweeps, measures ONCE and publishes `spool::boot_limits()`; `Config::resolve_limits` (every load/apply) derives per-upload, total multipart and `max_object_size: auto` (`BytesOrAuto`; read it with `Config::max_object_size_bytes()`) from those facts, so a limit never moves under a running upload. Effective values + source: `GET /config` `limits`, one `[limits]` boot line. Auto `max_object_size` = min(per-upload, total multipart, 5 TiB when ANY backend is S3 — the largest S3 object, `S3_OBJECT_MAX_BYTES`; an object above one 5 GiB PUT is a backend multipart upload); delta ceiling = budget/`DELTA_FILES_PLAIN` (3) and budget/`DELTA_FILES_WITH_BODY_COPY` (4: proxy-encrypted bucket, multipart delta) (`delta_ceiling*`, measured by `delta_ceiling_tests` in store.rs; above it: stored whole, reason `delta-unavailable`); with a proxy-encrypted bucket on S3 the auto `max_object_size` leaves room for the ciphertext (`largest_plaintext_in_one_object`). Debug seam `DGP_TEST_DISK_FREE_BYTES` fakes the free space.
  → deltaglider/range_spool.rs  Verified-spool cache (`RangeSpoolCache`): large-delta reconstructions and deltaspace reference files for `range_spool_ttl_secs` (≤16 entries), evicted by the spool (`SpoolEvictor`) before a write is refused or waits. KEPT references (issue #200): an S3 bucket that cannot hold a sealed object (`StorageBackend::keeps_reference_files`, default false; the encrypting wrapper says no when `bucket_may_hold_sealed`) keeps its verified `reference.bin` in `<spool>/references` (hard link) with no TTL and across restarts (re-hashed before first use), LRU inside `DGP_REFERENCE_CACHE_MAX_BYTES` (auto = `config/limits.rs::default_reference_cache`: 16 × min(max_object_size, delta ceiling), ≤ delta ceiling; `0` or `range_spool_ttl_secs: 0` = off); ONE store per spool dir shared across config applies; `.policy` file = encryption settings of the installed engine, other settings purge all; a reference write/delete drops its file (`forget_reference_files`); nothing new kept while the spool disk level refuses writes
  → storage/traits.rs       StorageBackend trait: native `async fn` with `Send` futures (RPITIT); `dyn` dispatch via the `dynosaur`-generated `DynStorageBackend` (same for CoordinationLease, ReferenceLock, EventDeliveryClient; `async_trait` remains only for the s3s traits). `get_reference_to_file`/`put_reference_from_file` materialise the reference to/from a local file WITHOUT heap-loading it (filesystem hardlinks, S3 streams) — the bounded-memory backbone of the streaming-delta paths; the large-delta GET uses `open_reference_source` (no default), which gives the plaintext size from the same read, so the spool is reserved with no size HEAD.
  → storage/filesystem/     Local filesystem impl (xattr metadata via xattr_meta.rs, list_objects_delegated; scan.rs = THE bounded directory scan of every listing — `Smallest` keeps the smallest 1024 entries after a bound while `read_dir` streams, `SortedDir` re-reads for the next chunk, `FlatWalk` is the sorted key walk with the streamed delimiter collapse; a request holds one chunk per open directory, never the directory (F3; guards `listing_code_never_collects_a_read_dir`, `a_list_request_holds_a_bounded_number_of_entries`, nightly `scripts/list-load.sh`); a LIST hides ONLY the proxy's own files, `listing_facts::is_own_file` = every key below a `.dg` directory at any depth + baselines (`reference.bin`): `.dg` is the proxy's namespace, `validate_object` refuses a key below it on every request, the walk skips a `.dg` entry, and DeleteBucket removes `.dg` trees; the S3 backend follows the same rule, guard `s3_and_the_filesystem_list_the_same_keys`); write.rs = atomic writes (one blocking task each) + durable_rename + deferred fsync + the process-wide known-folder cache (a stale entry only costs the ENOENT retry)
  → storage/s3/             AWS S3/MinIO impl (a LIST hides ONLY the proxy's own files — `listing_facts::is_own_file`/`shows_in_listing`: every key below `.dg` + baselines, THE one rule; a CommonPrefix that the text of its prefix shows may hold only own files, `may_hold_only_own_keys`, is probed by `holds_listed_key` (≤ 8 prefixes × ≤ 6 requests per LIST page, the facts range jumped with `PAST_FACTS`, no answer remembered; a prefix with a complete `.dg` directory in its text, `is_internal_common_prefix`, is hidden with no probe; a spent budget SHOWS the prefix; so does an error that refuses the PREFIX as a name, `errors::refuses_prefix_as_a_name`; any other probe error fails the LIST with its own error); a folder that holds only a baseline or only `.dg` keys is NOT probed — S3 shows it, the filesystem hides it, pinned by `an_s3_listing_shows_a_folder_with_only_own_files`; a facts write the full queue refused is kept by `list_size_cache::mark_unwritten` (a mutex-guarded map by stored object; its atomic count is stored under the lock, so a live entry always means a re-offer; dropped on delete and on a queued rewrite) and offered again by the next LIST of its object): mod.rs (backend + trait impl), client.rs (SSRF guard), errors.rs (S3Op, `classify_s3_error` + `classify_get_error` pure fns), metadata.rs, objects.rs (fenced writes; THE file PUT `put_object_file_with_metadata_fenced_with` sends a body above 5 GiB through mpu_put.rs — CreateMultipartUpload + UploadPart from `FileBody::slice` ranges, 4 at a time, no whole-operation deadline on a part and `client::upload_timeouts` (attempt + read timeout = the upload's deadline or 1 h; THE read timeout of the client, 60 s, covers the request BODY too, so every PutObject/UploadPart/Complete and every server-side copy — CopyObject, UploadPartCopy, the metadata self-copy — overrides it through `upload_config` (uploads, copies), `part_config` (parts) or `complete_config` (Complete); a probe future that is cut leaves nothing (`cas_probe::SweepOnDrop`), and both probe stages share ONE deadline (`establish_backend_verdict_within`); `put_if_unchanged` answers `WriteIf::UnprovenMultipart` when a conditional rewrite above 5 GiB has no proof (a gated re-encrypt then writes without the condition, `rewrite::conditional_outcome`); source guard `size_dependent_requests_carry_their_own_timeouts`), `mpu_abort_request` bound as `MpuAbortGuard::new(..)` aborts on every error; Complete waits `DGP_S3_COMPLETE_TIMEOUT_SECS` (900 s, ≤ 3 SDK attempts) per attempt (`complete_config`) and, after any failure, HEADs the key: the composite ETag (`multipart_etag`) AND this write's metadata (`is_own_multipart_write`: same bytes alone prove nothing) mean it landed; `FileBody::is_end_stream` is true as soon as `left == 0` (the SDK's stall check marks an upload complete only through it); a write WITH a condition (`fence_is_conditional`) uses the multipart path only when `ConditionalProfile::conditional_complete == Some(true)` (`cas_probe::probe_conditional_complete`, run by `establish_backend_verdict`, shown in the boot log and `GET /backends`): then Complete sends If-None-Match/If-Match and a refused one is `Lost`; else `StorageError::ConditionalMultipartRefused` (nothing sent): a first baseline is stored whole (`store_whole_without_baseline`), the re-encrypt job fails the object; source guard `file_bodies_go_through_the_multipart_switch`; debug seams `DGP_TEST_PUT_SINGLE_MAX_BYTES`/`_PART_BYTES`/`_FAIL_PART`), mpu_put.rs, facts.rs, listing.rs, tests.rs
  → storage/encrypting/     At-rest encryption wrapper, one per raw backend (issue #120): v2.rs = THE format (per-object HKDF keys, DGE2
                             header + 64 KiB GCM frames, exact stored_len, AES-GCM-SIV listing tokens; pure), seal.rs = sealed metadata
                             (`dg-sealed`: facts bound to bucket/folder/variant/name, no hashes in clear, identity tokens, stored marker
                             `aes-256-gcm-chunked-v1` on purpose so older releases fail closed), the keyring by fingerprint and THE read rule
                             `seal::read_verdict` (pure, two readers): unsealed objects serve where the bucket writes plaintext; in a bucket
                             that encrypts, a CLIENT gets one only while the conversion window is open AND the backend's own
                             `stored_last_modified` < cutoff + 300 s (missing = refuse); the re-encrypt JOB reads all (scope opened only by
                             `ConversionReadProof`, made in maintenance::worker) and post-cutoff ones are `adopted_after_cutoff`.
                             conversion.rs = the marker (`.dg/facts/!!conversion` / `.dg-conversion`: AES-GCM-SIV seal of cutoff/deadline/run,
                             AD = storage identity; written by identity with If-Match; 60 s window cache); the apply opens it
                             (`api/admin/config/conversion_start.rs`), the job extends/closes it (`maintenance/conversion.rs`, optional
                             `purge-versions` phase). `plaintext_reads` is REMOVED: a config with it fails to load (`config::removed_encryption_field`; guard `no_plaintext_reads_remains`); mod.rs = the wrapper (`witness.rs` = the
                             witness gate): every metadata-returning method presents, raw metadata never leaves it (source guards
                             `the_seal_key_is_named_only_where_a_sealed_shape_is_handled`, `no_v1_encryption_format_remains`). S3 lists
                             logical facts of sealed objects from `!!2` tokens (`FileMetadata::listing_token` → `put` path; in-process
                             `list_size_cache::record_token`); `!!1` facts are ignored in a bucket that encrypts; in a bucket that never encrypted (`EncryptingBackend::v1_facts_trusted` = writes plaintext, `PlaintextRule::Serves` of `seal::read_verdict`, AND `EncryptionConfig::bucket_may_hold_sealed` false: no own key or legacy key id, AND no backend key or legacy key, override or not; a `mode: none` bucket on a keyed backend lists the stored size of an untokened old delta; its unsealed bytes are as unauthenticated as the facts) they are trusted and a miss is healed by the raw S3 path (`storage/s3/heal.rs`), also on a backend that holds a key for another bucket. A `!!2` token beats a `!!1` entry of the same stored object everywhere (`apply_durable_listing_facts`). Only a page that a client waits for HEADs its misses inline: `finish_listed_page_for_client` / `list_objects_for_client` (S3 LIST via `Lister::list_for_client`, the backfill walk); every other walk uses `finish_listed_page` (guard `inline_heads_have_few_callers`); concurrent LISTs share one HEAD per stored object (`State::claim`). A token MISS
                             (`token_heal.rs`, pure `decide_miss`): a passthrough in a bucket that serves no plaintext lists
                             `v2::plaintext_len_of(stored)` (`ListedSize::SizeOnly`, stored ETag), ≤8 delta misses per page
                             are HEADed on the LIST path, and the token is re-kept via `StorageBackend::keep_listing_token`
                             (inline or by the bounded background healer). The read rule
                             gates GET/HEAD/copy/range only: a LIST shows an entry whose seal does not open as stored
                             (`FileMetadata::is_unopened_seal`, never cached), a DELETE removes it (`resolve_forms_to_delete`),
                             and boot opens the window + queues the job of a never-encrypted bucket with plaintext (no claim, no marker, no sealed object in the sample), else warns (`maintenance::conversion::start_at_boot`)
  → storage/routing.rs      Multi-backend routing (virtual bucket → real backend); `bucket_home` / `bucket_home_now` = where a bucket's
                             writes go (route, cached resolution, or the shared HeadBucket round; `Undetermined` when a backend errs)
  → coordination/atomicity.rs  Encryption needs atomic writes (N2): fresh probe before every encryption action (409
                             `atomic_writes_required` + `atomic_writes` details), THE write rule of proxy-encrypted buckets
                             (`AppState::atomic_write_block` async on the request path, `_now` for background gates; judges the
                             router's `bucket_home`; no verdict/unknown → 503 SlowDown, non-CAS → read-only 403 with a fixed S3
                             phrase; source guard `no_caller_judges_an_unresolved_bucket`), boot probes + `spawn_watch` (unknown
                             re-probed 5 s→60 s and on health recovery, CAS/non-CAS never on a timer; one 15 s deadline per probe)
  → glob_filter.rs          THE include/exclude glob matcher of replication, lifecycle and Slack (`compile`, `verdict`, `in_scope`; a glob matches the whole key from the bucket root, `*` crosses `/`, exclude wins). A replication rule's filters bound its copies, its mirror deletes (walk + event consumer, via `planner::dest_key_in_scope`) AND Verify; `POST /jobs/filter-preview` (api/admin/filter_preview.rs) runs it on a sample for the editor's Which-objects preview
  → security.rs             Pure security primitives (validate_bucket_name, bucket_name_is_ip_like, outbound-URL SSRF policy) — unit + proptest
  → demo.rs                 Embedded UI + admin API router, mounted under /_/
  → session.rs              In-memory session store (OsRng tokens, 4h default TTL)
  → admission/              Admission chain (pre-auth gating):
      spec.rs                Operator-authored YAML wire format (AdmissionBlockSpec, MatchSpec, ActionSpec)
      evaluator.rs           Decision evaluator (first-match-wins over compiled chain)
      middleware.rs          Request-info extraction, marker injection for AllowAnonymous
      mod.rs                 Runtime Match/Action/Decision types, chain builder
  → config.rs               Flat in-memory Config struct; the env registry = hand-written `config/registry.rs` + the `tunables!` table (`env_var_registry()`); `Config::classify_auth_config` pure auth-mode decision
  → config_sections.rs      Sectioned YAML wire shape (admission/access/storage/advanced) + shorthand expanders
  → iam/                    IAM module:
      mod.rs                 IamState enum, auth mode detection, IAM_VERSION counter
      types.rs               IamUser, AuthenticatedUser, Permission types
      permissions.rs         ABAC evaluation, is_admin, action matching
      compiled.rs            A principal's policies compiled once (action masks, resource matchers); iam-rs only for conditioned statements; differential proptest vs iam-rs
      middleware.rs          Per-request auth middleware
      keygen.rs              Secure key generation
      declarative.rs         Declarative-mode reconciler (diff_iam → apply_iam_reconcile)
      external_auth/         OAuth/OIDC providers (Google, generic OIDC)
  → config_db/              Encrypted SQLCipher DB (users.rs, groups.rs, auth_providers.rs, declarative.rs; `classify_sqlite_error` pure fn in mod.rs)
  → config_db_sync.rs       Multi-instance IAM sync via S3 (DGP_CONFIG_SYNC_BUCKET). Hosts `reopen_and_rebuild_iam` (shared by startup, periodic poller, and `POST /api/admin/config/sync-now`); `open_live_db` takes the `DataDirLock` (a re-encrypt replaces the DB file, so it runs only under the state lock; `--set-bootstrap-password` refuses while a server runs; guard `rekey_has_no_caller_outside_a_lock_holder`)
  → event_outbox.rs         Durable object-event outbox: handlers append facts after successful mutations (never block S3 path)
  → event_delivery.rs       Background dispatcher: claims due outbox rows, delivers as webhook JSON or Slack message; disabled unless advanced.event_delivery.enabled + a target; `drain_outbox` claims batches per tick while they come back full (budget = one tick; stops on a mostly-failed batch), raw posts ≤8 at once (one object's posts in order), Slack 1 at a time
  → slack_format.rs         PURE Slack Block Kit formatter + notification filter for event_delivery format=slack
  → replication/            Event-driven + scheduled bucket replication (engine-routed so encryption/delta stay transparent):
      planner.rs             Pure rewrite_key / should_replicate / plan_batch
      worker.rs              Async copy loop (engine.retrieve source → engine.store dest); resumable cursor + poison-token guard
      scheduler.rs           Periodic tick from replication.tick_interval; executes due rules (skips paused)
      event_consumer.rs      Consumes the event outbox for lazy/event-driven replication (defers busy-gated destinations)
      parity_store.rs        JobsDb tables of replication only: the object-failure ledger (poison skip) and the Verify (parity) result/cache/lease; rule rows, runs and failures live in `JobStore`
  → lifecycle/              Object lifecycle (YAML-authored, disabled by default, previewable; acts through the engine): planner/scheduler/worker (state in `JobStore`).
                            Has crash-resume cursor (scope-stamped `bucket|prefix`, v15 — a redefined same-named rule never replays the old token)
                            + pause/resume parity with replication. Scheduler AND run-now defer when ANY rule write-bucket (source or transition
                            destination — planner::rule_write_buckets) is maintenance-gated
  → maintenance/            One-off bucket jobs (DB-born, not YAML; rows in `JobStore`: `oneoff_requeue_abandoned` is
                            LEASE-AWARE and runs at boot + every worker poll tick — a LIVE lease is never resurrected;
                            `oneoff_gate_arms` is kind/phase-aware), gate.rs (`WriteGate`, the per-bucket WRITE gate: the busy set is DERIVED from the active rows by
                            `sync_from` after every row transition, at boot and on each worker tick — no hand set_busy/clear outside tests; the
                            one early release is `release_for_unwind` (pre-flip migrate cancel/failure opens the source); the middleware only counts in-flight
                            writes; `check_verified_request` 503-SlowDowns writes to busy buckets (and runs the backend-health
                            gate) AFTER signature verification — s3s access hook + form-POST handler. ONE admission of client and admin writes: `AppState::admit(Writer, &[(bucket, WriteKind)])` → `Admitted` (one constructor, guard `admitted_has_one_constructor`; quota = `Admitted::reserve_bytes`) runs the pure `verdict(bucket, GateFacts, Writer, Access)` (truth table + proptest in `maintenance/verdict_tests.rs`) in a fixed order: maintenance, reserved bucket, backend health, witness, atomic-write block, replication_target_only, disk (the spool is asked at each reservation); background `admit_buckets` uses the same `verdict`. A refusal names one `RefusalReason` slug in the `x-deltaglider-reason` header and the admin `reason` field (characterization table: `api/write_admission_tests.rs`); reads pass; in-flight write drain; admin bulk copy/move/delete loops participate via
                            write_started/finished + per-item is_busy), worker.rs (two lanes over one queue: a serial lane for every kind but `delete`, and a delete lane running `delete::DELETE_PARALLEL` delete jobs at once — every wake goes through `maintenance::wake_workers`; kind dispatch through `jobs::JobKind`; a bucket job takes the
                            coordination bucket lease (peer holds it → Deferred); phases return `jobs::Stop`; `RunCtx` holds the ONE `background::LeaseKeeper`
                            of every job lease (verdict = `job_store::keeper_step`: refusal = lost, store error retried within the TTL; no per-page renew);
                            LeaseLost → phase stops, row NOT settled; graceful shutdown
                            (SIGTERM → `shutdown::begin()`) = ShuttingDown: record_failure refuses, `after_run` never
                            settles/unwinds any Err while shutting down, row released to `queued` for an instant resume), paged.rs (`phase_walk`: the `jobs::ObjectWalk` of a phase — 4 objects at once, a stop check every 20, the
                            holder's backends as its gate — used by reencrypt, backfill, migrate copy/verify/prune; migrate can
                            persist only with a `Flushed` proof from `flush_copies`, and its flip and cleanup need the `Durable` proof that only a successful FULL save makes; a failed save stops the phase with `Deferred`), migrate.rs (kind=migrate: stage→copy→verify→
                            flip→cleanup, transient __dgmigrate_* routes — gated from creation, filtered out of all bucket listings, cleared at
                            flip; pre-flip cancel unwind; cleanup re-checks routed_to_target PER SWEEP; cancel-in-cleanup settles completed with
                            a note), backfill.rs (kind=backfill-metadata: stamp canonical DG metadata onto foreign/pre-proxy passthrough objects
                            IN PLACE — bytes read once to hash, written never: S3 self-copy REPLACE / xattr rewrite via
                            StorageBackend::put_passthrough_metadata; dg-created-at pinned to the pre-job time unless refresh_last_modified,
                            multipart ETag preserved via dg-multipart-etag; POST /jobs/backfill-metadata),
                            delete.rs (kind=delete: the file browser's bulk delete as a server job — POST /objects/delete-jobs; holds NO bucket (exempt from the one-active-job index `idx_job_runs_bucket_holder`), arms no write gate, waits (Deferred) while another job gates the bucket; acts as the stored principal, re-checked per page; per-page cursor), mod.rs (pure: resolve_desired/needs_rewrite/progress_percent/display_percent)
  → config_apply.rs         ConfigMutator: background config mutations (migrate flips) through the same apply_config_transition
                            (TransitionCtx::Background names the skipped steps). Every admin config writer — section, document,
                            bootstrap removal, backup secrets, backends, bucket-on-backend, rule delete — goes through ONE pipeline in
                            api/admin/config/write.rs (run / run_internal / run_internal_held); a source guard refuses hand persists
  → jobs/                   `Kind` (capabilities `caps()`, lease namespace: replication/lifecycle per rule, bucket for reencrypt/migrate/
                            backfill, none for delete) and `Action` (the admin route table `api/admin/jobs.rs::route` is tested against `caps()`);
                            `Control` = THE stop decision (pure `verdict`: cancel > lease lost > pause unless a run-now waived it), read from the DB
                            by `check()` and by an optional watcher for the sync `stop_now()`; `RunCtx` = control + lease keeper + release (`rule` /
                            `oneoff`); `JobKind` = a one-off kind's run; `deferral` = the in-memory "why a due rule did not run"; `ObjectWalk`
                            (walk.rs) = THE paged walk of every job but replication (maintenance phases, lifecycle runs, delete jobs, the
                            version purge): per page the `Control` check + shutdown, its `Gate`, the listing (transient retries with the same
                            token, poison-token restart), the items (`concurrency` at once, settled in order; with 1 each settles before the
                            next starts), the save, the page budget (`OnBudget::Fail` for phase machines, `Report` for cursor loops); a kind
                            supplies a `WalkStep`. Guards in `guards/jobs.rs`: a cancel is read only by `Control`, a job lease is renewed only
                            by `RunCtx`, no production loop names a `Pager` outside the two drivers (`job_loops_page_only_through_the_walk`)
  → job_loop.rs             The pagination state machine (Pager) under `jobs::ObjectWalk`: token threading, resume detection, poison-token
                            guard (one-shot restart_fresh), MAX_JOB_PAGES cap, truncated_by_page_budget(); `ListFailure` classes a listing
                            error (transient / token / fatal), `retry_transient` retries one request
  → config_db/job_store/    THE ONE job store (`db.jobs()` → `JobStore`) over the job spine of the jobs DB (schema v2):
                            `job_rules` (one row per replication/lifecycle rule: pause, next due, lifetime counters, rule lease),
                            `job_runs` (every run — rule runs and one-offs; kind data in `scope`/`params`/`counters` JSON; the
                            rule's cursor lives on its newest run, a new run inherits it) and `job_failures` (ring per rule / per
                            run). status.rs = THE run status (`RunStatus`: queued/running/paused/cancelling/cancelled/deferred/
                            completed/failed) and THE pure `transition(status, RunEvent)`; every status-changing statement is made
                            from it (`from_sql`/`case_sql`; table test + model proptest, and a DB-level model proptest in tests.rs).
                            rules.rs / runs.rs (one `runs_page` query over every kind) / oneoffs.rs; leases (renew `>=`, steal
                            `<`, lapsed never resurrects), `keeper_step`. Guards `job_spine_sql_lives_only_in_the_job_store`,
                            `the_v1_run_tables_are_named_only_by_the_v1_to_v2_step`. v1→v2 (`jobs_db/v1_to_v2.rs`): copies rule
                            rows, drops history/cursors/failures, refuses the boot (file untouched) while an old one-off is active
  → transfer.rs             Shared engine-routed copy primitive (retrieve→store, preserve multipart ETags, stamp provenance, retry transient) — used by replication + lifecycle
  → disk_watch.rs           Runtime disk watermarks: a 30 s monitor (`startup::spawn_disk_monitor`, `DGP_DISK_*` in `RuntimeTuning.disk_monitor` (`DiskMonitorTuning`); each measure through `TimedProbe`, a deadline per path) measures the spool dir, every filesystem backend root and the data dir (one level per DEVICE; a failed measure keeps the role's last report), sets the `deltaglider_disk_*` / `deltaglider_spool_*` gauges and moves the level with ONE pure `next_level(prev, facts, thresholds)` (threshold = min(max(percent, byte floor), byte CEILING), ceiling 0 = level off; rise at once, fall one step per tick, 2-point hysteresis; table + proptests). high/critical on the spool disk, or live use/budget above the high percent where statvfs hides the limit (k8s/tmpfs/unmeasured: `spool_view`, judged at EVERY reservation by `use_refusal`, no statvfs): `SpoolDir::admit_new_write` refuses NEW write reservations (`engine.admit_new_spool_write`; class guard `every_spool_acquisition_is_classified` lists every acquisition in `src/` as Gated / SmallCodec / Read / Primitive; reads and deletes never ask) as `Overloaded` = 503 SlowDown. Critical on a filesystem backend disk refuses STORING writes only (`WriteKind::Store`): `check_client_store_allowed` (put/copy/multipart create+part+complete/form POST), admin bulk copy/move destination, `WriteGate::store_blocked`/`admit_stores` (replication copy, lifecycle transition destination via `rule_write_targets`), `WalkStep::refused` (re-encrypt rewrite, migrate copy). Deletes, delete jobs, mirror deletes (`action_write_kind`; the walk defers ONE copy with `Event::CopyDeferred` and goes on; run level = `WriteGate::run_blocked`/`run_verdict`), lifecycle expiry and backfill never ask (`maintenance::probes` installs the two probes; behavior tests in `probes.rs`, `worker.rs`, `event_consumer.rs`, `lifecycle/worker.rs`, `admin_config_test`). A migrate (copy phase) or re-encrypt waiting for DISK marks itself on the gate (`mark_disk_deferred`, memory only, renewed each wait; both ask only the DESTINATION backend disk before each object — `job_backend_refusal` — and the spool gate per object that needs a spool file: `Visit::Deferred` / `CopyDone::Deferred`, never a failure): deletes pass (`request_frees_space` = `RequestTarget::is_batch_delete` for `POST ?delete` on a BUCKET path only; per item `is_busy_for(.., FreesSpace)`), everything else stays refused; the migrate records `params.disk_wait` so its verify prunes the destination. A job is claimed only AFTER its wait ended, so resume keys on `has_disk_mark` (not the time): `resume_after_disk_wait` closes the wait, drains the deletes it admitted, then clears the mark; the migrate copy phase also drains at its start. Test harness: `DGP_TEST_DISK_MONITOR_FREE_PERCENT=50` and `DGP_TEST_DISK_FREE_BYTES` (80 GiB) per child (no test reads the host's free space), `_FREE_FILE` (read at every measure) and `DGP_TEST_MAINTENANCE_DEFER_SECS` move a running proxy through the levels. A replication run with a deferred copy is due again at its interval (floor 5 min; `RunFlags::disk_deferred`); an event copy at a full disk is SKIPPED (never held: a held copy pins the cursor and starves later events) and the rule is made due after the floor (`catch_up_due`), so the walk repairs it; a cancel/kill request is honoured BEFORE the disk wait (`cancel_asked` in `run_job`), a job with no gate has no mark (`arms_job`, marks of settled jobs pruned by `sync_from`), and ONE `SpoolDir::write_refusal` (level + use) answers every "would a spool write be refused" question (guard `nothing_but_the_spool_reads_the_disk_level_alone`). Admin entry checks name their kind (`copy_gates`/`move_gates` admit `(bucket, WriteKind)` pairs; `delete_job_gates` asks only the lasting gates). Disk env input warnings: `DiskMonitorTuning::from_env` notes → `Config::check`. The bucket's backend comes from the router (`bucket_home` / `bucket_home_now`; `Undetermined` is never refused). `/_/ready` does not read it. Seam `DGP_TEST_DISK_MONITOR_FREE_PERCENT`
  → usage_scanner.rs        Background prefix size scanner (cached results, LRU, scan cap). A whole-bucket scan stamps the usage counter (`last_scan_at`, the mark that `quota_used` trusts with no further scan) only when `bucket_usage::scan_is_quiet`: an empty journal AND no write in its WINDOW at the cut. The window (`WriteWindow`, a count in the bucket's `pending` entry) opens when the engine takes an object write lock or a deltaspace lock and closes when it drops, after the record, so it spans every storage write and its `record_*`; one critical section (`cut_scan`) cuts the journal, reads the window count and takes the un-flushed delta. The window is the whole hold of the lock (a copy holds its destination lock while it reads its source; a client PUT still receiving its body holds none). A scan that the quota check starts runs inside a write, so `scan_and_publish` publishes the first snapshot at once, then repeats a declined scan (≤2 extra full listings, after `wait_windows_closed`, the scan slot freed while it waits). Guards: `every_counter_change_of_the_engine_is_recorded_in_a_window`, `the_engine_locks_hold_the_write_window`
  → tls.rs                  TLS setup: user-provided PEM or ephemeral self-signed (rcgen)
  → background.rs           Shared background-runner helpers (parse_duration_or for replication/lifecycle/event_delivery)
  → init.rs                 Interactive `--init` config wizard
  → cli/config.rs           `config lint|schema|defaults|apply` + `admission trace`
```

**Key data flow:**
- **PUT**: FileRouter decides delta-eligible vs passthrough → compute delta against reference baseline → store if ratio < threshold, else passthrough
- **GET**: Read metadata → if delta, reconstruct from reference + delta via xdelta3 → stream to client transparently
- **Deltaspace layout**: `bucket/prefix/.dg/reference.bin` + `bucket/prefix/key[.delta]`

**Important types:**
- `StorageBackend` (trait in `storage/traits.rs`) — all storage operations; two impls: Filesystem, S3. Includes `list_objects_delegated()` for optimized delimiter-based listing.
- `SharedConfig` = `Arc<RwLock<Config>>` — hot-reloadable via admin API
- `RetrieveResponse` — enum: `Streamed` (zero-copy passthrough) vs `Buffered` (delta reconstruction, includes `cache_hit: Option<bool>`)
- `FileMetadata` (in `types.rs`) — per-object metadata with DG-specific tags; `fallback()` constructor for unmanaged objects
- `PassthroughReason` (in `types.rs`) — closed enum of why an object is stored whole; its slug is `dg-passthrough-reason` (HEAD/GET `x-amz-meta-dg-passthrough-reason`, not kept in encrypted buckets)
- `IngestedBody` (in `deltaglider/ingest.rs`) — a request body read once, with its hashes: `Memory` (`Bytes` + `MemoryPermit`) or `Spooled` (spool file + hashes + the storage write's reservation); dropping it frees both budgets
- `MemoryBudget` (in `deltaglider/memory_budget.rs`) — one per process, attached to every engine; `try_reserve` never waits (a full budget sends a small body to the spool, else 503)
- `Engine::validated_key()` — shared parse+validate+deltaspace_id helper used by all public engine methods
- `IamState` (in `iam/mod.rs`) — enum: `Disabled`, `Legacy(AuthConfig)`, or `Iam(IamIndex)` for multi-user auth
- `IamMode` (in `config_sections.rs`) — `Gui` (default) = encrypted IAM DB is source of truth; `Declarative` = YAML owns IAM state. In `Declarative` mode: (a) admin-API IAM mutations return 403, and (b) `apply_config_transition` runs the **Phase 3c.3 reconciler** (`src/iam/declarative.rs` + `src/config_db/declarative.rs`) — pure `diff_iam` → single-transaction `apply_iam_reconcile` diffs the YAML `access.iam_users` / `iam_groups` / `auth_providers` / `group_mapping_rules` against the DB and applies creates/updates/deletes atomically. Diff is **by NAME** so user/group IDs stay stable across updates and `external_identities` stay valid. An empty-YAML gate blocks `gui→declarative` flips that would wipe a non-empty DB. Every mutation emits an `iam_reconcile_*` audit entry.
- `ConfigDb` (in `config_db/mod.rs`) — encrypted SQLCipher database for IAM users, groups, OAuth providers, and mapping rules. Stored as `deltaglider_config.db`. Independent of the YAML config file; `access: {}` in YAML with no legacy SigV4 creds is **correct** when IAM users exist in the DB. Holds NO job state: its node-local tables stay only as empty shells for older peers/downgrades (schema v29), and the source guard `node_local_sql_never_runs_on_the_config_db` refuses job SQL next to `ConfigDb`.
- `JobsDb` (in `config_db/jobs_db.rs`) — the node-local, NEVER-synced SQLCipher file `deltaglider_jobs.db` (same keys as the config DB, opened through the same `open_keyed`, so a rotation moves both), schema v2: the job spine (`job_rules`, `job_runs`, `job_failures`, read and written only through `JobStore`), the replication object-failure ledger and parity tables, event outbox + deliveries + listener cursors. **WAL + `synchronous=NORMAL`** (`JobsDb::enable_wal`; NEVER the config DB, which is synced as ONE file): a power loss can drop the last commits, never corrupt — a lost cursor/lease/settle replays or lapses (a lost settle = re-delivery); a lost outbox APPEND is a lost event, so every commit that comes BEFORE an irreversible effect elsewhere runs `JobsDb::durable` (FULL; returns `Err` inside `atomic`/any transaction, restores NORMAL after): the outbox claim (one fsync per batch, before its posts), the Slack-post record, every migrate phase save (`persist_flushed`: the flip and the source delete follow). `journal_size_limit` (16 MiB) cuts the `-wal` after a checkpoint. `atomic` rolls back on drop (error, panic, failed RELEASE). The file set is `.db` + `-wal` + `-shm`: `rekey_file` checkpoints (TRUNCATE) BEFORE its copy and deletes the stale `-wal`/`-shm` after the rename. A page of rows that settle together goes through `JobsDb::atomic` (a savepoint: one commit; nests); a failure record (insert + ring prune) is one commit (`recording_a_failure_is_one_commit`). The outbox hot statements are named consts (`HOT_STATEMENTS`) and `hot_statements_never_scan_or_sort` refuses a SCAN or temp B-tree. Shared as `Arc<Mutex<JobsDb>>` (`AppState::jobs_db`, `JobPlane.db`); not opened on a config-DB key mismatch. The config DB keeps the node-local tables EMPTY (dropping needs schema v30 and would break sync with 2.2.x peers). Design: `docs/plan/node-local-db-split.md`.
- `SectionedConfig` (in `config_sections.rs`) — serde boundary only: the on-disk sectioned YAML shape (`admission` / `access` / `storage` / `advanced`). Collapsed into/from the flat `Config` struct via `into_flat` / `from_flat`. The sectioned shape is the ONLY one that loads: a field of the removed flat shape at the root is a load error naming its section (`config/upgrade.rs`, table `MOVED_ROOT_FIELDS` from `config_projection!`), and `config lint` prints the converted document. Every backend is an entry of `storage.backends` (`Config::backends`, never empty; the `filesystem:`/`s3:` shorthand expands to one entry named `default`); `storage.backend` / `storage.backend_encryption` are load errors that `config lint` converts the same way. `config_sync_bucket` lives on the backend that routes it (`buckets.<sync>.backend`, else `default_backend`).
- `AdmissionBlockSpec` (in `admission/spec.rs`) — operator-authored wire format for admission blocks: `name`, `match` (method / source_ip_list CIDR / bucket / path_glob / authenticated), `action` (allow-anonymous / deny / reject { status, message } / continue). `source_ip_list` capped at 4096 entries; names restricted to `[A-Za-z0-9_:.-]` (max 128 chars) with the `public-prefix:` prefix reserved for synthesized blocks.
- `MetadataCache` (in `metadata_cache.rs`) — 50MB moka-based in-memory cache for `FileMetadata`. Populated on PUT, HEAD, and the HEAD that a `metadata=true` LIST sends for an entry whose listing facts are missing (the only HEAD such a LIST sends). A plain S3 client LIST HEADs a delta without facts on its own path (`storage/s3/heal.rs`: `decide_delta_miss`, `FactsHealer::head_inline`, 10 at once, 15 s per page) and keeps its facts; the `backfill-metadata` walk does the same per page (`paged::list_job_keys_healing_facts`). Consulted on HEAD, GET, and for those facts misses. Invalidated on DELETE (exact key) and prefix delete (all matching keys). 10-minute TTL. Configurable size via `DGP_METADATA_CACHE_MB` (default: 50).
- `RateLimiter` (in `rate_limiter.rs`) — token bucket rate limiter for auth endpoints. 100 attempts per 5-minute window, 10-minute lockout after exhaustion (configurable via `DGP_RATE_LIMIT_*` env vars). The S3 API counts failures per (client IP, access key id), never per address alone (behind a reverse proxy every client has one address), and a request whose signature verifies is never refused for another key's failures (source guard `the_s3_surfaces_never_lock_out_an_address`). Expired entries cleaned up periodically.
- `UsageScanner` (in `usage_scanner.rs`) — background prefix size scanner with 5-minute cached results, 1000-entry LRU, and 100K-object scan cap per prefix.
- `S3Op` (in `storage/s3/errors.rs`) — enum for S3 operation context in error classification
- `SessionStore` (in `session.rs`) — in-memory session store with OsRng token generation, configurable TTL (`DGP_SESSION_TTL_HOURS`, default 4h), IP binding, max 10 sessions per principal (its own oldest evicted; the bootstrap principal, shared by every admin, 100; each open-mode session counts on its own) and 1024 in total (browser-lift sessions evicted before admin ones).
- `tunables!` (in `config/tuning.rs`) — ONE row declares an env-only `DGP_*` setting: field, type, default, bounds, registry entry and docs help; `RuntimeTuning::from_env(&lookup)` parses every row once (junk or out-of-range → default + one warning), `config::tuning::current()` is the snapshot that owners read (`install` at boot and on every apply)
- `PublicPrefixSnapshot` (in `bucket_policy.rs`) — pre-built index of public prefix config for the SigV4 auth middleware. Stored in `Arc<ArcSwap<...>>` for lock-free reads, rebuilt on config hot-reload. When a request targets a public prefix without auth credentials, an anonymous `$anonymous` `AuthenticatedUser` is constructed with scoped read+list permissions (including `s3:prefix` conditions for LIST scoping). Synthesized admission blocks with name prefix `public-prefix:` are derived from bucket `public_prefixes` entries.
- `AuditEntry` (in `audit.rs`) — serde-serialisable structured audit record (timestamp / action / user / target / ip / ua / bucket / path). Every `audit_log()` call pushes a sanitised copy onto a bounded `VecDeque<AuditEntry>` (parking_lot Mutex; default 500 entries, override via `DGP_AUDIT_RING_SIZE`). `recent_audit(limit)` snapshots newest-first for the admin GUI; stdout emission via `tracing::info!` is unchanged.
- `CommandPalette.CommandAction` (frontend, `demo/s3-browser/ui/src/components/CommandPalette.tsx`) — `{ id, label, hint?, keywords?, icon, shortcut?, onRun }`. Nav commands are derived from `ADMIN_IA` (exported from `AdminSidebar`); shell-scope extras (Export YAML, Import YAML, Setup wizard, Keyboard shortcuts, Back to Browser) are passed in via `extraActions`. Recents MRU stored as last-5 ids in localStorage.

**Config:** The ONLY format is **YAML** (`deltaglider_proxy.yaml`) with four optional top-level sections — `admission`, `access`, `storage`, `advanced`. TOML support was removed in v1.4.1: a `.toml` config (via `DGP_CONFIG`/`--config` or found on the search path) is a fatal startup error pointing at the one-time conversion path (`config migrate` on v1.4.0); persist to a `.toml` target errors the same way; `config migrate` and `DGP_SILENCE_TOML_DEPRECATION` are gone. Env var overrides (`DGP_*` prefix) apply on top of the loaded file. **`${env:NAME}` / `${env:NAME:-default}` references in the file are expanded in-process against the environment when the file is loaded from disk** (the in-program replacement for an external `envsubst` — see `expand_env_vars` in `config.rs`, hooked into `from_yaml_file`, `config lint`/`apply`, AND the admin `/config/apply`+`/config/validate` doc-body path and section PUTs, which resolve ONLY names the running config already recorded in `env_refs` — never the wider server env (S7: `expand_env_admin`; errors are scrubbed of values by `scrub_env_values`); `config apply` expands client-side then `escape_dollars` so the server pass is a no-op). **Env refs round-trip**: `expand_env_vars_recording` stores `name→value` provenance in `Config::env_refs` (`#[serde(skip)]`); `with_env_refs_reinserted` re-emits `${env:NAME}` for any matching string scalar at persist AND export time, and every redactor keeps `is_env_ref` values — so the IaC loop (template → GUI tweaks persisted in-container → export → back to IaC) is lossless for ref-sourced secrets. The `env:` prefix is mandatory and deliberate — it's one namespace among several `${ns:name}` forms; the IAM permission templates `${iam:username}` / `${iam:access_key_id}` (substituted per-request at auth time, see `iam/permissions.rs`) and any other non-`env:` `${...}` pass through the config expander untouched. `$$` is a literal `$`; an unset `${env:NAME}` with no default fails loudly at load. See `deltaglider_proxy.example.yaml` (canonical). Per-bucket policies support `public_prefixes` (and the `public: true` shorthand) for unauthenticated read-only access. Config file-search order: `DGP_CONFIG` env > `./deltaglider_proxy.yaml` > `.yml` > `/etc/deltaglider_proxy/config.{yaml,yml}` (a leftover `.toml` matched by the search is a fatal startup error, never silently skipped).

## Authentication & IAM

The proxy **refuses to start** without authentication credentials unless `authentication = "none"` is explicitly set (dev only). Two auth modes at runtime, determined by whether IAM users exist in the config DB:

- **Bootstrap mode**: Single credential pair from YAML/env vars (`DGP_ACCESS_KEY_ID` + `DGP_SECRET_ACCESS_KEY`). Admin GUI requires the bootstrap password. This is the default on fresh installs.
- **IAM mode**: Per-user credentials from encrypted SQLCipher DB (`deltaglider_config.db`). Admin GUI access is permission-based (no password needed for IAM admins).
- **Open access** (dev only): Set `authentication = "none"` or `DGP_AUTHENTICATION=none`. No identity, but signed requests are still verified with the access key as the secret (key must equal secret; a real pair gets 403 SignatureDoesNotMatch); unsigned requests pass.

Orthogonal to bootstrap/IAM mode, the **`access.iam_mode` YAML selector** (Phase 3c) controls *where IAM state lives*:

- `gui` (default) — encrypted SQLCipher DB is the source of truth. Admin GUI + admin API mutate the DB directly.
- `declarative` — YAML is authoritative. Admin API IAM mutation routes (`POST/PUT/PATCH/DELETE` on `/users`, `/groups`, `/ext-auth/*`, `/migrate`, backup import) return `403 { "error": "iam_declarative" }`. Read endpoints stay accessible for diagnostics. **Phase 3c.3 reconciler (shipped)**: every `/config/apply` or section-PUT on `access` runs `diff_iam` (validates YAML — unique names, valid group refs, valid permissions, no access-key collisions; zero DB writes on validation failure) followed by `apply_iam_reconcile` (all creates/updates/deletes in one SQLite transaction). Diff-by-name means a renamed access_key_id is an UPDATE that preserves the DB row id, so external_identities stay valid through rotations. The initial `gui→declarative` flip is gated: if the incoming YAML has no `iam_users`/`iam_groups`, apply fails loudly rather than wiping the DB. Mode transitions are audit-logged (warn-level); individual reconcile mutations emit `iam_reconcile_user_create` / `_update` / `_delete` / `_group_*` / `_provider_*` audit entries.

The **bootstrap password** is an infrastructure secret that:
1. Signs admin GUI session cookies
2. Gates admin GUI access in bootstrap mode (before IAM users exist)

It does NOT encrypt the config DB (S8). The SQLCipher key is `DGP_CONFIG_DB_KEY` (required + identical on every node when `config_sync_bucket` is set — boot refuses otherwise) else the key file `<db>.key` (0600, generated on first boot, never regenerated when present-but-empty) — `src/config_db/key.rs`. `ConfigDb::open_with_keys` tries the primary key, then FALLBACKS (`DGP_CONFIG_DB_KEY_PREVIOUS` = rotation; a key file that the env key replaces) and re-encrypts a fallback-opened DB to the primary via `rekey_file` (rekey a COPY → verify → atomic rename; the original is never at risk). A boot that re-keyed the DB with a sync bucket set parks an upload (`config_db_sync::park_upload`) so the synced copy moves to the new key while the old one is still a fallback. The sync download path uses the same keyring (a peer upload under another key → `Err` naming `DGP_CONFIG_DB_KEY`). No key opens the DB → `.db.bak` park + mismatch lock + recovery wizard (`recover-db` accepts a DB key, read-only probe); a later boot with the right key promotes the bak (Err branch, or Ok branch when the live DB is empty).

Auto-generated on first run (printed to stderr when stderr is a TTY; hidden in containers/CI; the operator reads `.deltaglider_bootstrap_hash` or runs `--set-bootstrap-password`). `--set-bootstrap-password` and `PUT /api/admin/password` never touch the DB.

IAM users have ABAC permissions: `{ actions: ["read", "write", "delete", "list", "admin"], resources: ["bucket/*"] }`. Admin = wildcard actions AND wildcard resources. The IAM DB is independent of the YAML config file — `access: {}` in YAML with no legacy creds is correct when users/groups/OAuth providers live in the DB. Multi-instance sync via S3 (`DGP_CONFIG_SYNC_BUCKET` / `config_sync_bucket`) uploads the encrypted DB after every mutation; readers poll S3 every 5 minutes and download on ETag change.

Key files: `src/iam/` (types, permissions, middleware, keygen, declarative reconciler, `external_auth/` OAuth/OIDC; `bump_iam_version`/`current_iam_version` + `GET /_/api/admin/versions` power the deterministic rebuild barrier used by tests), `src/config_db/` (SQLCipher CRUD split into users/groups/auth_providers/declarative + `classify_sqlite_error` in mod.rs), `src/config_db_sync.rs` (S3 sync + `reopen_and_rebuild_iam`), `src/api/admin/` (auth, users CRUD, config, groups, external_auth, backup, scanner, audit, plus replication / lifecycle / event_outbox / backends / savings panels; `with_config_db()` in `mod.rs` wraps the "lock DB → run closure → log-and-500" boilerplate; `external_auth.rs` hosts `validate_mapping_rule` + the `EXT_AUTH_VERSION` counter), `src/api/admin/config/{config_view,document_level,section_level,password,trace}.rs` (section-level uses RFC 7396 merge-patch; `mod.rs` hosts `POST /api/admin/config/sync-now` — operator affordance for forcing an immediate pull from the sync bucket).

## Multi-instance / HA contract (READ before deploying behind a load balancer)

DGP is **single-instance production-ready**. Behind a load balancer it is
**multi-instance for SOME planes only** — do NOT assume true round-robin HA. Run
N instances behind a **sticky-session** LB, not naive round-robin, until the
single-instance planes below are addressed.

**Shared across instances (genuinely HA):**
- IAM / OAuth providers / mapping rules / session revocations — the encrypted
  SQLCipher DB synced via `DGP_CONFIG_SYNC_BUCKET` (ETag-poll every 5 min →
  eventually consistent, ≤5min lag; mutations push immediately with
  reconcile-then-retry on CAS conflict). The sync IS atomic at the S3-OBJECT
  level (`config_db_sync.rs` PUT uses `If-Match`/`If-None-Match` → 412 →
  reconcile-retry, a real compare-and-swap) — and the IAM merge is a
  **THREE-WAY merge by NAME** (D16, `config_db/iam_merge.rs`): the last synced
  DB is kept as the base (`<db>.sync-base`, written after every successful
  upload and every merge; download/merge/upload serialise on `upload_lock`
  via `pull_and_merge`). The merge is COLUMN-wise against the base: a column
  changed on one side takes that side (a key rotation on A and an edit on B
  both survive); only a column changed on BOTH sides conflicts → newer
  `sync_mtime` wins (trigger-maintained, v26; `sync_mtime = 0` is "unknown",
  not "oldest"; a permission change stamps its owner); a delete (in base,
  absent on one side) propagates and beats an edit; each conflict is an
  `iam_sync_conflict` audit entry. Renames are detected (same id +
  `created_at` vs the base) and applied before the merge, so child rows follow.
  Two same-name users created on both sides with different access keys stay
  two users (the later-sorting one is renamed deterministically). Ids: remote id if the remote has the row,
  else local if free, else fresh; FKs resolve through names (external
  identities follow), and local user ids that change owner end their live
  external sessions. No usable base (first sync, unreadable base, or a base/copy with
  `sync_generation` 0) → union, no deletes (never "remote wins"). A downloaded copy is a rollback only when its
  `sync_generation` (v29, one row in `sync_state`, bumped before every upload
  above the local DB and the base) is below the base's. A synced copy below v29 is refused
  (`PullFailure::RemoteSchemaOlder`, confirms the local DB). A synced copy opens only with
  `DGP_CONFIG_DB_KEY` or `DGP_CONFIG_DB_KEY_PREVIOUS`. Mapping rules are keyed by `rule_uid` (random
  on GUI insert via trigger, content-derived for the declarative reconcile so equal rules on two nodes share one uid; an edit keeps
  it). `session_revocations` stays a monotonic `MAX`
  merge. So: linearizable blob, row-level merge, coordination tables excluded
  entirely. This shape is fine for human-paced identity and structurally
  WRONG for leases/locks — which is exactly why B3 dropped the coordination
  tables (below) rather than sync them.

**Instance-LOCAL (NOT shared — break or degrade under non-sticky round-robin):**
- **Background-job leadership** — the SQLite leases (`config_db/job_store/`) are
  NODE-LOCAL (they live in the unsynced jobs DB `deltaglider_jobs.db`, P4.4). **Exception —
  REPLICATION, LIFECYCLE and BUCKET one-offs have an OPTIONAL cross-instance lease** (`src/coordination/`):
  when a CAS-capable coordination bucket is configured (`config_sync_bucket`), the
  scheduler, event consumer and admin run-now of a rule share ONE per-rule
  lease: a single leader is elected via an S3-CAS lease OBJECT
  (`_dgp/leases/{replication,lifecycle}/<rule>.json`; a reencrypt/migrate/backfill job takes
  `_dgp/leases/bucket/<bucket>.json`) → a dead leader's lease lapses (≤TTL,
  default 300s) and a peer steals it = automatic failover, no double-run. The seam
  is `CoordinationLease` (trait) with `LocalLease` (SQLite, single-instance default)
  and `S3Lease` (shared) impls, selected once at startup; `durable_node_id` lets a
  rebooted node reclaim its own live lease (only a lease its PREVIOUS process wrote:
  the lease body carries a per-process `boot_id`, and `<dir>/boot-id` records it for
  the next boot (`process_boot_ids`), so workers in one live process AND live twins
  sharing a node id block each other). Rule delete takes the same lease through its purge.
  **Still node-local:** DELETE jobs and PARITY — those still double-run under round-robin. **Cross-node kill/pause,
  resume-from-cursor on takeover, and post-failover run-history are NOT delivered**
  (cursor / `cancelling`+`paused` rows / run_history stay node-local) — a cross-node
  takeover RESTARTS the run (safe: idempotent copy / generation-pin / delete only after
  re-confirming the source key is absent — just wasteful). A non-CAS coordination backend (B2/501) falls back
  to `LocalLease` (every node runs; tolerable churn) — never a SPOF.
- **Admin/browser sessions** (`session.rs`, in-memory) — a cookie minted on node A
  is invalid on B (intermittent 401s). Sticky sessions required for the admin GUI.
- **Multipart uploads** (`multipart.rs`, upload state in memory, every part a relay file in the local spool; the `uploads`
  lock never covers file I/O — guard `the_uploads_lock_is_never_held_for_file_io`) — UploadPart/Complete must hit
  the SAME node as CreateMultipartUpload (else `NoSuchUpload`; the error message
  now says so). Supported answer: consistent-hash by the DIRECTORY of the URL path at
  the LB (= per-deltaspace, NOT per-key — the reference-lock bullet below is why) — on
  k8s the official operator (`operator/`, CRD DeltaGliderProxy) deploys an HAProxy
  router doing exactly that (`balance hash path,regsub([^/]*$,x)`, behaviour verified
  live); ONLY multipart strategy implemented (no cross-pod MPU state). Trade-offs in
  operator/README.md + docs/product/how-to/scale-out-with-the-kubernetes-operator.md.
- **Metadata cache** (`metadata_cache.rs`, 10-min TTL, local invalidate) — a
  DELETE/PUT on A leaves B serving stale existence/size for up to 10 min.
- **Rate limiter** (`rate_limiter.rs`, per-instance) — effective limit is N× the
  configured cap across N nodes.
- **Maintenance write-gate busy-set** (`maintenance/gate.rs`, in-process) — still
  node-local.
- **Delta-reference RMW lock** — the in-process `prefix_locks` mutex
  (`engine/locking.rs`) serializes same-node threads; when a `config_sync_bucket` is
  configured it is now ALSO wrapped by a CROSS-INSTANCE per-deltaspace mutex
  (`src/coordination/reference_lock.rs`, `S3ReferenceLock`) held around the
  reference read-modify-write in the two delta-baseline paths (`store_inner`,
  `store_spooled_delta`), so two nodes can no longer both create a `reference.bin`
  baseline and corrupt it (closes B1). It is a short-lived S3-CAS lock object
  (`_dgp/locks/reference/<hash>.json`, create-if-absent / steal-on-TTL-expiry /
  owner-scoped release; write first and read only on a 412, release by the
  kept ETag of our last write = 2 requests per free hold — only when the
  CAS probe proved `If-Match` on DELETE (`ProbeResult::conditional_delete`, kept in the
  coordination witness); otherwise the release reads first and deletes only its own), NOT the 300s leader lease. That
  protocol is ONE primitive, `coordination/claim.rs::Claim` (take / renew round / release, pure `plan_take` /
  `plan_renew`); `S3Lease` and `S3ReferenceLock` are thin policies on it (lease: `boot_id` reclaim, retrying
  renew; lock: no reclaim, wait loop, per-request deadline, one re-read after a renew 412, quiet release when
  nothing was written). `claim_wire_tests` pins the bodies and request sequence of both. A peer holding it past the
  acquire timeout fails the PUT closed rather than risk a second baseline. The
  holder renews it every TTL/4 (heartbeat) and `ReferenceLockGuard::ensure_held`
  runs before every reference/delta commit, so a holder that lost it stops
  before it writes. A live lock is never stolen, not even by the same node id
  (HOSTNAME twins, engine rebuilds). Expiry (this lock AND `S3Lease`) is judged
  by the S3 SERVER clock — the object's `Last-Modified` vs the GET response
  `Date` (`src/coordination/server_clock.rs`, body field `ttl_secs`) — so node
  clock skew does not matter; `expires_at` is still written (the fallback when the server sends no
  `Date`), and a body without `ttl_secs` is judged by this node's TTL on the same clock. MinIO tests
  therefore wait real time (TTL 2 s), a simulated `now` no longer expires a lock.
  Lock key = `lock_object_key(storage_identity, deltaspace)`; a routed bucket's identity is
  `backend\0real_bucket`, and a hold takes that one lock object. A lease body without `boot_id`
  and a coordination witness without both verdict fields read as corrupt / absent (re-probe).
  Every engine write of reference.bin (and of a delta) goes through a guard method:
  the backend write takes a `RefWriteProof` that only the guard's
  `reference_writes` module in `engine/locking.rs` makes, incl. delete-reclaim, sweep-reclaim, the heal
  and the replication fast-path seed
  (`with_dest_prefix_lock` holds both locks).
  FENCED: the acquire observes reference.bin
  (`StorageBackend::reference_fence_with_metadata`: one HEAD gives the fence AND the
  metadata the PUT encodes against, so the caller sends no HEAD of its own), and every reference
  write of the hold goes through `write_reference_fenced` conditional on it (S3:
  `If-None-Match:*` / `If-Match` PUT, `copy-source-if-match` metadata self-copy,
  HEAD + `If-Match` DELETE). A lost precondition = `StorageError::Throttled`
  (503 SlowDown, retryable), never an overwrite; 501 (B2, non-CAS) falls back to
  the unconditional write. Filesystem = `unfenced_reference_*` (no fence). The
  methods have NO trait default, so the compiler makes every wrapper (Box<dyn>,
  encrypting, routing) forward them.
  Single-instance (no coordination bucket) → the field is `None`, in-process lock
  only, zero S3 round-trips. The operator's directory-hash router is still the
  recommended topology (it also handles multipart + metadata-cache locality), but
  reference.bin integrity no longer DEPENDS on it. Tunables:
  `DGP_REFERENCE_LOCK_TTL_SECS` (120), `DGP_REFERENCE_LOCK_ACQUIRE_TIMEOUT_SECS` (30).

**Hard prerequisites for any multi-instance deployment:**
- **All instances MUST share the same `DGP_CONFIG_DB_KEY`** — it encrypts the
  synced SQLCipher DB; boot refuses a sync bucket without it, and a node with a
  different key refuses the synced DB (error names `DGP_CONFIG_DB_KEY`, never
  overwrites the remote). Share `DGP_BOOTSTRAP_PASSWORD_HASH` too for one admin
  password (it no longer encrypts anything).
- The **filesystem** storage backend is per-node local disk — NOT shareable across
  instances. Multi-instance needs a shared backend (S3/MinIO) or per-node buckets.
- Config-apply on one instance does NOT propagate to others except via the IAM/DB
  sync; YAML config itself is per-instance.

**Backend-role CAS boundaries (enforced, guard A+B):**

| Role | CAS needed | Enforcement |
|---|---|---|
| Coordination bucket (`config_sync_bucket`) | always | boot probe → exit(1) |
| Client-writable delta storage, multi-instance | yes | startup probe of every S3 backend (default included, via `Config::effective_backend_for_bucket`) hosting such buckets; `POST /buckets` runs the same gate + hot-apply pre-commit gate (`apply_config_transition` step 0) → exit(1)/reject |
| Client-writable delta storage, single-instance | no (for delta/plain) | in-process prefix lock; the multi-instance gate does not run (a proxy-encrypted bucket still needs the next row) |
| Proxy-encrypted bucket (`aes256-gcm-proxy`), single- or multi-instance | always | `coordination/atomicity.rs`: fresh probe before every encryption action → 409; existing bucket: verdict of the router-resolved backend → non-CAS read-only 403, none/unknown 503 (retried); boot probes in parallel with the health gate, watch re-probes unknown |
| `replication_target_only` bucket (any backend incl. B2) | no | client writes → 403 (`check_client_write_allowed`, ten s3s/form-POST/admin-bulk call sites) → replication is the single writer |

The `replication_target_only` bucket marker (`bucket_policy.rs`) is what makes a
non-CAS backend (Backblaze B2 drops the connection on a conditional PUT) safe as a cheap
replication destination (not for a proxy-encrypted mirror: that is read-only). Verdicts live in
`BackendCapabilityCache` (`src/coordination/capability.rs`, stamped on `GET /backends` → BackendsPanel
banner), indexed by backend NAME and DEFINITION fingerprint (up to 4 definitions per name, the running
one never evicted; redefine = re-probe; `Unknown` never replaces a proven verdict of the same definition;
no witness object in data buckets — it would be client-visible and block DeleteBucket). Probe outcomes:
412=CAS, 200-or-501-or-dropped-connection-with-a-working-plain-PUT=definitive non-CAS, transport
error=Unknown (warn for the multi-instance gate; fail closed 503 for encrypted buckets). Every enforcement message
ends with the doc URL (`CAPABILITY_DOC_URL` → `docs/product/how-to/backend-capability-validation.md`);
the GUI linkifies it (`LinkifiedText`). Test seam: `DGP_TEST_FORCE_NONCAS_BACKEND`.
`Config::check()` warns on orphaned markers, lifecycle rules writing into marked
buckets, and overlapping replication destination prefixes.

See `docs/plan/architecture-ha-audit-2026-06-28.md` for the full analysis and the
roadmap (audit Tiers A→C) toward true round-robin HA. `/_/health` is liveness-only
(fast, no I/O); `/_/ready` answers the backend half from the health loop's
verdicts while they are younger than 2 x its interval (else one single-flight
live probe per 5 s) and probes the config DB and jobs DB locks live (503 when not ready) —
point LB readiness checks at `/_/ready`.
With a `config_sync_bucket`, ONE rule decides what an unconfirmed IAM database may serve: `coordination::status::stale_iam_service`, reached through `CoordinationStatus::credential_view` (an `Err` while it refuses; fail closed when the router has no status). Every place that judges a credential or principal against `IamState::Iam` (SigV4 incl. presigned, form POST, s3s secret lookup, login-as, browser-connect, OAuth mint, the admin-session re-check, bulk sessions, delete jobs) takes the index from it; guard `every_credential_read_of_the_iam_index_goes_through_the_gate`. Anonymous, public-prefix, OPTIONS and `HEAD /` requests read no IAM database and pass. `/_/ready` is 503 for it only when the rule refuses (`refuses_iam_users`); `coordination: unproven` is information. `DGP_IAM_SERVE_UNCONFIRMED` ends the refusal. The poll (`config_db_sync::run_poll_loop`) backs off 5 s to 60 s while unconfirmed, and a sync-client build error (always a config error: no request is made) leaves the sync off with the IAM database confirmed, as on 2.2.0. A pull that the store answers but this release cannot use (newer schema, refused rollback) confirms the local database (`pull_failure_confirms_local_db`). A boot probe whose first write gets an S3 error code that no retry changes (`cas_probe::classify_write_refusal`) exits at BOOT only, after a 30 s grace for `NoSuchBucket`/`InvalidAccessKeyId`/`SignatureDoesNotMatch`/`AccessDenied`; a running node never exits on a refusal (two NonCas verdicts still stop it). `DGP_OUTBOUND_USE_SYSTEM_PROXY` (`RuntimeTuning::outbound_via_system_proxy`, installed once by `security::install_outbound_egress`) is the only way the webhook/Slack/OIDC clients use the system proxy; then their SSRF resolver is left out.

## Frontend (demo/s3-browser/ui)

React 18 + TypeScript + Ant Design 6 + Recharts. Path-based routing (`/_/browse`, `/_/upload`, `/_/metrics`, `/_/docs/configuration`, `/_/admin/users`). Custom `usePathRouter` hook (no react-router dependency). `NavigationContext` provides `navigate()` and `subPath` to child components. Embedded in the Rust binary via `rust-embed` and served under `/_/` on the same port as the S3 API (e.g., `http://localhost:9000/_/`). The `/_/` prefix is safe because `_` is not a valid S3 bucket name character. Single-port architecture: no separate UI port.

**Embedded browser sessions (`dgp_session`):** S3 secrets stay off `localStorage`; reload restores via the cookie + `GET /_/api/admin/session/s3-credentials`. **AdminGui** sessions (bootstrap password, `login-as` for IAM admins, OAuth for EFFECTIVE admins — others get S3BrowserLift) can call the full admin API; every admin request re-checks that the session's principal is still an enabled admin in the live IAM index (`admin_gui_session_ok`). **S3BrowserLift** sessions (`POST /_/api/admin/session/browser-connect` for IAM non-admins, `POST …/open-browser-connect` when `authentication: none`) only reach logout, `GET /session`, and s3-credentials — config/IAM/etc. return **403** (`admin_session_required`). `GET /_/api/admin/session` returns `{ valid, admin_gui }` so the UI can enable folder usage scan only when `admin_gui` is true. **Proxy restart** clears all sessions (in-memory store). Same-origin only: do not enable permissive CORS with cookie auth.

The admin IA is **5 groups / 19 leaves** (`components/adminNavigation.tsx` `ADMIN_IA`; see `docs/plan/admin-ui-taxonomy.md`): Observability(dashboard/trace/delta-efficiency/audit/system-logs) · Access(credentials/users/groups/external-auth/admission/sessions) · Storage(backends/buckets/**replication**/**lifecycle**/**Jobs**) · Integrations(event-delivery/event-outbox) · System. Rule DEFINITIONS and RUNS live apart (`docs/plan/jobs-runs-and-rules.md`): `storage/replication` and `storage/lifecycle` are one `RulesPanel` each (ONE storage-section editor + dirty bar, the kind's settings, rule drawer Definition/Runs/Failures/Verify/Preview, Clone into a draft with a same-scope warning); **Jobs** (`JobsPanel`) lists every RUN — rule runs and one-offs (delete/reencrypt/migrate/backfill) — from `GET /jobs/runs` (filters + cursor, run drawer, Cancel/Kill/Remove). An old `jobs?job=<rule>` link redirects to the rule page. **System** is ONE page stacking Listener&TLS/Caches/Limits/Logging/Sync/Backup cards, each with its own dirtyKey + inline dirty bar. Section panels share TWO content-column widths (`CONTENT_FORM`/`CONTENT_WIDE` in `shared-styles.ts`), not per-panel maxWidth. Every old URL scheme remaps via `src/adminPathRemap.ts` (exhaustive table, regression-tested). `SidebarEntry` carries `dirtyKeys[]` (multi-editor leaves) and `applyKey` (⌘S dispatch). There is NO page-level save-model badge (a page mixes staged editors and immediate buttons): staged editors show `StickyDirtyBar` with a "Review & apply" button; immediate buttons name their action. Fields that a `DGP_*` env var controls render read-only with a "from env" badge — ONE rule in `FormField`, fed by `GET /config` → `env_overrides` (`src/config/env_overrides.rs`, secrets carry no value). Pure job-view logic in `src/jobsView.ts`. A first-run setup wizard at `/_/admin/setup` covers the zero-to-working flow.

**Keyboard shortcuts** (waves 10 + 10.1) mounted on AdminPage: `⌘K` / `Ctrl+K` opens the `CommandPalette` (fuzzy nav over every entry in `ADMIN_IA` + shell-scope actions, recents MRU, group headings for Recent/Navigate/Actions); `⌘S` / `Ctrl+S` dispatches Apply to the currently-visible dirty section via `requestApplyCurrent()` (falls through to the browser default when no section handler is registered); `?` opens `ShortcutsHelp` (platform-aware — ⌘ on Apple / Ctrl elsewhere via `platform.ts::metaKeyLabel()`). Strict modifier match on the palette binding avoids hijacking ⌘⇧K. Listeners are gated on `authed` so the bootstrap login screen isn't affected.

**Mobile drawer** (wave 10.1 §10.4) — below 900px (`useIsNarrow(900)` in AdminPage) the persistent sidebar collapses to an AntD `Drawer` slid from the left; a hamburger in the header opens it; navigation auto-closes it.

**Audit log** (Wave 11) — `src/audit.rs` maintains an in-memory `VecDeque<AuditEntry>` ring (default 500 entries, `DGP_AUDIT_RING_SIZE`) that mirrors every `audit_log()` call. `AuditEntry` is serde-serialisable with ISO-8601 UTC timestamp. `GET /api/admin/audit?limit=N` (session-gated, not IAM-gated) powers `AuditLogPanel` at `/_/admin/diagnostics/audit`. Stdout / JSON log shippers see nothing change — the ring is supplementary.

**Trace diagnostics** (Wave 9) — `TracePanel` at `/_/admin/diagnostics/trace` calls `POST /api/admin/config/trace` and renders a Kiali-style reason path (decision tag + matched block + resolved request + example chips + Copy-as-JSON).

Key components: `MetricsPage` (Prometheus dashboard + analytics with Monitoring/Analytics tab toggle), `AnalyticsSection` (cost savings dashboard with per-bucket charts), `ObjectTable` (sortable, double-click preview, bulk selection), `BulkActionBar` (Copy/Move/ZIP/Delete for selected objects), `DestinationPickerModal` (bucket+prefix picker for copy/move), `InspectorPanel` (object details drawer with download, share duration selector, storage stats, metadata), `FilePreview` (double-click preview for text/images), `AdminPage` (full-screen settings container with hierarchical routing + keydown shortcuts + mobile drawer), `AdminSidebar` (5-group IA; amber dot for sections with unsaved edits; `ADMIN_IA` exported for the command palette), `CommandPalette` (⌘K palette with `CommandAction` + recents MRU + group headings), `ShortcutsHelp` (? modal — platform-aware key glyphs), `CopySectionYamlButton` (compact header-mounted section-scoped Copy YAML), `FormField` (label + YAML-path breadcrumb + help + default-placeholder + override-indicator + owner-badge wrapper), `ApplyDialog` (plan→diff→apply modal), `MonacoYamlEditor` (lazy-loaded Monaco + monaco-yaml with scoped JSON Schema), `IamSourceBanner` (explains DB vs YAML ownership for Access pages), `UsersPanel` (master-detail IAM user CRUD; list labels show direct-rule count AND group inheritance), `UserForm`, `AuthenticationPanel` (OAuth/OIDC providers, group mapping rules — "+ Add Rule" flushes pending edits before reload), `BackendsPanel` (storage backends), `BucketsPanel` (per-bucket policies with tri-state public read toggle: None / Specific prefixes / Entire bucket), `AdmissionPanel` (operator-authored block editor with drag-reorder + per-block form & YAML views), `GroupsPanel` (resets form + navigates to new row on successful Create), `TracePanel` (synthetic request → admission decision visualiser), `AuditLogPanel` (in-memory audit ring viewer with colour-coded Action tags + filter + 3s auto-refresh), `SetupWizard` (first-run 5-step onboarding at `/_/admin/setup`), `SimpleAutoComplete` (custom autocomplete; AntD `Select` is fine — only AntD Tooltip/Popover are hidden), `OAuthProviderList` (shared OAuth buttons), `TabHeader` (centered tab headers), `DocsPage` (embedded markdown docs with search, Mermaid diagrams, lightbox), `DocsLanding` (landing page with screenshots and feature cards), `FullScreenHeader` (shared header for Admin/Docs with branding + theme toggle + `extra` slot for hamburger + Copy/Export/Import buttons), `YamlImportExportModal` (full-document YAML round-trip). `useDirtySection` hook backs per-panel dirty state; `useApplyHandler` registers per-section Apply callbacks for ⌘S dispatch; `useDirtyGlobalIndicators` drives the `● ` tab-title prefix and beforeunload guard. `useSectionEditor` (`demo/s3-browser/ui/src/useSectionEditor.ts`) is the single home for the fetch → dirty → validate → ApplyDialog → PUT → markApplied pipeline (with `pick`/`toPayload` hooks for subset-editing Advanced sub-panels and the Admission array↔`{blocks}` shape); new section panels should plug into it rather than re-carrying ~150 LOC of boilerplate.

**Convergence primitives (PR #24).** Three shared frontend primitives replaced copy-pasted variants — reuse, don't re-implement: `MaskedSecretInput` (`components/MaskedSecretInput.tsx`) — the single masked-secret field; `mode="sentinel"` (shows empty while carrying `REDACTED_SENTINEL`, passes it through untouched on save — webhook headers, Slack bot token) vs `mode="blank-keeps"` (blank = keep existing, non-blank = rotate). `RowListEditor<T>` (`components/RowListEditor.tsx`) — stable-`id`-keyed add/remove/update-by-id list scaffolding (never array index); the consumer owns `renderRow` + folds the next array into its single source of truth. `StatePlaceholders` (`components/StatePlaceholders.tsx`) — `LoadingState` / `EmptyState` chrome (consistent centering/padding/type scale). **IAM panels are react-query-backed**: the `queries/{groups,authProviders,mappingRules,users,backends,...}.ts` hooks (keyed by `qk.*`) own reads + per-record mutations and invalidate on success — the old `loadData()`/prop→state-mirror idiom is gone (residual `loadData` mentions in panels are tombstone comments). `FormField`'s yaml-path chip is hover/focus-only (`.dg-field .dg-yaml-path` in theme.css) so the bold label leads; `SectionHeader` owns its own header gap.

**Styling rules (CSS hygiene — every rule below has a guard that fails CI).**
- **A theme = STYLE × MODE.** Styles: `instrument` (default: navy/teal, sans) and `editorial` (cream paper, Fraunces headlines, coral primary, sunflower focus by night; no blur, no glow). `PALETTES[style][mode]` in `ThemeContext.tsx`; `<html data-theme-style data-theme>` (set by `ThemeProvider`, pre-paint by `index.html`; saved as `dg-theme-style` / `dg-theme`); picker in the account menu + ⌘K. AntD theme = `antdTheme(style, isDark)` (`theme.ts`). A style's CSS lives ONLY in `[data-theme-style="<id>"]` blocks of theme.css that reassign ROLE vars (`--surface-blur`, `--card-shadow`, `--menu-*`, `--display-*`, …); component rules never branch on the style. Headings and `.dg-display` (titles, stat values, the hero figure) use `--font-display` (`FONT_DISPLAY` in themeVars.ts). Contrast, hljs, chart and mermaid tests run over every theme (`src/test/themes.ts` `ALL_THEMES`), so a new style must pass all of them. Adding a style: a palette pair + `THEME_STYLES` entry + (if needed) its theme.css blocks + its id in the `index.html` pre-paint script (guarded).
- **A style paints, it never lays out.** A `[data-theme-style]` rule sets colours, fills, borders, radii, shadows, fonts and role vars only; padding, margin, size, position, display, overflow, type size and spacing live once in the component's base rule (reading a role var when a style needs another value, e.g. `--bucket-row-pad-y`, `--menu-radius`) or in an AntD token in `theme.ts` (the XP modal title bar is Modal tokens). No `!important` in a style rule: an inline style it would fight becomes a class. Guard: `styleLayers.test.ts` (its EXCEPTIONS map names the one rule that must break it, with the reason). Tracking may vary by style; font metrics travel with the face (`--font-ui-spacing` in `themeVars.ts`). No inline radius on an AntD control (ESLint): the style's radius tokens set the corners.
- **One palette.** Every theme colour is a token in `darkColors`/`lightColors` (`src/ThemeContext.tsx`; `lightColors: ColorTokens`, so both themes have every key). New colour = a new token in BOTH palettes, never a literal. `src/themeVars.ts` publishes each token as `--dg-<token>` (`BG_CARD` → `--dg-bg-card`) and the fonts as `--font-ui`/`--font-mono`; `theme.ts` (AntD tokens) READS the palette, never copies it. Literals live only in the palette, AntD-only tokens in `theme.ts`, and custom-property declarations in `theme.css` (guards: ESLint `THEME_SYNTAX_RULES`, `cssTokens.test.ts`; allow-list with reasons in `eslint.config.mjs`: Slack mocks, media viewers, the savings-bar sheen).
- **How to read a colour.** In TSX: `useColors().X` when the value feeds JS (charts, mermaid); `cssVar('X')` for an inline style that must follow the theme without a hook. In CSS: `var(--dg-x)` or a role var (`--focus-ring`, `--docs-*`, `--hljs-*`, `--menu-*`) that names one. Alpha: `tint(color, percent)` (color-mix), NEVER `` `${color}22` `` (invalid CSS for anything but `#rrggbb`). A component stylesheet reads the global vars; it never gets colours injected inline (`--rl-*`/`--m-*` bridges are gone). Inline custom props are for DATA only (`--rl-cols`, `--m-green-pct`).
- **Ink on a fill.** Text on an `ACCENT_*` fill is `ON_ACCENT`; on the analytics bars `ON_KEPT`/`ON_SAVED`. `contrast.test.ts` checks every ink on every fill stop (white on the dark accents was 1.7–2.5:1). No `#fff` on a coloured fill.
- **No `var(--x, fallback)`** for our own vars: a fallback hides an undefined var (`--docs-muted` was never defined; its fallback read 3:1). Every var read is defined, every var/class/keyframes defined is used (`cssTokens.test.ts`).
- **Scales, not numbers.** Spacing = `SPACE` (`layoutTokens.test.ts`), font size = `TYPE`/`DISPLAY_SIZES` (`typeScale.test.ts`; 11 px floor for text; an icon's size is exempt; docs.css keeps its reading scale), stacking = `Z` in `theme.ts` (no `zIndex` literal), viewport edges = `BREAKPOINT` (`useIsNarrow(BREAKPOINT.x)`; CSS writes `max-width: <x-1>px`), content width = `CONTENT_FORM`/`CONTENT_WIDE`, card = `useCardStyles()`. The guards check conditional values too (`cond ? 13.5 : 15`).
- **Hover in CSS.** Never write `style` in `onMouseEnter`/`onMouseLeave` (misses keyboard focus, keeps a stale colour across a theme flip): add a `dg-hover-*` class from theme.css (`surface`, `tint`, `text`, `accent`, `border-accent`, `reveal`) only while the hover applies.
- **Fonts are bundled** (`@fontsource-variable/*`, imported by the entry points). No `@import url(https://…)`: the UI must work air-gapped and must not tell a third party who opens it. Font family names appear only in `themeVars.ts`.
- **No CSS that matches inline style text** (`[style*=…]`) except the one mono word-spacing rule listed in `cssTokens.test.ts`; fix the inline value instead.

Admin API at `/_/api/admin/*` (login, login-as, whoami, users CRUD, groups, config, auth providers, mapping rules, backup, config/section/:name, config/export, config/apply, config/validate, config/trace, config/defaults, config/sync-now, versions, **audit**, **jobs**: `GET /jobs` unified row over replication rules + lifecycle rules + maintenance one-offs (id `replication:<rule>`/`lifecycle:<rule>`/`maintenance:<n>`, normalized status, percent/progress), `GET /jobs/:id/runs|failures`, `POST /jobs/:id/{pause,resume,run-now,preview,cancel}` (per-kind capability matrix), `POST /jobs/reencrypt`, `POST /buckets/:bucket/migrate` → 202 job; session-light `GET /jobs/bucket/:bucket` powers the browser busy banner). The old per-subsystem /replication*, /lifecycle*, /maintenance* routes are GONE. `POST /api/admin/backup` restores `external_identities` (v2+, with ID remapping + fallback heuristics for legacy backups without explicit user IDs). Whoami returns user identity from session (name, access_key_id, is_admin, version). S3 operations in `s3client.ts` (includes copyObject, listAllKeys, getObjectBytes). Metrics at `/_/metrics`, stats at `/_/stats` (metadata=true for accurate delta sizes), health at `/_/health` (no version — security). Error pages respect user theme (dark/light via localStorage + CSS prefers-color-scheme). **Ant Design tooltips are globally disabled** via CSS (`display: none !important` on `.ant-tooltip, .ant-popover`) — use native `title` attributes instead. ESLint enforces this (`no-restricted-imports` on antd Tooltip/Popover, and `ellipsis.tooltip`), plus two more UI rules: clipboard writes only through `useCopyToClipboard` (raw `navigator.clipboard` is undefined on plain HTTP), and Web Storage only through `src/safeStorage.ts` (blocked storage throws on access). The AntD 6 radio/checkbox "shrink on click" default is disabled in `theme.css`.

## Testing

Tests in `tests/` use a `TestServer` harness (`tests/common/mod.rs`) that spawns a real proxy instance with a temp directory (filesystem backend) or MinIO (S3 backend). **SigV4 auth is ON by default** (`TEST_ACCESS_KEY`/`TEST_SECRET_KEY`, which `server.s3_client()` signs with); hand-built raw requests go through `server.http()` (`common::S3Http`, reqwest API, SigV4-signed at `send()`; `signed_setup()` = server + that client), and the raw helpers (`put_object`, `get_bytes`, `list_objects_raw`, ...) take either it or a plain reqwest client. Only a test that must send unsigned requests (anonymous behaviour, hand-built aws-chunked bodies) opts out with `.open_access()` and a one-line reason. **The child env is hermetic**: `proxy_command` strips every inherited `DGP_*` var and sets the two test relaxations per child (`DGP_BACKEND_ALLOW_LOCAL=true`, `DGP_REPLAY_WINDOW_SECS=0`) — never set them job-wide in CI; `.production_security_defaults()` keeps the production replay window and SSRF guard. **Ports are leased machine-wide** (`lease_free_port`: an `flock` on `<tmp>/dgp-test-ports/<port>.lock` held for the server's life), so concurrent `cargo test` processes never share a port. **A test proxy ends with the thread that started it** (Linux `PR_SET_PDEATHSIG` ties a child to the spawning THREAD, not the process: a test starts its proxy from its own test thread or runtime worker, which lives as long as the test, so a killed `cargo test` leaves no proxy; set by `common::proxy_binary()`, the one place that builds a command for the binary; SIGTERM under coverage; proof `harness_port_test::a_test_proxy_ends_with_the_test_process_that_started_it` SIGKILLs a helper test process; guard `integration_test_spawns_end_with_their_parent`). `wait_ready` checks `process.try_wait()` BEFORE the health probe so a stray proxy holding the test port fails loudly (`lsof -i :<port>`) instead of silently intercepting requests. Unit tests do not read the process env (source guard `test_modules_do_not_read_process_env` in `src/guards/config.rs`); inject an `EnvLookup` instead. **The suite fails closed**: a `TestServer` that answered a 5xx (except 501) fails its test at drop/kill/respawn unless the test calls `common::expect_server_errors("why")` first (the count is `deltaglider_http_requests_total` from `/_/metrics`; TLS servers are not scraped); test S3 clients never retry; `DGP_TEST_REQUIRE_MINIO=1` (CI) turns a missing MinIO into a failure; a mode-bit fault test calls `root_skip`, which fails under `DGP_TEST_REQUIRE_NONROOT=1` — the `test-nonroot` CI job runs those tests as a non-root user (guards `test_mode_bit_fault_tests_skip_through_root_skip`, `test_every_root_skip_runs_in_the_nonroot_ci_job`).

S3 integration tests require MinIO running on localhost:9000 — the `pgsty/silo` build (maintained MinIO fork; `minio/minio` left Docker Hub), same `MINIO_*` env. CI starts it automatically; locally, `docker compose up -d` at the repo root creates it with the `deltaglider-test` bucket the harness head-buckets (`skip_unless_minio!()` silently skips every S3 test when that bucket is missing).

Lib tests that read log output use `crate::test_log_capture` (`capture`, `capture_with`, `install`), never a hand-made `set_default`/`with_default` (source guard `log_capture_goes_through_the_one_helper`). `tracing` caches per callsite whether anyone wants it, for every thread: while one dispatcher is alive, a callsite that a sibling test's subscriber-less thread reaches first is cached as "never" and the capture stays empty. The helper keeps a process-wide dispatcher that answers "sometimes" for every callsite, so each thread asks its own subscriber; `require_target` names each layer the test watches so a "not logged" check cannot pass blind.

Async rebuild barrier: after any IAM mutation, use `get_iam_version(&http, &endpoint).await` BEFORE the call and `wait_for_iam_rebuild(&http, &endpoint, before_version).await` AFTER. Backed by a monotonic `AtomicU64` exposed as `iam` in `GET /_/api/admin/versions` (the one route for every settle counter: `iam`, `ext_auth`, `usage_scan`, `parity`, `replication_event`; tests read it through `common::get_version`) — replaces blind `sleep(1s)` with a ~50ms deterministic poll. HA sync is exercised via `POST /api/admin/config/sync-now` in `tests/config_sync_ha_test.rs`.

Source guards live in `src/guards/<area>.rs` (one file per area, each declared `#[cfg(test)]` in `src/guards.rs` so the scanner sees it as test code); `source_scan::ast::outside(allowed, hits)` is the helper for "pattern X appears only in files Y". Property tests via `proptest` (dev-dep) live in the same module as the pure functions they exercise (see `src/security.rs` for `validate_bucket_name` / `bucket_name_is_ip_like`). Coverage is collected via `cargo-llvm-cov` in the nightly (`scripts/coverage.sh`: lib tests, then every integration test, in one instrumented build; `show-env` makes the spawned proxy children write profiles, and the harness stops children with SIGTERM under coverage because a SIGKILLed child writes none). It reports lib-only vs lib + integration — use it as signal, not a gate. Race tests (`tests/race_conditions_test.rs`) fire N requests with `join_all` on check-then-act paths; the spool budget and the reference-lock protocol have model proptests (`budget_model_tests`, `lock_protocol_model_tests`). The differential contract test `src/api/s3s_contract_tests.rs` feeds raw requests through our admission → SigV4 → authz middleware AND the real s3s service (hooks in `src/api/s3s_hooks.rs`) and fails when the two disagree on identity, bucket, key or action — extend its table when you touch request parsing. Fuzz targets live in `fuzz/` (own workspace; entry points in `src/fuzz_entry.rs`, seeds run as a lib test): `scripts/fuzz.sh <target> [secs]`; the nightly `fuzz` job runs each for 5 min.

**Prod-config regression** is two-layered: `prod_shape_tests` in `src/config.rs` (lib tests, in the CI gate) validate `tests/fixtures/prod_shape_config.yaml` — a SANITIZED, structure-true snapshot of the production config (declarative IAM + conditions + `${iam:username}`, OIDC + mapping rules, s3 + encrypted-filesystem backends, routing, public_prefixes, replication/lifecycle rules) — through parse, reconciler validation, auth classification, and canonical-export round-trip; `tests/prod_shape_matrix_test.rs` (PR gate, filesystem; MinIO variant too) BOOTS a proxy from the same fixture (`TestServer::from_config_document`, only machine-specific values changed) and runs a request matrix over every route, IAM user, public prefix and job kind. Test fixtures come from the write path: the source guard `test_fixtures_come_from_the_write_path` (src/guards/tests_harness.rs) refuses `FileMetadata { .. }` literals in test code and hand-written DG metadata on stored objects in integration tests. Update the fixture deliberately when prod adopts new features; keep it sanitized (public repo). `scripts/test-prod-config.sh` (local-only, pre-release) boots the current branch's release binary against the REAL prod state (backup zip, or a clone of `/private/tmp/dgp-prod-local` incl. the `.deltaglider_bootstrap_hash` sidecar) with expectations derived dynamically from the prod YAML itself; it only ever writes to filesystem-routed buckets, never to remote backends. A backup whose config holds `${env:NAME}` refs boots from that config (a restore resolves only refs the boot config uses), so run the script under the prod secret env with the deployment's variable names; an unset one stops it early.

## Git workflow (READ FIRST)

**Commit directly to `main`. Do NOT create feature branches or PRs.** Simone is
the only person working in this repo (with Claude); branch-and-PR ceremony is
pure overhead here. Push to `main` as work completes, and cut a release every now
and then (see `scripts/release-prep.sh` + the `Prepare Release` workflow).

Corollary: **there is no "someone else's code" in this repo.** A red test, a
flaky test, or a pre-existing failure is ours to fix — never leave it red on the
grounds that another commit introduced it.

## Conventions

- Clippy warnings are errors in CI (`-D warnings`)
- The proxy is transparent: clients must not know delta compression is happening
- Write responses (PutObject, CompleteMultipartUpload, CopyObject, form POST) always carry the storage facts — `x-amz-storage-type`, `x-deltaglider-stored-size`, `x-deltaglider-ref-sha256` (delta), `x-deltaglider-baseline: created` — through ONE helper (`s3_adapter_s3s::write_fact_headers`; none for an anonymous/presigned writer; open access counts as authenticated; the CORS expose list reads `WRITE_FACT_HEADERS`). `DGP_DEBUG_HEADERS` gates only the GET/HEAD/LIST debug headers. Exception: a CompleteMultipartUpload that runs longer than 5 s answers `200` first (whitespace keepalive, result in the body), so it carries none of them, and `http_metrics` counts its late failure as `200`
- Delta-eligible file types are defined in `deltaglider/file_router.rs`
- Passthrough files (images, video) skip delta entirely — already compressed
- Streaming is preferred for large files; delta reconstruction requires buffering the reference
- A `DGP_*` setting is a row of `tunables!` in `src/config/tuning.rs` — never parse env at a call site (guard `env_is_parsed_only_by_the_tunables_table`; `lookup_parse` / `lookup_bool` live in `config/env.rs`). A new row needs a `ZERO_RULES` entry and a docs mention in `docs/product/reference/configuration.md`; `tuning_pin_tests` pins default / valid / zero / junk of each setting
- The request path never reads the environment: an env-only setting lives in `config::RuntimeTuning` (`src/config/tuning.rs`, filled at load + every apply, copied into the engine at build → `engine.tuning()`, and installed as the process snapshot `config::tuning::current()` that process-wide owners such as the audit ring, session TTL and S3 client timeouts read). `clippy.toml` refuses `std::env::var*` outside `config::process_env`; `request_path_reads_no_env` (src/guards/config.rs) catches env reads there. `DGP_TEST_*` chaos hooks go through `config::test_seams` (debug builds only)

## Testability principles (write code that's testable from day one)

- **Pure functions at decision points.** When a handler is deciding "is this request valid / authorized / retryable", extract the decision into a `fn(typed_input) -> typed_output` and have the handler do I/O around it. Prior art: `classify_s3_error` / `classify_get_error` in `src/storage/s3/errors.rs`, `validate_bucket_name` / `bucket_name_is_ip_like` in `src/security.rs`, `classify_sqlite_error` in `src/config_db/mod.rs` (NotFound / Conflict / Other from a `rusqlite::Error`), `validate_mapping_rule` in `src/api/admin/external_auth.rs` (regex-compile gate for OIDC mapping rules), `Config::classify_auth_config` in `src/config.rs` (credentials-enabled / open-access / fatal auth-mode decision), `expand_env_with` in `src/config.rs` (pure `${env:NAME}` expander; the env lookup is injected so the whole truth table — defaults, escapes, IAM-template passthrough, UTF-8 — is unit-tested without touching the real environment). All are unit-tested against the full truth table (and proptested where applicable) without spinning up a server.
- **Expose observable counters for async state transitions.** The `IAM_VERSION` `AtomicU64` in `src/iam/mod.rs` + `GET /_/api/admin/versions` turned a 1s sleep into a 50ms deterministic barrier (`wait_for_iam_rebuild` in `tests/common/mod.rs`). `EXT_AUTH_VERSION` in `src/api/admin/external_auth.rs` mirrors the pattern for OAuth/OIDC-provider rebuilds (`bump_ext_auth_version` / `current_ext_auth_version`). Future async state changes (config reloads, external-auth discovery, scanner refreshes) should follow the same pattern: a monotonic counter bumped after the new state is published, polled by whoever needs to wait for it.
- **Don't put test-relevant helpers in binary-only modules.** `reopen_and_rebuild_iam` had to move from `src/startup.rs` (binary) to `src/config_db_sync.rs` (library) before the admin `sync-now` handler could reach it. Rule: if a helper might be called from more than one trigger (startup, periodic task, admin endpoint, test), put it in the library side from day one — `src/startup.rs` is the last mile, not a grab bag.
- **Test the observable contract, not the implementation.** Integration tests cost a TestServer spawn (~200ms + MinIO when S3). Unit-test anything that doesn't need the whole HTTP/SigV4/storage stack; reserve integration tests for request-pipeline seams, concurrency races, and cross-subsystem invariants (metadata cache vs storage, admission vs auth, etc.). The hygiene pass in `5f38941` deleted 659 LOC of integration tests that were re-covering pure-function logic. **But demote only when the assertion is TRULY pure**: a test that spawns a server but asserts real emergent behaviour — xdelta3 actually compressing (`savings_test`), on-disk corrupt xattrs degrading gracefully (`metadata_validation_test`), s3s XML-body parsing → 400 (`error_test`) — is NOT demotable; a filename/header saying "runs the same operations as X" is a hint to VERIFY, not a demotion warrant (both `s3_backend_test` and `public_prefix_list_test` were already trimmed to their irreducible seams). The pure-mapping half CAN move: `engine_error_to_s3s`'s NoSuchKey→code mapping is a unit test; the wire round-trip that proved it was redundant.
- **Property tests for pure validators.** Anywhere there's an "is this valid / allowed / well-formed" check, proptest it alongside hand-picked cases. Saves enumerating 20 shapes and catches the weird input nobody thought of. Keep the enumerated cases too — they document the specific invariants a reader should see at a glance. Stress with `PROPTEST_CASES=2000` locally before a big change.
- **Watch for cross-test contamination.** Each test spawns its own `TestServer` on a unique port, but shared disk artifacts (config DBs in CWD) and stray processes holding ports have bitten us. `wait_ready` now fails loudly on port collision — preserve that safety net when touching `tests/common/mod.rs`. Env-var-mutating tests need serialisation (see the `static LOCK` pattern in `src/rate_limiter.rs` tests).
- **Use `cargo-llvm-cov` output to steer.** Coverage numbers are signal, not a gate. If a new hot-path file lands at 0 line coverage that's a flag; don't let it merge without explaining why (e.g. MinIO-only branches intentionally excluded from the unit run). Coverage + supply-chain (cargo-deny/audit) now run in `test-all-nightly.yml`, NOT on the PR gate — the PR gate is correctness-only. The PR CI uses **build-once-consume-many**: `build-ui` and `build-bin` produce the UI `dist/` and release binary as artifacts once; every downstream job `needs:` + downloads them instead of re-running `npm ci` / `cargo build --release`. Don't reintroduce a per-job UI/binary build.

## When proposing architecture

Anti-patterns we've fought recently — don't reintroduce them:
- Duplicating code across "this is DRY but awkward" boundaries. See the deleted `default_*` duplicates in `config_sections.rs` (`0742780`) — the `config.rs` defaults are now `pub(crate)` and reused. If a shape is duplicated in two places "because they serve different serdes," question it.
- Creating a new admin endpoint for test convenience. `POST /api/admin/config/sync-now` exists as an OPERATOR affordance (force an immediate sync after a known-good change on another instance). It happens to enable HA tests — but that's the bar: endpoints ship only when there's a real production use case. Don't add test-only routes.
- Writing integration tests for logic a unit test would cover. The suite has been trimmed once; keep it that way. Ask "does this test need the HTTP pipeline / SigV4 / MinIO?" before reaching for `TestServer`.
- Hiding post-mutation side effects (audit log, config-sync trigger, IAM rebuild) behind helper wrappers. `with_config_db` intentionally stops at "lock the DB and run a closure" — ordering of `rebuild_iam_index` → `trigger_config_sync` → `audit_log` stays explicit at call sites because getting it wrong is how split-brain happens.

## Architecture Decisions (DO NOT CHANGE)

- **xdelta3 CLI subprocess**: The codec shells out to `xdelta3` via `std::process::Command`. This is intentional and non-negotiable. Do NOT replace with FFI bindings, Rust crates, or in-process libraries. The CLI approach ensures exact compatibility with deltas created by the original DeltaGlider Python toolchain, avoids linking C code into the binary, and keeps the codec trivially debuggable (`xdelta3` can be run standalone on any delta file). The subprocess overhead is acceptable for our workload.

- **Streaming codec (bounded memory for any object size)**: alongside the buffered `encode`/`decode` (`&[u8] → Vec<u8>`, small-object path), the codec has streaming entry points `encode_from_reader` / `decode_to_writer` (source = caller-owned seekable file, input streamed via stdin, output to a `Write` sink). Driven by `pipe_streaming` (bounded 256KiB chunks, not `read_to_end`) with a STALL-based watchdog (`ProgressClock` — kill on no-progress for `DGP_CODEC_STALL_SECS`, plus an absolute ceiling), NOT the buffered path's wall-clock timeout. Large delta GETs decode to a spool file then stream it (integrity verified BEFORE the first byte); large PUTs encode from a spool with cap-and-abort ratio decision. The threshold for both is `Engine::spool_threshold()` = `DGP_SPOOL_THRESHOLD_BYTES`, default `DEFAULT_SPOOL_THRESHOLD_BYTES` (16 MiB, capped at `max_object_size`; `engine/resources.rs`), so the spool GET, the range-spool cache and the streaming PUT run under the default config. PutObject, CopyObject-through-the-store, UploadPart and form-POST bodies go through the ingest (`api/body_ingest.rs` `ingest_client_body` / `ingest_part_body`, form_post `ingest_form_file` → `deltaglider/ingest.rs::ingest`): read ONCE, before the object lock, into memory (≤ threshold, on the no-wait `MemoryBudget`, `DGP_INGEST_MEMORY_MAX_BYTES`) or a spool file whose reservation also covers the storage write's temp files (a declared length is required: `411 MissingContentLength`); s3s checks `x-amz-content-sha256` while the body streams (`Sha256Mismatch` → BadDigest), checksums/Content-MD5 are checked from hashes computed on the way, so nothing needs the whole body in RAM. `store_conditional` takes the `IngestedBody`. A memory body is ONE `Bytes` down to the storage write (source guard `buffered_put_bodies_are_not_copied`); the slice API `engine.store(&[u8])` copies once at its entry. UploadPart always writes a relay file (no part in memory; UploadPartCopy streams its range into one); Complete reads each relay file once (MD5/size check in the same read). Stored bodies stream on every backend (S3 PUT from files, encrypted reads/writes frame by frame); source guards `stored_bodies_are_never_heap_loaded` and `whole_object_reads_are_marked_small` (`// small: <why>` on every bounded whole read). Design record: `docs/plan/streaming-ingest.md`. Memory of the codec itself is bounded by the pump (xdelta3 mmaps the source — measured 73MB RSS on a 2.5GB decode), never the object size. See `docs/plan/streaming-delta-any-size.md`.

  **Streaming-subprocess review checklist** (these are the failure modes an adversarial x-ray of this code found — check them on any change here): (1) STALL watchdog must tick on BOTH stdin writes and stdout reads (a sparse-output encode false-stalls otherwise); (2) spool reservations that need two or more files at once use `acquire_group` (ONE permit; two sequential `acquire`s deadlock when 2×size > budget), and an op that already holds a spool passes it as `held` so it never waits on itself; (3) any path that holds the per-deltaspace prefix lock must DROP it before calling another `store_*` method that re-acquires it (re-entrant deadlock); (4) streaming output must be CAPPED at the expected size (the buffered path's decompression-bomb guard); (5) the SHA-256 integrity gate must run BEFORE the first response byte ships (decode-to-spool, not pipe-to-client); (6) every `?`/early-return must release the spool budget + codec permit (RAII `Spool`/permit drop covers this — keep it).
