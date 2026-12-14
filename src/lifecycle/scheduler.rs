// SPDX-License-Identifier: BUSL-1.1

//! Conservative lifecycle scheduler.

use crate::api::handlers::AppState;
use crate::background::parse_duration_or;
use crate::config::SharedConfig;
use crate::config_db::job_store::RuleKind;
use crate::config_db::JobsDb;
use crate::config_sections::{JobsConfig, LeaseTiming, LifecycleConfig};
use crate::coordination::{CoordinationLease, DynCoordinationLease};
use crate::jobs::{Kind, RuleLease};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use tracing::{debug, info, warn};

const DEFAULT_TICK: Duration = Duration::from_secs(3600);
const MIN_TICK: Duration = Duration::from_secs(60);
/// How often the scheduler checks which rules are due. The tick is how
/// often a RULE runs (its `next_due_at` = the end of its last run plus one
/// tick); the scheduler wakes far more often, so a rule runs at most one
/// check after it is due. Before, the loop slept a whole tick: the first
/// check after a boot came one tick late, and a run-now that moved a
/// rule's due time could delay its next run by up to two ticks.
const CHECK_INTERVAL: Duration = Duration::from_secs(30);

/// PURE: how long the scheduler sleeps between two checks.
fn check_interval(tick: Duration) -> Duration {
    tick.min(CHECK_INTERVAL)
}
// Lifecycle leases default to 5x maintenance's (`LeaseTiming::LIFECYCLE`,
// 300s/60s): lifecycle wakes at most once a minute (MIN_TICK) and typically
// hourly (DEFAULT_TICK), and one run does full prefix scans + deletes, so a
// longer TTL keeps the lease alive across a slow run without a peer stealing
// it mid-flight. The tradeoff: a crashed holder blocks a peer for up to one
// TTL. `advanced.jobs` overrides it.

pub fn spawn_scheduler(
    config: SharedConfig,
    db: Arc<Mutex<JobsDb>>,
    state: Arc<AppState>,
    lease: Arc<DynCoordinationLease<'static>>,
) -> tokio::task::JoinHandle<()> {
    let instance_id = format!("lifecycle-scheduler:{}", uuid::Uuid::new_v4());
    crate::background::spawn_supervised("lifecycle-scheduler", move || {
        let (config, db, state, instance_id, coordination) = (
            config.clone(),
            db.clone(),
            state.clone(),
            instance_id.clone(),
            lease.clone(),
        );
        async move {
            info!("Lifecycle scheduler started: instance_id={}", instance_id);
            loop {
                let tick = {
                    let cfg = config.read().await;
                    scheduler_tick(&cfg.lifecycle)
                };
                tokio::time::sleep(check_interval(tick)).await;

                let (lifecycle, lease) = {
                    let cfg = config.read().await;
                    (cfg.lifecycle.clone(), lease_timing(&cfg.jobs))
                };
                if lifecycle.enabled {
                    let plane = Plane {
                        db: &db,
                        lease: &coordination,
                        owner: &instance_id,
                    };
                    run_due_rules(&lifecycle, &config, lease, plane, &state).await;
                } else {
                    debug!("Lifecycle scheduler skipped: global lifecycle disabled");
                }
            }
        }
    })
}

/// Whether `rule` (from the tick's snapshot) is still the live rule, under a
/// live lifecycle that is on. One rule of a tick can run for hours; the
/// operator can delete, disable or edit a later rule meanwhile.
async fn rule_is_live(live: &SharedConfig, rule: &crate::config_sections::LifecycleRule) -> bool {
    let cfg = live.read().await;
    cfg.lifecycle.enabled && super::planner::claimed_rule_is_current(rule, &cfg.lifecycle.rules)
}

/// Where the scheduler keeps its state and takes its rule leases.
#[derive(Clone, Copy)]
struct Plane<'a> {
    db: &'a Arc<Mutex<JobsDb>>,
    lease: &'a Arc<DynCoordinationLease<'static>>,
    owner: &'a str,
}

impl Plane<'_> {
    async fn release(&self, rule: &str) {
        let _ = self.lease.release(Kind::Lifecycle, rule, self.owner).await;
    }
}

async fn run_due_rules(
    lifecycle: &LifecycleConfig,
    live: &SharedConfig,
    lease: LeaseTiming,
    plane: Plane<'_>,
    state: &Arc<AppState>,
) {
    // Duplicate names share one `job_rules` row (found by name): the second
    // rule is silently starved and both corrupt the cursor — skip the WHOLE set.
    let dup_names =
        super::planner::duplicate_rule_names(lifecycle.rules.iter().filter(|r| r.enabled));
    for rule in lifecycle.rules.iter().filter(|rule| rule.enabled) {
        if dup_names.contains(&rule.name) {
            warn!(
                "Lifecycle scheduler skipping rule '{}': name is duplicated across enabled rules \
                 (state/cursor/lease are keyed by name)",
                rule.name
            );
            continue;
        }
        // Config-time fatal gate: a rule that can NEVER run (delete/transition
        // missing·invalid·out-of-range expire_after, retain-newest count=0,
        // bad globs/durations) is skipped here — not run-and-failed every
        // tick (the origin of the recurring Jobs-FAILED row). The same fn is
        // enforced at /config/apply + `config lint`, so a new bad config is
        // rejected before it reaches the scheduler; this guard is the
        // defence for a rule already present in a YAML file at startup.
        let fatal = super::planner::lifecycle_rule_errors(rule);
        if !fatal.is_empty() {
            warn!(
                "Lifecycle scheduler skipping invalid rule '{}': {}",
                rule.name,
                fatal.join("; ")
            );
            continue;
        }
        // Before the state row and the lease: a deleted rule must not get its
        // state row back.
        if !rule_is_live(live, rule).await {
            debug!(
                "Lifecycle scheduler skipping rule '{}': it changed after the tick started",
                rule.name
            );
            continue;
        }
        let now = super::current_unix_seconds();
        let due = {
            let db_guard = plane.db.lock().await;
            // A rule seen for the first time runs one tick from now, not at
            // once: the operator has a tick to preview it (#6).
            let first_due = super::first_due_at(now, scheduler_tick(lifecycle).as_secs() as i64);
            if let Err(err) =
                db_guard
                    .jobs()
                    .rule_ensure(RuleKind::Lifecycle, &rule.name, first_due)
            {
                warn!(
                    "Lifecycle scheduler could not initialise state for rule '{}': {}",
                    rule.name, err
                );
                false
            } else {
                match db_guard.jobs().rule_state(RuleKind::Lifecycle, &rule.name) {
                    Ok(Some(st)) if st.paused => {
                        debug!("Lifecycle scheduler skipped paused rule '{}'", rule.name);
                        crate::jobs::deferral::set(RuleKind::Lifecycle, &rule.name, None);
                        false
                    }
                    Ok(Some(st)) => st.next_due_at <= now,
                    Ok(None) => true,
                    Err(err) => {
                        warn!(
                            "Lifecycle scheduler could not load state for rule '{}': {}",
                            rule.name, err
                        );
                        false
                    }
                }
            }
        };
        if !due {
            continue;
        }
        // The cross-instance arbiter: one node runs the rule.
        match plane
            .lease
            .try_acquire(
                Kind::Lifecycle,
                &rule.name,
                plane.owner,
                now,
                lease.ttl_secs,
            )
            .await
        {
            Ok(true) => {}
            Ok(false) => {
                debug!("Lifecycle scheduler skipped busy rule '{}'", rule.name);
                continue;
            }
            Err(err) => {
                warn!(
                    "Lifecycle scheduler could not acquire lease for rule '{}': {}",
                    rule.name, err
                );
                continue;
            }
        }
        // Again under the lease: only the lease makes a delete refuse, so a
        // change between the first check and the lease is visible now.
        if !rule_is_live(live, rule).await {
            info!(
                "Lifecycle scheduler skipping rule '{}': it changed after the tick started",
                rule.name
            );
            plane.release(&rule.name).await;
            continue;
        }

        // Source AND transition destination: a transition PUT landing on
        // a gated bucket is the racing write the gate exists to stop.
        if let Some(why) = super::planner::rule_write_targets(rule)
            .into_iter()
            .find_map(|(b, kind)| state.write_gate.blocked(b, kind))
        {
            // Shown on the rule's Jobs row; logged once, not every check.
            if crate::jobs::deferral::set(
                RuleKind::Lifecycle,
                &rule.name,
                Some(maintenance_deferral(&why)),
            ) {
                warn!("Lifecycle scheduler deferring rule '{}': {why}", rule.name);
            }
            // Release the just-acquired lease — leaking it blocks run-now
            // for a full TTL after the maintenance window.
            plane.release(&rule.name).await;
            continue;
        }
        // A backend of the rule is gated (unreachable, or its credentials
        // are refused): the run would send its whole scan to a backend that
        // cannot answer, and keep it gated. The rule stays due and runs
        // on a tick after the backend recovers.
        let check = crate::maintenance::gate::BackendCheck::new(
            state.clone(),
            live.clone(),
            super::planner::rule_write_buckets(rule)
                .into_iter()
                .map(String::from)
                .collect(),
            Vec::new(),
        );
        if let Some(why) = check.gated() {
            if crate::jobs::deferral::set(
                RuleKind::Lifecycle,
                &rule.name,
                Some(format!("{why}; the rule runs when the backend recovers")),
            ) {
                warn!("Lifecycle scheduler deferring rule '{}': {why}", rule.name);
            }
            plane.release(&rule.name).await;
            continue;
        }

        info!("Lifecycle scheduler running rule '{}'", rule.name);
        let engine = state.engine.load().clone();
        match super::run_rule(
            plane.db.clone(),
            &engine,
            rule,
            lifecycle.max_failures_retained,
            "scheduler",
            scheduler_tick(lifecycle).as_secs() as i64,
            Some(RuleLease {
                coordination: plane.lease.clone(),
                owner: plane.owner.to_string(),
                ttl_secs: lease.ttl_secs,
                heartbeat_secs: lease.heartbeat_secs,
            }),
            Some(state.write_gate.clone()),
        )
        .await
        {
            Ok(outcome) if outcome.errors == 0 => {
                info!(
                    "Lifecycle rule '{}' completed: affected={} scanned={}",
                    rule.name, outcome.objects_affected, outcome.objects_scanned
                );
            }
            Ok(outcome) => {
                warn!(
                    "Lifecycle rule '{}' completed with {} errors (affected={}, scanned={})",
                    rule.name, outcome.errors, outcome.objects_affected, outcome.objects_scanned
                );
            }
            Err(err) => warn!("Lifecycle rule '{}' failed: {}", rule.name, err),
        }
        plane.release(&rule.name).await;
    }
}

/// The deferral a rule's row shows while a maintenance job gates one of
/// its write buckets. Run-now refuses with the same words.
/// The deferral note of a rule whose write bucket is blocked (`why`, from
/// `WriteGate::write_blocked`).
pub(crate) fn maintenance_deferral(why: &str) -> String {
    format!("{why}; the rule runs when it ends")
}

pub(crate) fn scheduler_tick(lifecycle: &LifecycleConfig) -> Duration {
    parse_duration_or(
        &lifecycle.tick_interval,
        DEFAULT_TICK,
        MIN_TICK,
        "lifecycle.tick_interval",
    )
}

/// The lifecycle lease timing: `advanced.jobs`, else `LeaseTiming::LIFECYCLE`.
pub(crate) fn lease_timing(jobs: &JobsConfig) -> LeaseTiming {
    jobs.lease_timing(LeaseTiming::LIFECYCLE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::DynStorageBackend;

    #[test]
    fn scheduler_tick_uses_configured_duration() {
        let cfg = LifecycleConfig {
            tick_interval: "2h".to_string(),
            ..LifecycleConfig::default()
        };
        assert_eq!(scheduler_tick(&cfg), Duration::from_secs(7200));
    }

    #[test]
    fn scheduler_tick_clamps_too_small_duration() {
        let cfg = LifecycleConfig {
            tick_interval: "1s".to_string(),
            ..LifecycleConfig::default()
        };
        assert_eq!(scheduler_tick(&cfg), MIN_TICK);
    }

    #[test]
    fn scheduler_tick_falls_back_on_invalid_duration() {
        let cfg = LifecycleConfig {
            tick_interval: "wat".to_string(),
            ..LifecycleConfig::default()
        };
        assert_eq!(scheduler_tick(&cfg), DEFAULT_TICK);
    }

    // ── The scheduler loop over a real engine (filesystem) + jobs DB ──

    struct Env {
        state: Arc<AppState>,
        db: Arc<Mutex<JobsDb>>,
        _data: tempfile::TempDir,
    }

    async fn env() -> Env {
        let data = tempfile::tempdir().unwrap();
        let config = crate::config::Config::default();
        let backend: Box<crate::storage::DynStorageBackend<'static>> = DynStorageBackend::new_box(
            crate::storage::FilesystemBackend::new(data.path().to_path_buf())
                .await
                .unwrap(),
        );
        let engine = crate::deltaglider::DeltaGliderEngine::new_with_backend(
            Arc::new(backend),
            &config,
            None,
        );
        let state = Arc::new(AppState {
            engine: arc_swap::ArcSwap::from_pointee(engine),
            multipart: Arc::new(crate::multipart::MultipartStore::new(
                config.max_object_size_bytes(),
                &config.tuning,
            )),
            metrics: Arc::new(crate::metrics::Metrics::new()),
            census: None,
            reference_lock: None,
            config_db: None,
            jobs_db: None,
            write_gate: Arc::new(crate::maintenance::gate::WriteGate::new()),
            maintenance_notify: Arc::new(tokio::sync::Notify::new()),
            backend_capabilities: Default::default(),
            backend_health: Default::default(),
            encryption_witness: None,
            config_db_key_mismatch: false,
            coordination: Default::default(),
        });
        let db = Arc::new(Mutex::new(JobsDb::in_memory("test").unwrap()));
        Env {
            state,
            db,
            _data: data,
        }
    }

    /// A lifecycle section with one rule per `(name, bucket)`, each deleting
    /// everything under `old/` older than 1 ms.
    fn lifecycle(rules: &[(&str, &str)]) -> LifecycleConfig {
        let mut yaml = String::from("enabled: true\ntick_interval: 1h\nrules:\n");
        for (name, bucket) in rules {
            yaml.push_str(&format!(
                "  - name: {name}\n    enabled: true\n    bucket: {bucket}\n    prefix: old/\n    \
                 action: delete\n    expire_after: 1ms\n"
            ));
        }
        serde_yaml::from_str(&yaml).unwrap()
    }

    async fn seed(env: &Env, bucket: &str) {
        let engine = env.state.engine.load();
        engine.create_bucket(bucket).await.unwrap();
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                bucket,
                "old/a.txt",
                b"expired",
                None,
                Default::default(),
            )
            .await
            .unwrap();
        // The planner judges age by the wall clock; a paused tokio sleep
        // passes no real time, so the object would be younger than 1 ms.
        std::thread::sleep(Duration::from_millis(5));
    }

    async fn latest_run(env: &Env, rule: &str) -> Option<crate::config_db::job_store::JobRun> {
        let db = env.db.lock().await;
        db.jobs()
            .rule_latest_run(RuleKind::Lifecycle, rule)
            .unwrap()
    }

    /// The rule's newest run once it settled. The wall-clock bound only
    /// stops a hang; no assertion reads the time.
    async fn settled_run(env: &Env, rule: &str) -> crate::config_db::job_store::JobRun {
        let hang = std::time::Instant::now() + Duration::from_secs(120);
        loop {
            if let Some(run) = latest_run(env, rule)
                .await
                .filter(|r| r.status.is_terminal())
            {
                return run;
            }
            assert!(
                std::time::Instant::now() < hang,
                "hang: the run never settled"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Make `rule` due now (a rule the scheduler has not seen yet is due
    /// only one tick later).
    async fn due(env: &Env, rule: &str) {
        let db = env.db.lock().await;
        let now = crate::lifecycle::current_unix_seconds();
        db.jobs()
            .rule_ensure(RuleKind::Lifecycle, rule, now - 1)
            .unwrap();
    }

    async fn exists(env: &Env, bucket: &str) -> bool {
        env.state
            .engine
            .load()
            .head(bucket, "old/a.txt")
            .await
            .is_ok()
    }

    fn local_lease(env: &Env) -> Arc<DynCoordinationLease<'static>> {
        DynCoordinationLease::new_arc(crate::coordination::LocalLease::new(env.db.clone()))
    }

    async fn run(env: &Env, cfg: &LifecycleConfig) {
        run_with_live(env, cfg, cfg).await;
    }

    /// One tick over the `snapshot`, while the live config holds `live`.
    async fn run_with_live(env: &Env, snapshot: &LifecycleConfig, live: &LifecycleConfig) {
        let live = crate::config::Config {
            lifecycle: live.clone(),
            ..Default::default()
        }
        .into_shared();
        let lease = local_lease(env);
        let plane = Plane {
            db: &env.db,
            lease: &lease,
            owner: "sched-test",
        };
        run_due_rules(snapshot, &live, LeaseTiming::LIFECYCLE, plane, &env.state).await;
    }

    /// B008: a tick runs its rules one after another from a snapshot, and
    /// one rule can run for hours. A rule deleted, disabled or edited in that
    /// time, or lifecycle turned off, must not run from the snapshot.
    #[tokio::test]
    async fn a_rule_changed_after_the_snapshot_does_not_run() {
        let env = env().await;
        for (i, case) in ["deleted", "disabled", "edited", "lifecycle-off"]
            .iter()
            .enumerate()
        {
            let bucket = format!("sched-stale-{i}");
            seed(&env, &bucket).await;
            let snapshot = lifecycle(&[(&format!("sched-stale-rule-{i}"), &bucket)]);
            let mut live = snapshot.clone();
            match *case {
                "deleted" => live.rules.clear(),
                "disabled" => live.rules[0].enabled = false,
                "edited" => live.rules[0].expire_after = Some("30d".into()),
                _ => live.enabled = false,
            }
            run_with_live(&env, &snapshot, &live).await;
            assert!(
                exists(&env, &bucket).await,
                "a {case} rule ran from the tick's snapshot"
            );
        }
    }

    /// A due rule runs, releases its lease, and is not due again until one
    /// tick later.
    #[tokio::test]
    async fn a_due_rule_runs_then_waits_one_tick() {
        let env = env().await;
        seed(&env, "sched-due").await;
        let cfg = lifecycle(&[("sched-due-rule", "sched-due")]);
        due(&env, "sched-due-rule").await;
        run(&env, &cfg).await;
        assert!(
            !exists(&env, "sched-due").await,
            "the expired object is deleted"
        );
        let db = env.db.lock().await;
        let st = db
            .jobs()
            .rule_state(RuleKind::Lifecycle, "sched-due-rule")
            .unwrap()
            .unwrap();
        assert_eq!(
            st.last_status,
            Some(crate::config_db::job_store::RunStatus::Completed),
            "{st:?}"
        );
        let now = crate::lifecycle::current_unix_seconds();
        assert!(
            st.next_due_at >= now + 3600 - 5,
            "the next run is one tick away: {st:?}"
        );
        assert!(
            db.jobs()
                .rule_lease_acquire(RuleKind::Lifecycle, "sched-due-rule", "other", now, 60)
                .unwrap(),
            "the scheduler released its lease"
        );
        db.jobs()
            .rule_lease_release(RuleKind::Lifecycle, "sched-due-rule", "other")
            .unwrap();
        drop(db);

        // Not due: a new expired object stays.
        seed(&env, "sched-due").await;
        run(&env, &cfg).await;
        assert!(
            exists(&env, "sched-due").await,
            "a rule that is not due does not run"
        );
    }

    #[tokio::test]
    async fn a_paused_rule_is_skipped() {
        let env = env().await;
        seed(&env, "sched-paused").await;
        {
            let db = env.db.lock().await;
            let now = crate::lifecycle::current_unix_seconds();
            db.jobs()
                .rule_ensure(RuleKind::Lifecycle, "sched-paused-rule", now)
                .unwrap();
            db.jobs()
                .rule_set_paused(RuleKind::Lifecycle, "sched-paused-rule", true)
                .unwrap();
        }
        run(&env, &lifecycle(&[("sched-paused-rule", "sched-paused")])).await;
        assert!(
            exists(&env, "sched-paused").await,
            "a paused rule deletes nothing"
        );
    }

    /// A rule whose bucket a maintenance job gates is deferred, and its
    /// lease is released so run-now is not blocked for a TTL.
    #[tokio::test]
    async fn a_maintenance_gated_bucket_defers_the_rule_and_frees_the_lease() {
        let env = env().await;
        seed(&env, "sched-gated").await;
        env.state.write_gate.set_busy("sched-gated");
        let cfg = lifecycle(&[("sched-gated-rule", "sched-gated")]);
        due(&env, "sched-gated-rule").await;
        run(&env, &cfg).await;
        assert_eq!(
            crate::jobs::deferral::get(RuleKind::Lifecycle, "sched-gated-rule").as_deref(),
            Some(
                maintenance_deferral(&env.state.write_gate.write_blocked("sched-gated").unwrap())
                    .as_str()
            ),
            "#13: the row can say why the rule did not run"
        );
        assert!(
            exists(&env, "sched-gated").await,
            "deferred: nothing deleted"
        );
        {
            let db = env.db.lock().await;
            let now = crate::lifecycle::current_unix_seconds();
            assert!(
                db.jobs()
                    .rule_lease_acquire(RuleKind::Lifecycle, "sched-gated-rule", "other", now, 60)
                    .unwrap(),
                "the deferred rule's lease is free"
            );
            db.jobs()
                .rule_lease_release(RuleKind::Lifecycle, "sched-gated-rule", "other")
                .unwrap();
            let st = db
                .jobs()
                .rule_state(RuleKind::Lifecycle, "sched-gated-rule")
                .unwrap()
                .unwrap();
            assert!(
                st.last_run_at.is_none_or(|t| t == 0),
                "no run recorded: {st:?}"
            );
        }
        env.state.write_gate.clear("sched-gated");
        run(&env, &cfg).await;
        assert!(
            !exists(&env, "sched-gated").await,
            "runs once the gate clears"
        );
        assert_eq!(
            crate::jobs::deferral::get(RuleKind::Lifecycle, "sched-gated-rule"),
            None,
            "a run clears the deferral"
        );
    }

    /// jobs-13: a rule whose bucket's backend the health gate closed (an
    /// unreachable backend) ran its whole scan against that backend. It is
    /// deferred like a maintenance-gated rule, and runs once the backend is
    /// healthy again.
    #[tokio::test]
    async fn a_health_gated_backend_defers_the_rule() {
        use crate::coordination::health::HealthVerdict;
        let env = env().await;
        seed(&env, "sched-health").await;
        let cfg = lifecycle(&[("sched-health-rule", "sched-health")]);
        let full = crate::config::Config {
            lifecycle: cfg.clone(),
            ..Default::default()
        };
        let (name, def) = full.effective_backend_for_bucket("sched-health").unwrap();
        let verdict = |v| env.state.backend_health.set(&name, def, v);
        due(&env, "sched-health-rule").await;
        verdict(HealthVerdict::Unreachable {
            detail: "connection refused".into(),
        });
        run(&env, &cfg).await;
        assert!(
            exists(&env, "sched-health").await,
            "deferred: nothing deleted"
        );
        {
            let db = env.db.lock().await;
            let now = crate::lifecycle::current_unix_seconds();
            assert!(
                db.jobs()
                    .rule_lease_acquire(RuleKind::Lifecycle, "sched-health-rule", "other", now, 60)
                    .unwrap(),
                "the deferred rule's lease is free"
            );
            db.jobs()
                .rule_lease_release(RuleKind::Lifecycle, "sched-health-rule", "other")
                .unwrap();
        }
        verdict(HealthVerdict::Healthy);
        run(&env, &cfg).await;
        assert!(
            !exists(&env, "sched-health").await,
            "runs once the backend is healthy"
        );
    }

    /// Another holder's live lease: the scheduler skips the rule.
    #[tokio::test]
    async fn a_rule_leased_elsewhere_is_skipped() {
        let env = env().await;
        seed(&env, "sched-leased").await;
        {
            let db = env.db.lock().await;
            let now = crate::lifecycle::current_unix_seconds();
            db.jobs()
                .rule_ensure(RuleKind::Lifecycle, "sched-leased-rule", now)
                .unwrap();
            assert!(db
                .jobs()
                .rule_lease_acquire(RuleKind::Lifecycle, "sched-leased-rule", "peer", now, 300)
                .unwrap());
        }
        run(&env, &lifecycle(&[("sched-leased-rule", "sched-leased")])).await;
        assert!(exists(&env, "sched-leased").await);
    }

    /// Duplicate names and a rule that can never run are skipped; a valid
    /// rule next to them still runs.
    #[tokio::test]
    async fn duplicate_and_invalid_rules_are_skipped() {
        let env = env().await;
        seed(&env, "sched-dup").await;
        seed(&env, "sched-bad").await;
        seed(&env, "sched-ok").await;
        let mut cfg = lifecycle(&[
            ("sched-dup-rule", "sched-dup"),
            ("sched-dup-rule", "sched-dup"),
            ("sched-bad-rule", "sched-bad"),
            ("sched-ok-rule", "sched-ok"),
        ]);
        cfg.rules[2].expire_after = None;
        for rule in ["sched-dup-rule", "sched-bad-rule", "sched-ok-rule"] {
            due(&env, rule).await;
        }
        run(&env, &cfg).await;
        assert!(exists(&env, "sched-dup").await, "duplicated names: skipped");
        assert!(exists(&env, "sched-bad").await, "no expire_after: skipped");
        assert!(!exists(&env, "sched-ok").await, "the valid rule runs");
    }

    /// #6: a rule the scheduler sees for the first time does not run on
    /// that check: its first run is one tick later.
    #[tokio::test]
    async fn a_new_rule_does_not_run_before_its_first_tick() {
        let env = env().await;
        seed(&env, "sched-new").await;
        let cfg = lifecycle(&[("sched-new-rule", "sched-new")]);
        run(&env, &cfg).await;
        assert!(
            exists(&env, "sched-new").await,
            "a new rule deleted on the first check"
        );
        let st = env
            .db
            .lock()
            .await
            .jobs()
            .rule_state(RuleKind::Lifecycle, "sched-new-rule")
            .unwrap()
            .unwrap();
        let now = crate::lifecycle::current_unix_seconds();
        assert!(
            (now + 3600 - 5..=now + 3600).contains(&st.next_due_at),
            "first due one tick later: {st:?}"
        );
    }

    #[test]
    fn the_scheduler_checks_more_often_than_a_tick() {
        assert_eq!(check_interval(Duration::from_secs(3600)), CHECK_INTERVAL);
        assert_eq!(
            check_interval(Duration::from_secs(10)),
            Duration::from_secs(10)
        );
    }

    /// #11: the first check after a boot comes one check interval later,
    /// not one tick; and a rule whose due time passes between two ticks
    /// runs at the next check. Virtual time.
    #[tokio::test(start_paused = true)]
    async fn a_due_rule_runs_at_the_first_check_after_boot() {
        let env = env().await;
        seed(&env, "sched-boot").await;
        due(&env, "sched-boot-rule").await;
        let config = crate::config::Config {
            lifecycle: lifecycle(&[("sched-boot-rule", "sched-boot")]),
            ..Default::default()
        };
        let shared: crate::config::SharedConfig = Arc::new(tokio::sync::RwLock::new(config));
        let task = spawn_scheduler(shared, env.db.clone(), env.state.clone(), local_lease(&env));
        tokio::time::sleep(CHECK_INTERVAL + Duration::from_secs(1)).await;
        assert!(
            latest_run(&env, "sched-boot-rule").await.is_some(),
            "the first check after boot runs a due rule (not one tick later)"
        );
        let run = settled_run(&env, "sched-boot-rule").await;
        assert_eq!(run.counters.deleted, 1, "{run:?}");
        assert!(!exists(&env, "sched-boot").await);
        task.abort();
    }

    /// The spawned loop checks on its interval and runs due rules; with
    /// lifecycle disabled it runs nothing. Virtual time: the minimum tick is
    /// 60 s.
    #[tokio::test(start_paused = true)]
    async fn the_spawned_scheduler_runs_rules_each_tick_while_enabled() {
        let env = env().await;
        seed(&env, "sched-loop").await;
        let mut disabled = lifecycle(&[("sched-loop-rule", "sched-loop")]);
        disabled.enabled = false;
        let config = crate::config::Config {
            lifecycle: disabled,
            ..Default::default()
        };
        let shared: crate::config::SharedConfig = Arc::new(tokio::sync::RwLock::new(config));
        // Due now: the clock of `next_due_at` is the wall clock, which the
        // virtual time of this test does not move.
        due(&env, "sched-loop-rule").await;
        let task = spawn_scheduler(
            shared.clone(),
            env.db.clone(),
            env.state.clone(),
            local_lease(&env),
        );
        tokio::time::sleep(Duration::from_secs(3601)).await;
        assert!(exists(&env, "sched-loop").await, "disabled: no run");
        assert!(latest_run(&env, "sched-loop-rule").await.is_none());
        shared.write().await.lifecycle.enabled = true;
        tokio::time::sleep(CHECK_INTERVAL + Duration::from_secs(1)).await;
        assert!(
            latest_run(&env, "sched-loop-rule").await.is_some(),
            "the next check runs the rule"
        );
        let run = settled_run(&env, "sched-loop-rule").await;
        assert_eq!(run.counters.deleted, 1, "{run:?}");
        assert!(!exists(&env, "sched-loop").await);
        task.abort();
    }
}
