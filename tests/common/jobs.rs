// SPDX-License-Identifier: BUSL-1.1

//! Barriers for background work: usage scans, replication events, job runs.

use std::time::Duration;
use tokio::time::sleep;

/// Read the usage-scan refresh counter (`usage_scan` of `GET …/versions`), bumped
/// after every completed usage-scan cache insert. Sibling of
/// [`get_iam_version`]; used by [`wait_for_usage_scan_refresh`].
pub async fn get_usage_scan_version(client: &reqwest::Client, endpoint: &str) -> u64 {
    super::get_version(client, endpoint, "usage_scan").await
}

/// Wait until the usage-scan refresh counter advances past `baseline` — i.e.
/// a background scan has completed and inserted its result into the cache.
/// Replaces the blind `sleep(500ms)×N` polling the quota tests used to use
/// (CLAUDE.md testability rule: observable counter over sleep). `deadline_secs`
/// defaults to 15 because a scan lists the prefix (heavier than an IAM rebuild)
/// and the TTL-shortened test scans re-trigger on each stale probe.
///
/// Call pattern: capture `baseline` BEFORE the action that triggers a scan
/// (a PUT's `check_quota` → `get_or_scan` enqueues one when the cache is
/// missing/stale), then `wait_for_usage_scan_refresh(&http, &endpoint, baseline)`.
pub async fn wait_for_usage_scan_refresh(client: &reqwest::Client, endpoint: &str, baseline: u64) {
    wait_for_usage_scan_refresh_within(client, endpoint, baseline, Duration::from_secs(15)).await
}

pub async fn wait_for_usage_scan_refresh_within(
    client: &reqwest::Client,
    endpoint: &str,
    baseline: u64,
    deadline_dur: Duration,
) {
    let deadline = std::time::Instant::now() + deadline_dur;
    let mut attempts = 0u32;
    loop {
        let current = get_usage_scan_version(client, endpoint).await;
        if current > baseline {
            return;
        }
        if std::time::Instant::now() >= deadline {
            panic!(
                "wait_for_usage_scan_refresh timed out after {deadline_dur:?}: \
                 baseline={baseline}, current={current}, attempts={attempts} — no \
                 usage scan completed; either nothing triggered get_or_scan or \
                 the counter isn't being bumped"
            );
        }
        attempts += 1;
        sleep(Duration::from_millis(20)).await;
    }
}

/// Bounded, NON-panicking variant of [`wait_for_usage_scan_refresh`]: waits up
/// to `max` for the counter to advance past `baseline`, returning the highest
/// version seen (== `baseline` if no scan completed in the window). For retry
/// loops that must fall through on no-advance (e.g. the first iteration before
/// any scan is triggered) instead of panicking — replaces the old blind
/// `sleep(500ms)` polls in the quota tests with a signal-driven wait that still
/// preserves their retry-until-cache-reflects-reality structure.
pub async fn wait_usage_scan_refresh_bounded(
    client: &reqwest::Client,
    endpoint: &str,
    baseline: u64,
    max: Duration,
) -> u64 {
    let deadline = std::time::Instant::now() + max;
    loop {
        let current = get_usage_scan_version(client, endpoint).await;
        if current > baseline {
            return current;
        }
        if std::time::Instant::now() >= deadline {
            return current;
        }
        sleep(Duration::from_millis(20)).await;
    }
}

/// Read the event-driven replication drain counter
/// (`replication_event` of `GET …/versions`), bumped each time the event
/// consumer advances its cursor after handling real events.
pub async fn get_replication_event_version(client: &reqwest::Client, endpoint: &str) -> u64 {
    super::get_version(client, endpoint, "replication_event").await
}

/// Wait until the event consumer has drained at least once past `baseline`.
/// Deadline is generous (35s) because the consumer ticks on its own interval
/// (≈5s) — the barrier replaces a `for _ in 0..30 { sleep(1s); get_object }`
/// loop, so a settled drain (not S3 polling) is the observable. Panics on
/// timeout so a broken consumer fails loudly.
pub async fn wait_for_replication_event(client: &reqwest::Client, endpoint: &str, baseline: u64) {
    let deadline = std::time::Instant::now() + Duration::from_secs(35);
    loop {
        if get_replication_event_version(client, endpoint).await > baseline {
            return;
        }
        if std::time::Instant::now() >= deadline {
            panic!(
                "wait_for_replication_event timed out after 35s (baseline={baseline}) — \
                 the event consumer didn't drain (cursor never advanced)"
            );
        }
        sleep(Duration::from_millis(200)).await;
    }
}

/// Poll a replication rule's run history until the latest run reaches a terminal
/// status, then return that run object. `run-now` is fire-and-forget (202) — a
/// large sync can't block the HTTP response — so tests assert on the settled
/// run-history row (`objects_processed`, `status`), not the run-now response.
///
/// Firing run-now MORE THAN ONCE in a test? Baseline with [`latest_run_id`]
/// before the fire and use [`wait_for_run_after`] — the new run's history row
/// only appears once its background task starts, so this max-id variant can
/// return the PREVIOUS run's terminal row.
pub async fn wait_for_run(
    admin: &reqwest::Client,
    endpoint: &str,
    rule: &str,
) -> serde_json::Value {
    wait_for_run_after(admin, endpoint, rule, -1).await
}

/// `id` of the newest run in a rule's history, or 0 when none exists yet.
pub async fn latest_run_id(admin: &reqwest::Client, endpoint: &str, rule: &str) -> i64 {
    let url = format!("{endpoint}/_/api/admin/jobs/replication:{rule}/runs");
    let h: serde_json::Value = admin.get(&url).send().await.unwrap().json().await.unwrap();
    h["runs"]
        .as_array()
        .and_then(|r| r.iter().filter_map(|x| x["id"].as_i64()).max())
        .unwrap_or(0)
}

/// Like [`wait_for_run`] but only accepts a run with `id > after_id` — the
/// baseline that makes back-to-back run-now assertions race-free.
pub async fn wait_for_run_after(
    admin: &reqwest::Client,
    endpoint: &str,
    rule: &str,
    after_id: i64,
) -> serde_json::Value {
    let url = format!("{endpoint}/_/api/admin/jobs/replication:{rule}/runs");
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        let h: serde_json::Value = admin.get(&url).send().await.unwrap().json().await.unwrap();
        if let Some(run) = h["runs"].as_array().and_then(|r| {
            r.iter()
                .max_by_key(|x| x["id"].as_i64().unwrap_or(i64::MIN))
        }) {
            let id = run["id"].as_i64().unwrap_or(0);
            let st = run["status"].as_str().unwrap_or("");
            // Settled = no longer active. A list of final statuses missed
            // each new one (`deferred`) and waited for the next run.
            if id > after_id && !matches!(st, "" | "idle" | "running" | "queued" | "cancelling") {
                return run.clone();
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "new run (id > {after_id}) for rule '{rule}' did not settle in 60s; last history: {h}"
        );
        sleep(Duration::from_millis(200)).await;
    }
}

/// Poll a job's run history until the run `run_id` reaches a terminal status,
/// then return that run-history row. `job` is the unified job id
/// (`lifecycle:<rule>`, `replication:<rule>`).
pub async fn wait_for_job_run(
    admin: &reqwest::Client,
    endpoint: &str,
    job: &str,
    run_id: i64,
) -> serde_json::Value {
    let url = format!("{endpoint}/_/api/admin/jobs/{job}/runs");
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        let h: serde_json::Value = admin.get(&url).send().await.unwrap().json().await.unwrap();
        if let Some(run) = h["runs"]
            .as_array()
            .and_then(|r| r.iter().find(|x| x["id"].as_i64() == Some(run_id)))
        {
            if !matches!(
                run["status"].as_str(),
                Some("running" | "queued" | "cancelling")
            ) {
                return run.clone();
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "run {run_id} of {job} did not settle in 60s; last history: {h}"
        );
        sleep(Duration::from_millis(100)).await;
    }
}

/// Fire a lifecycle rule's run-now (async: 202 + `run_id`) and wait for that
/// run to settle. Returns the run-history row (`status`, `objects_processed`,
/// `errors`, ...).
pub async fn lifecycle_run_now_and_wait(
    admin: &reqwest::Client,
    endpoint: &str,
    rule: &str,
) -> serde_json::Value {
    let resp = admin
        .post(format!(
            "{endpoint}/_/api/admin/jobs/lifecycle:{rule}/run-now"
        ))
        .send()
        .await
        .expect("run-now request");
    let code = resp.status().as_u16();
    let body: serde_json::Value = resp.json().await.unwrap_or_default();
    assert_eq!(code, 202, "lifecycle run-now must be accepted: {body}");
    assert_eq!(body["status"].as_str(), Some("running"), "{body}");
    let run_id = body["run_id"].as_i64().expect("run-now returns run_id");
    wait_for_job_run(admin, endpoint, &format!("lifecycle:{rule}"), run_id).await
}

/// Poll `GET /_/api/admin/event-outbox?limit=500` until `done(rows)` holds,
/// and return that response. The proxy answers a write before its event
/// reaches the outbox (a background writer appends it a few ms later), so
/// a test that reads the outbox after a write waits here. Panics after 10 s.
pub async fn wait_for_outbox(
    admin: &reqwest::Client,
    endpoint: &str,
    done: impl Fn(&[serde_json::Value]) -> bool,
) -> serde_json::Value {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let v: serde_json::Value = admin
            .get(format!("{endpoint}/_/api/admin/event-outbox?limit=500"))
            .send()
            .await
            .expect("outbox GET")
            .json()
            .await
            .expect("outbox JSON");
        if done(v["rows"].as_array().map(Vec::as_slice).unwrap_or(&[])) {
            return v;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the outbox never reached the expected state: {v}"
        );
        sleep(Duration::from_millis(20)).await;
    }
}

/// Root YAML that gives the outbox a reader, so the proxy records object
/// events (it skips them while nothing reads the outbox). Delivery is on,
/// to an endpoint that the hour-long tick never reaches during a test.
pub const OUTBOX_READER_YAML: &str = "event_delivery:\n  enabled: true\n  allow_local: true\n  destinations:\n    - name: never\n      type: webhook\n      url: \"http://127.0.0.1:9/never\"\n  tick_interval: 1h\n";

/// `POST /_/api/admin/jobs` `{kind, params}` as `client`: the start of
/// every one-off job.
pub async fn start_job(
    client: &reqwest::Client,
    endpoint: &str,
    kind: &str,
    params: serde_json::Value,
) -> reqwest::Response {
    client
        .post(format!("{endpoint}/_/api/admin/jobs"))
        .json(&serde_json::json!({ "kind": kind, "params": params }))
        .send()
        .await
        .unwrap()
}

/// [`start_job`] that must be accepted (202): the run id.
pub async fn start_job_ok(
    client: &reqwest::Client,
    endpoint: &str,
    kind: &str,
    params: serde_json::Value,
) -> i64 {
    let resp = start_job(client, endpoint, kind, params).await;
    let status = resp.status().as_u16();
    let body = resp.text().await.unwrap();
    assert_eq!(status, 202, "start {kind}: {body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    v["job_id"].as_i64().expect("job_id")
}

/// Wait until the browser job `id` settles; `GET /objects/jobs/:id` as
/// `client` (its owner or an admin): `{job, failures}`.
pub async fn wait_for_bulk_job(
    client: &reqwest::Client,
    endpoint: &str,
    id: i64,
) -> serde_json::Value {
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        let resp = client
            .get(format!("{endpoint}/_/api/admin/objects/jobs/{id}"))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200, "job {id}");
        let v: serde_json::Value = resp.json().await.unwrap();
        if ["completed", "failed", "cancelled"].contains(&v["job"]["status"].as_str().unwrap_or(""))
        {
            return v;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "job {id} did not settle: {v}"
        );
        sleep(Duration::from_millis(50)).await;
    }
}

/// Run a copy or move job as `client` to its end and return its outcome in
/// one shape: `status`, `succeeded`, `failed`, `skipped`, `deleted`,
/// `in_place`, `failures` (`source_key`, `dest_key`, `error`).
pub async fn run_transfer(
    client: &reqwest::Client,
    ep: &str,
    op: &str,
    body: serde_json::Value,
) -> serde_json::Value {
    let id = start_job_ok(client, ep, op, body).await;
    let done = wait_for_bulk_job(client, ep, id).await;
    let job = &done["job"];
    let failures: Vec<serde_json::Value> = done["failures"]
        .as_array()
        .expect("failures")
        .iter()
        .map(|f| serde_json::json!({ "source_key": f["key"], "dest_key": f["detail"], "error": f["error"] }))
        .collect();
    serde_json::json!({
        "status": job["status"],
        "succeeded": job["objects_done"],
        "failed": job["objects_failed"],
        "skipped": job["objects_skipped"],
        "deleted": job["objects_deleted"],
        "in_place": job["objects_in_place"],
        "failures": failures,
    })
}
