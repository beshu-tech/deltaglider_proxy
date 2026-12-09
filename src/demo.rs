// SPDX-License-Identifier: BUSL-1.1

//! Embedded demo UI and admin API, served under `/_/` on the main S3 port.

use axum::{
    extract::Path,
    http::{header, StatusCode},
    middleware,
    response::{Html, IntoResponse, Redirect, Response},
    routing::{any, delete, get, post, put},
    Json, Router,
};
use rust_embed::Embed;
use std::sync::Arc;

use deltaglider_proxy::api::admin::{self, AdminState};

#[derive(Embed)]
#[folder = "demo/s3-browser/ui/dist"]
struct DemoAssets;

/// The product docs (markdown + manifest), embedded from `docs/product/` so
/// the UI fetches them at runtime behind a session instead of inlining them
/// into the JS bundle — where the changelog named the running version to
/// anyone who could fetch a static asset.
#[derive(Embed)]
#[folder = "docs/product"]
struct ProductDocs;

/// Build the UI + admin API router, mounted under `/_/`.
///
/// This router is merged into the main S3 router BEFORE auth middleware,
/// so admin routes handle their own authentication (session cookies).
pub fn ui_router(admin_state: Arc<AdminState>) -> Router {
    // Admin API routes that require session authentication
    // Phase 3c.2: split admin routes into "always-on" (config, session,
    // backup-read, usage, diagnostics) and "iam-gated" (users / groups /
    // ext-auth mutations). The iam-gated subrouter
    // layers `require_not_declarative` so every IAM mutation returns
    // 403 when `access.iam_mode` is `Declarative`. Read routes on the
    // same resources are intentionally NOT gated — the GUI must still
    // be able to display DB state for diagnostics in declarative mode.
    //
    // `session_light` uses `require_session` (includes S3BrowserLift).
    // `admin_gui_protected` uses `require_admin_gui_session` (full GUI only).

    let iam_gated = Router::new()
        // IAM user management — POST/PUT/DELETE are gated.
        .route(
            "/_/api/admin/users",
            get(admin::list_users).post(admin::create_user),
        )
        .route(
            "/_/api/admin/users/{id}",
            put(admin::update_user).delete(admin::delete_user),
        )
        .route(
            "/_/api/admin/users/{id}/rotate-keys",
            post(admin::rotate_user_keys),
        )
        .route("/_/api/admin/users/{id}/clone", post(admin::clone_user))
        // IAM group management — POST/PUT/DELETE are gated.
        .route(
            "/_/api/admin/groups",
            get(admin::list_groups).post(admin::create_group),
        )
        .route(
            "/_/api/admin/groups/{id}",
            put(admin::update_group).delete(admin::delete_group),
        )
        .route("/_/api/admin/groups/{id}/clone", post(admin::clone_group))
        .route(
            "/_/api/admin/groups/{id}/members",
            post(admin::add_group_member),
        )
        .route(
            "/_/api/admin/groups/{id}/members/{user_id}",
            delete(admin::remove_group_member),
        )
        // IAM backup restore — export (GET) allowed; import (POST) gated.
        // The import body is capped at MAX_IMPORT_BODY_BYTES so a 10 GB
        // POST can't queue gigabytes of allocation before reaching the
        // per-entry / aggregate caps inside the handler.
        .route(
            "/_/api/admin/backup",
            get(admin::export_backup).post(admin::import_backup),
        )
        .layer(axum::extract::DefaultBodyLimit::max(
            admin::MAX_IMPORT_BODY_BYTES,
        ))
        // External auth provider management.
        .route(
            "/_/api/admin/ext-auth/providers",
            get(admin::external_auth::list_providers).post(admin::external_auth::create_provider),
        )
        .route(
            "/_/api/admin/ext-auth/providers/{id}",
            put(admin::external_auth::update_provider)
                .delete(admin::external_auth::delete_provider),
        )
        // Group mapping rules.
        .route(
            "/_/api/admin/ext-auth/mappings",
            get(admin::external_auth::list_mappings).post(admin::external_auth::create_mapping),
        )
        .route(
            "/_/api/admin/ext-auth/mappings/{id}",
            put(admin::external_auth::update_mapping).delete(admin::external_auth::delete_mapping),
        )
        // External identities — read-only listing (no mutation), but
        // included here to keep all ext-auth routes colocated. The
        // gate is a no-op for GETs.
        .route(
            "/_/api/admin/ext-auth/identities",
            get(admin::external_auth::list_identities),
        )
        .route(
            "/_/api/admin/ext-auth/sync-memberships",
            post(admin::external_auth::sync_memberships),
        )
        .layer(middleware::from_fn_with_state(
            admin_state.clone(),
            admin::require_not_declarative,
        ));

    // Any valid session (including S3BrowserLift — IAM browser users).
    let session_light = Router::new()
        .route("/_/api/admin/logout", post(admin::logout))
        .route("/_/api/admin/session", get(admin::check_session))
        // Product docs + manifest, one payload. Not secret, but they name
        // every release — so a session, never anonymous.
        .route(
            "/_/api/docs",
            get(product_docs_bundle).layer(
                tower_http::compression::CompressionLayer::new()
                    .gzip(true)
                    .br(true),
            ),
        )
        // Canned IAM policies: consumed by the user form only. The policy
        // set changes across releases, so it stays off the anonymous surface.
        .route("/_/api/admin/policies", get(admin::get_canned_policies))
        // Bucket maintenance status is session-light ON PURPOSE: non-admin
        // browser users (S3BrowserLift) need to see "busy + progress" for
        // the bucket they are viewing. The view carries only job
        // status/phase/counts — no config detail — and only to a principal
        // that may list the bucket (`bucket_view_session`).
        .route(
            "/_/api/admin/jobs/bucket/{bucket}",
            get(admin::maintenance_bucket_status),
        )
        // Two views behind ONE admin check (`storage_status`): an admin gets
        // paths and free space, every other session three fields.
        .route("/_/api/admin/storage/status", get(admin::storage_status))
        .route(
            "/_/api/admin/session/s3-credentials",
            get(admin::get_s3_session_creds)
                .put(admin::set_s3_session_creds)
                .delete(admin::clear_s3_session_creds),
        )
        .layer(middleware::from_fn_with_state(
            admin_state.clone(),
            admin::require_session,
        ))
        .with_state(admin_state.clone());

    // Full admin GUI only (bootstrap / login-as / OAuth — not browser-lift).
    let admin_gui_protected = Router::new()
        // Test Connection mutates nothing, so it stays off the
        // declarative-IAM gate (the GUI keeps it live in that mode).
        .route(
            "/_/api/admin/ext-auth/providers/test",
            post(admin::external_auth::test_unsaved_provider),
        )
        .route(
            "/_/api/admin/ext-auth/providers/{id}/test",
            post(admin::external_auth::test_provider),
        )
        .route(
            "/_/api/admin/config",
            get(admin::get_config).put(admin::update_config),
        )
        // Document-level config operations (Phase 1 — GitOps + Copy-as-YAML)
        .route("/_/api/admin/config/export", get(admin::export_config))
        .route(
            "/_/api/admin/config/declarative-iam-export",
            get(admin::export_declarative_iam),
        )
        // Full-IAM YAML import: dry-run validate (no state change) + apply
        // (atomic reconcile). Counterpart to declarative-iam-export. The dry
        // run works in any iam_mode; the apply is an IAM mutation, so it has
        // the declarative gate: there the YAML config owns IAM, and an import
        // would drift the DB until the next config apply undoes it.
        .route(
            "/_/api/admin/config/declarative-iam-validate",
            post(admin::validate_declarative_iam),
        )
        .route(
            "/_/api/admin/config/declarative-iam-apply",
            post(admin::apply_declarative_iam).layer(middleware::from_fn_with_state(
                admin_state.clone(),
                admin::require_not_declarative,
            )),
        )
        .route("/_/api/admin/config/defaults", get(admin::config_defaults))
        .route(
            "/_/api/admin/config/validate",
            post(admin::validate_config_doc),
        )
        .route("/_/api/admin/config/apply", post(admin::apply_config_doc))
        // Trace accepts both POST (full body) and GET (query params — for
        // bookmarkable debug URLs per §3.2 of the admin UI revamp plan).
        .route(
            "/_/api/admin/config/trace",
            post(admin::trace_config).get(admin::trace_config_get),
        )
        // Section-level config operations (Wave 1 of the admin UI revamp).
        // Gives the UI a per-section scope between the field-level PATCH
        // (too granular) and the document-level APPLY (too coarse).
        .route(
            "/_/api/admin/config/section/{name}",
            get(admin::get_section).put(admin::put_section),
        )
        .route(
            "/_/api/admin/config/section/{name}/validate",
            post(admin::validate_section),
        )
        .route("/_/api/admin/password", put(admin::change_password))
        .route("/_/api/admin/test-s3", post(admin::test_s3_connection))
        // Operator-triggered config-sync pull. Useful for multi-replica
        // deployments that want immediate propagation instead of
        // waiting for the 5-minute poll tick.
        .route("/_/api/admin/config/sync-now", post(admin::sync_now))
        // The operator's explicit reset of the generation floor and merge base.
        .route(
            "/_/api/admin/config/sync-floor/reset",
            post(admin::reset_sync_floor),
        )
        // This instance's config-sync state (last pull/push, errors, park).
        .route("/_/api/admin/config/sync", get(admin::sync_status))
        .route(
            "/_/api/admin/config/bootstrap-credentials",
            axum::routing::delete(admin::remove_bootstrap_credentials),
        )
        // Multi-backend management
        .route(
            "/_/api/admin/backends",
            get(admin::list_backends).post(admin::create_backend),
        )
        .route(
            "/_/api/admin/backends/{name}",
            delete(admin::delete_backend),
        )
        .route(
            "/_/api/admin/backends/{name}/probe",
            post(admin::probe_backend),
        )
        .route(
            "/_/api/admin/backends/{name}/capability-probe",
            post(admin::probe_backend_capability),
        )
        .route(
            "/_/api/admin/backends/{name}/legacy-key-usage",
            get(admin::legacy_key_usage),
        )
        .route(
            "/_/api/admin/buckets",
            get(admin::list_bucket_origins).post(admin::create_bucket_on_backend),
        )
        .route(
            "/_/api/admin/buckets/{bucket}/migrate",
            post(admin::maintenance_start_migrate),
        )
        .route(
            "/_/api/admin/buckets/{bucket}/encryption-preview",
            get(admin::bucket_encryption_preview),
        )
        // Usage scanner
        .route("/_/api/admin/usage/scan", post(admin::scan_usage))
        .route("/_/api/admin/usage", get(admin::get_usage))
        .route(
            "/_/api/admin/usage/bucket/{bucket}",
            get(admin::get_bucket_usage),
        )
        .route(
            "/_/api/admin/usage/buckets",
            get(admin::get_all_bucket_usage),
        )
        .route(
            "/_/api/admin/usage/refresh",
            post(admin::refresh_bucket_usage),
        )
        // Per-prefix delta savings (reference-aware). Powers the SPA's
        // compression chip; backed by `src/api/admin/savings.rs` with a
        // 30s in-memory cache so casual click-throughs of a tree don't
        // fire a scan per click. The math comes from the centralized
        // `SavingsTotals` accumulator — no other call site is allowed
        // to compute "savings %" without going through that module.
        .route("/_/api/admin/deltaspace/savings", get(admin::get_savings))
        // Delta-efficiency diagnostics: scan a bucket's deltaspaces
        // and surface prefixes whose reference baseline is producing
        // larger deltas than expected. GET returns the cached result
        // if fresh (5-min TTL), or 202 + a background scan kicked off
        // (the lite path — no HEAD storm). POST /scan forces a fresh
        // bulk re-scan. POST /verify is the per-prefix opt-in deep
        // dive: HEAD-fetches originals so the response carries true
        // savings rather than the lite proxy ratio.
        .route(
            "/_/api/admin/diagnostics/delta-efficiency",
            get(admin::get_delta_efficiency),
        )
        .route(
            "/_/api/admin/diagnostics/delta-efficiency/scan",
            post(admin::post_delta_efficiency_scan),
        )
        .route(
            "/_/api/admin/diagnostics/delta-efficiency/verify",
            post(admin::verify_delta_efficiency),
        )
        // Bucket-wide object scan that backs the dashboard headline.
        // - GET /scan/status?bucket=X (or no bucket → all-buckets map)
        //   returns the cached/in-flight state. Powers initial render.
        // - POST /scan/start?bucket=X kicks off a scan (idempotent).
        // - POST /scan/stop?bucket=X cancels a running scan.
        // - DELETE /scan?bucket=X drops the persisted result so the UI
        //   reverts to "never scanned".
        // - GET /scan/stream?bucket=X is the SSE progress feed; opening
        //   the stream implicitly starts a scan if none is running.
        // Results persist to `.deltaglider_scans/<bucket>.json` and
        // survive proxy restarts. No TTL — S3 data is write-mostly, so
        // the UI surfaces the scan's age and lets the operator
        // re-scan on demand.
        .route(
            "/_/api/admin/diagnostics/scan/status",
            get(admin::get_scan_status),
        )
        .route(
            "/_/api/admin/diagnostics/scan/start",
            post(admin::post_scan_start),
        )
        .route(
            "/_/api/admin/diagnostics/scan/stop",
            post(admin::post_scan_stop),
        )
        .route(
            "/_/api/admin/diagnostics/scan",
            axum::routing::delete(admin::delete_scan),
        )
        .route(
            "/_/api/admin/diagnostics/scan/stream",
            get(admin::get_scan_stream),
        )
        // Audit log viewer — recent ring of structured audit entries.
        // Read-only; no corresponding mutation route. Session-gated
        // via the surrounding `require_session` layer. Not IAM-gated
        // (all admins see the same log so there's no per-identity
        // filtering to do at this layer).
        .route("/_/api/admin/audit", get(admin::get_audit))
        // Encryption witness details (bucket names, key ids, errors): the
        // unauthenticated `/_/ready` shows the status only.
        .route(
            "/_/api/admin/encryption-witness",
            get(admin::get_encryption_witness),
        )
        // The operator publishes this instance's encryption of named
        // storages (after a restart rollout). Audited.
        .route(
            "/_/api/admin/encryption-witness/publish",
            post(admin::publish_encryption_witness),
        )
        // Live admin session list + force-logout (revoke a stolen cookie / all
        // sessions of a compromised IAM key) without restarting the proxy.
        .route("/_/api/admin/sessions", get(admin::list_sessions))
        .route("/_/api/admin/sessions/{id}", delete(admin::revoke_session))
        .route(
            "/_/api/admin/sessions/revoke-user",
            post(admin::revoke_user_sessions),
        )
        .route("/_/api/admin/logs", get(admin::get_logs))
        .route("/_/api/admin/logs/stream", get(admin::get_logs_stream))
        // Durable event outbox diagnostics and operator requeue controls.
        .route("/_/api/admin/event-outbox", get(admin::event_outbox_list))
        .route(
            "/_/api/admin/event-outbox/requeue",
            post(admin::event_outbox_requeue_many),
        )
        .route(
            "/_/api/admin/event-outbox/{id}/requeue",
            post(admin::event_outbox_requeue_one),
        )
        .route(
            "/_/api/admin/event-outbox/purge-failed",
            post(admin::event_outbox_purge_failed),
        )
        // Jobs: ONE read+action surface over replication rules, lifecycle
        // rules, and maintenance one-offs (reencrypt / migrate). Session-
        // gated, not IAM-gated — admins manage background work the same
        // way they manage other storage config.
        .route("/_/api/admin/jobs", get(admin::jobs_list))
        .route(
            "/_/api/admin/jobs/reencrypt",
            post(admin::maintenance_start_reencrypt),
        )
        .route(
            "/_/api/admin/jobs/backfill-metadata",
            post(admin::maintenance_start_backfill),
        )
        .route(
            "/_/api/admin/jobs/filter-preview",
            post(admin::jobs_filter_preview),
        )
        // Every run, newest first (a literal segment: it wins over `:id`).
        .route("/_/api/admin/jobs/runs", get(admin::jobs_run_list))
        .route("/_/api/admin/jobs/{id}", get(admin::jobs_get))
        .route("/_/api/admin/jobs/{id}/runs", get(admin::jobs_runs))
        .route("/_/api/admin/jobs/{id}/failures", get(admin::jobs_failures))
        // `verify` is a LITERAL segment handling BOTH GET (poll status) and POST
        // (kick off the background audit). It must carry the POST too: a literal
        // path segment shadows the `:action` param at this position, so routing
        // POST through `:action` here would 405. pause/resume/run-now still go
        // via `:action`.
        .route(
            "/_/api/admin/jobs/{id}/verify",
            get(admin::jobs_verify_status).post(admin::jobs_verify_start),
        )
        .route(
            "/_/api/admin/jobs/{id}/verify/cancel",
            post(admin::jobs_verify_cancel),
        )
        // `preview`: GET polls the progress of a running preview walk, POST
        // is the preview action (a literal segment shadows `:action`, as
        // for `verify` above).
        .route(
            "/_/api/admin/jobs/{id}/preview",
            get(admin::jobs_preview_status).post(admin::jobs_preview),
        )
        .route("/_/api/admin/jobs/{id}/{action}", post(admin::jobs_action))
        // The mapping preview is a POST but reads only (which groups would an
        // email get?), so it stays outside `iam_gated`: in declarative mode it
        // answers too.
        .route(
            "/_/api/admin/ext-auth/mappings/preview",
            post(admin::external_auth::preview_mapping),
        )
        // Merge the IAM-gated subrouter in; it already carries its own
        // `require_not_declarative` layer.
        .merge(iam_gated)
        .layer(middleware::from_fn_with_state(
            admin_state.clone(),
            admin::require_admin_gui_session,
        ))
        // Full-IAM import/export bodies can exceed axum's 2 MB default: a
        // large IAM export (many users, each with an OAuth binding and its
        // `raw_claims`) would otherwise fail with an opaque 413. Match the
        // backup-import bound (MAX_IMPORT_BODY_BYTES) already applied to the
        // `iam_gated` subrouter. Admin-session-gated, so this raises the
        // bound only for authenticated operators, not the S3 surface.
        .layer(axum::extract::DefaultBodyLimit::max(
            admin::MAX_IMPORT_BODY_BYTES,
        ))
        .with_state(admin_state.clone());

    // Server-side bulk object operations (replaces what the browser used to
    // do via @aws-sdk/client-s3). Admin GUI sessions AND non-admin browser
    // sessions: for the latter the handlers authorize every key with the
    // user's IAM policy (see `api/admin/objects.rs`).
    let bulk_objects = Router::new()
        .route("/_/api/admin/objects/copy", post(admin::copy_objects))
        .route("/_/api/admin/objects/move", post(admin::move_objects))
        .route(
            "/_/api/admin/objects/delete",
            post(admin::bulk_delete_objects),
        )
        .route(
            "/_/api/admin/objects/delete-jobs",
            post(admin::start_delete_job),
        )
        .route(
            "/_/api/admin/objects/delete-jobs/{id}/cancel",
            post(admin::cancel_delete_job),
        )
        .route("/_/api/admin/objects/zip", get(admin::download_zip))
        .route("/_/api/admin/objects/list", get(admin::list_all_objects))
        .layer(middleware::from_fn_with_state(
            admin_state.clone(),
            admin::require_bulk_session,
        ))
        .with_state(admin_state.clone());

    // Grab S3 state before admin_state is moved
    let s3_state = admin_state.s3_state.clone();

    // Public admin routes (no session required)
    let public_admin = Router::new()
        .route("/_/api/admin/login", post(admin::login))
        .route("/_/api/admin/login-as", post(admin::login_as))
        .route(
            "/_/api/admin/session/browser-connect",
            post(admin::browser_session_connect),
        )
        .route(
            "/_/api/admin/session/open-browser-connect",
            post(admin::open_browser_connect),
        )
        .route("/_/api/iam/identity", post(admin::resolve_iam_identity))
        // Monotonic rebuild counter. Public by design — exposes an opaque
        // number and is consumed by integration tests + internal tooling
        // to barrier on IAM mutations without a blind `sleep(1s)`.
        .route("/_/api/admin/iam/version", get(admin::iam_version))
        // Sibling of iam/version: monotonic counter bumped after every completed
        // usage-scan cache insert. Public (opaque number, no state leak) — lets
        // tests poll a deterministic scan-refresh barrier instead of blind sleeps.
        .route(
            "/_/api/admin/usage-scan-version",
            get(admin::usage_scan_version),
        )
        // Sibling of iam/version: monotonic counter bumped on every external-auth
        // (OAuth/OIDC provider) rebuild. Public for the same reasons.
        .route(
            "/_/api/admin/ext-auth/version",
            get(admin::external_auth::ext_auth_version),
        )
        // Monotonic settle counters for the jobs subsystem. Public by design —
        // each exposes an opaque number (no PII / config leak) and is consumed
        // by integration tests + internal tooling to barrier on background-job
        // completion (parity audit / scheduled run / event-driven drain)
        // without a blind `sleep`.
        .route(
            "/_/api/admin/jobs/parity-version",
            get(admin::job_parity_version),
        )
        .route(
            "/_/api/admin/jobs/replication-run-version",
            get(admin::job_replication_run_version),
        )
        .route(
            "/_/api/admin/jobs/replication-event-version",
            get(admin::job_replication_event_version),
        )
        .route("/_/api/whoami", get(admin::whoami))
        // OAuth flow (public — browser redirects back here)
        .route(
            "/_/api/admin/oauth/authorize/{provider}",
            get(admin::external_auth::oauth_authorize),
        )
        .route(
            "/_/api/admin/oauth/callback",
            get(admin::external_auth::oauth_callback),
        )
        // Recovery endpoint is public — the bootstrap hash may be invalid,
        // making session login impossible. Rate-limited internally.
        .route("/_/api/admin/recover-db", post(admin::recover_db))
        .with_state(admin_state.clone());

    // Health check (unauthenticated — needed for load balancer probes)
    // Operational endpoints — accessible without auth for monitoring systems
    // (Prometheus scrapers, load balancers, health checks)
    let operational_routes = Router::new()
        .route(
            "/_/health",
            get(deltaglider_proxy::api::handlers::health_check).with_state(s3_state.clone()),
        )
        .route(
            "/_/ready",
            get(deltaglider_proxy::api::handlers::readiness_check).with_state(s3_state.clone()),
        );

    // Prometheus scrape. Public by default (scrapers cannot log in); with
    // DGP_METRICS_BEARER_TOKEN set it demands that token or an admin session,
    // so a hardened deployment does not advertise its metric set — which
    // changes with every release — to anonymous callers.
    let metrics_route = Router::new()
        .route(
            "/_/metrics",
            get(deltaglider_proxy::metrics::metrics_handler).with_state(s3_state.clone()),
        )
        .layer(middleware::from_fn_with_state(
            admin_state.clone(),
            admin::require_metrics_access,
        ))
        .with_state(admin_state.clone());

    // Stats endpoint — session-protected (reveals per-bucket storage sizes)
    let stats_route = Router::new()
        .route(
            "/_/stats",
            get(deltaglider_proxy::api::handlers::get_stats).with_state(s3_state),
        )
        .layer(middleware::from_fn_with_state(
            admin_state.clone(),
            admin::require_admin_gui_session,
        ))
        .with_state(admin_state.clone());

    // Static UI assets
    let static_routes = Router::new()
        // Safari strips the trailing slash off "/_/", landing on "/_".
        // Redirect it back so the SPA loads. "_" is not a valid S3 bucket
        // name, so this can never shadow a real object route.
        .route("/_", get(|| async { Redirect::permanent("/_/") }))
        .route("/_/", get(index))
        // Unknown API paths answer a JSON 404 for EVERY method. Without this
        // the GET-only catch-all below made axum answer POST/PUT/DELETE on a
        // mistyped admin path with `405 Allow: GET,HEAD`, which tells a client
        // (and a scanner) that the resource exists. Registered routes win
        // over this catch-all, so real endpoints keep their own 405s.
        .route("/_/api/{*rest}", any(api_not_found))
        .route("/_/{*path}", get(static_or_fallback))
        // gzip / br for the SPA shell and its JS/CSS (several MB raw). Only
        // these routes: S3 responses must stay byte-exact, and the admin
        // API's SSE streams must not be buffered by an encoder.
        .layer(
            tower_http::compression::CompressionLayer::new()
                .gzip(true)
                .br(true),
        );

    Router::new()
        .merge(session_light)
        .merge(admin_gui_protected)
        .merge(bulk_objects)
        .merge(public_admin)
        .merge(operational_routes)
        .merge(metrics_route)
        .merge(stats_route)
        .merge(static_routes)
        // Innermost of the shared layers: a mutation runs to its end even if
        // the client disconnects (route-level auth runs inside the task).
        .layer(middleware::from_fn(admin::run_to_completion))
        // CSRF: state-changing requests must prove same origin (S5).
        .layer(middleware::from_fn_with_state(
            admin_state.clone(),
            admin::csrf::require_same_origin,
        ))
        .layer({
            // SECURITY: In production (single-port architecture), CORS is not needed
            // because the UI is served from the same origin. allow_origin(Any) would
            // enable CSRF attacks against session-cookie-authenticated admin endpoints.
            // Only enable permissive CORS when DGP_CORS_PERMISSIVE=true (dev mode).
            let permissive = admin_state.s3_state.engine.load().tuning().cors_permissive;
            deltaglider_proxy::cors::cors_layer_for(permissive)
        })
}

async fn index() -> impl IntoResponse {
    serve_index()
}

async fn static_or_fallback(Path(path): Path<String>) -> impl IntoResponse {
    if let Some(content) = DemoAssets::get(&path) {
        let mime = mime_guess::from_path(&path).first_or_octet_stream();
        let cache = if path.starts_with("assets/") {
            "public, max-age=31536000, immutable"
        } else {
            "no-cache"
        };
        Response::builder()
            .header(header::CONTENT_TYPE, mime.as_ref())
            .header(header::CACHE_CONTROL, cache)
            .body(axum::body::Body::from(content.data.to_vec()))
            .unwrap()
            .into_response()
    } else {
        match fallback_for(&path) {
            Fallback::SpaIndex => serve_index().into_response(),
            Fallback::ApiNotFound => api_not_found().await,
            // `no-store`: a CDN in front of a mixed-version fleet must not
            // cache a 404 for a hashed asset that a newer instance serves.
            Fallback::NotFound => (
                StatusCode::NOT_FOUND,
                [(header::CACHE_CONTROL, "no-store")],
                "not found",
            )
                .into_response(),
            // A page address a person typed or followed: the themed page,
            // not a bare "not found" on a white background.
            Fallback::NotFoundPage => (
                StatusCode::NOT_FOUND,
                [(header::CACHE_CONTROL, "no-store")],
                Html(deltaglider_proxy::api::error_page::themed_error_html(
                    "Page not found",
                    &format!("There is no page at /_/{path}."),
                )),
            )
                .into_response(),
        }
    }
}

/// The admin error 404 for an unmatched admin/API path, any method. Never
/// `index.html`, so API clients and scanners get an honest answer instead
/// of a 200 HTML page; `no-store` so nothing in front caches it.
async fn api_not_found() -> Response {
    (
        [(header::CACHE_CONTROL, "no-store")],
        admin::AdminError::not_found("no admin API route matches this path"),
    )
        .into_response()
}

/// What `/_/<path>` serves when `<path>` is not an embedded asset.
#[derive(Debug, PartialEq, Eq)]
enum Fallback {
    /// A client-side route of the SPA: serve `index.html` and let the
    /// browser router take over (deep links, hard refresh).
    SpaIndex,
    /// The bare `/_/api` or `/_/api/` path (deeper API misses are caught by
    /// the `/_/api/*rest` route for every method): a JSON 404.
    ApiNotFound,
    /// A missing file (an asset, a source map): plain 404.
    NotFound,
    /// A page address (no file extension, e.g. a typo of a view): the
    /// themed HTML 404.
    NotFoundPage,
}

/// First URL segments the SPA router owns — mirrors `SEGMENT_TO_VIEW` in
/// `demo/s3-browser/ui/src/urlState.ts`. Everything else under `/_/` is
/// either an embedded asset or a 404.
const SPA_ROUTE_SEGMENTS: &[&str] = &["browse", "upload", "docs", "admin"];

fn fallback_for(path: &str) -> Fallback {
    if path == "api" || path.starts_with("api/") {
        return Fallback::ApiNotFound;
    }
    let first = path.split('/').next().unwrap_or("");
    let last = path.rsplit('/').next().unwrap_or("");
    if SPA_ROUTE_SEGMENTS.contains(&first) {
        Fallback::SpaIndex
    } else if last.contains('.') {
        Fallback::NotFound
    } else {
        Fallback::NotFoundPage
    }
}

/// GET /_/api/docs — every product doc plus the manifest in one payload.
/// Session-gated by the router (see `session_light`).
async fn product_docs_bundle() -> Response {
    let manifest: serde_json::Value = ProductDocs::get("manifest.json")
        .and_then(|f| serde_json::from_slice(&f.data).ok())
        .unwrap_or(serde_json::Value::Null);
    let docs: Vec<serde_json::Value> = ProductDocs::iter()
        .filter(|p| p.ends_with(".md"))
        .filter_map(|p| {
            let file = ProductDocs::get(&p)?;
            Some(serde_json::json!({
                "path": p.trim_end_matches(".md"),
                "content": String::from_utf8_lossy(&file.data),
            }))
        })
        .collect();
    // `no-cache`: the URL carries no version, so a cached copy would serve
    // the previous release's docs (and changelog) for the cache lifetime
    // after an upgrade. React Query already avoids refetches within a page
    // load (`staleTime: Infinity`), so an HTTP max-age buys nothing.
    (
        [(header::CACHE_CONTROL, "private, no-cache")],
        Json(serde_json::json!({ "manifest": manifest, "docs": docs })),
    )
        .into_response()
}

fn serve_index() -> Response {
    match DemoAssets::get("index.html") {
        Some(content) => {
            let html = String::from_utf8_lossy(&content.data);
            (
                [(header::CACHE_CONTROL, "no-cache")],
                Html(html.into_owned()),
            )
                .into_response()
        }
        None => (StatusCode::NOT_FOUND, "Demo UI not built").into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spa_routes_fall_back_to_index() {
        for p in [
            "browse",
            "browse/bucket/dir",
            "upload",
            "docs/how-to/x",
            "admin/users",
        ] {
            assert_eq!(fallback_for(p), Fallback::SpaIndex, "{p}");
        }
    }

    #[test]
    fn unmatched_api_paths_are_json_404() {
        assert_eq!(
            fallback_for("api/admin/does-not-exist"),
            Fallback::ApiNotFound
        );
        assert_eq!(fallback_for("api"), Fallback::ApiNotFound);
    }

    /// `SPA_ROUTE_SEGMENTS` is a hand copy of `SEGMENT_TO_VIEW` in the UI's
    /// urlState.ts. The Vite dev server has its own SPA fallback, so a view
    /// added to the UI but not here would break only in the embedded build,
    /// on hard refresh or a shared link. Read the TS table and compare.
    #[test]
    fn spa_route_segments_match_the_ui_router_table() {
        let ts = include_str!("../demo/s3-browser/ui/src/urlState.ts");
        let table = ts
            .split("const SEGMENT_TO_VIEW")
            .nth(1)
            .and_then(|s| s.split("};").next())
            .expect("SEGMENT_TO_VIEW table in urlState.ts");
        let mut ui: Vec<&str> = table
            .lines()
            .filter_map(|l| {
                let l = l.trim();
                let key = l.split(':').next()?.trim().trim_matches('\'');
                (!key.is_empty() && !l.starts_with("//")).then_some(key)
            })
            .collect();
        ui.sort_unstable();
        let mut ours: Vec<&str> = SPA_ROUTE_SEGMENTS.to_vec();
        ours.sort_unstable();
        assert_eq!(
            ours, ui,
            "SPA_ROUTE_SEGMENTS must equal the keys of SEGMENT_TO_VIEW (minus '')"
        );
    }

    #[test]
    fn missing_files_are_a_plain_404() {
        for p in ["assets/index-abc.js.map", "index.htm", "favicon.png"] {
            assert_eq!(fallback_for(p), Fallback::NotFound, "{p}");
        }
    }

    /// Explore finding 19: `/_/nope` answered a bare "not found" in the
    /// browser's default style, outside the UI theme.
    #[test]
    fn unknown_page_addresses_get_the_themed_404() {
        for p in ["nope", "browsex", "apix/y", "settings/users"] {
            assert_eq!(fallback_for(p), Fallback::NotFoundPage, "{p}");
        }
    }
}
