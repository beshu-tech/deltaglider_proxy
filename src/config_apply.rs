// SPDX-License-Identifier: BUSL-1.1

//! Config mutation seam for BACKGROUND tasks.
//!
//! The admin API mutates config inside its handlers (where it has
//! `AdminState`); background workers — today, migrate jobs that stage a
//! transient route and flip a bucket's backend — need the same
//! "mutate → rebuild engine → persist" transaction without `AdminState`.
//! Verified: the engine rebuild needs only `AppState.engine` +
//! `AppState.metrics`, so this seam carries `Arc<AppState>` and the
//! resolved config-file path (the SAME path the admin API persists to —
//! resolved once in main and shared, never re-derived, so a worker can't
//! write to a different file than the operator's apply does).
//!
//! The mutation runs through the SAME transition as every admin write
//! (`crate::api::admin::config::apply_config_transition`) in its
//! background scope: the gates and the engine rebuild run, the steps that
//! need admin-side state are skipped, and a change that needs one of them
//! is refused (see `TransitionCtx::Background`).

use crate::config_db::job_store::RuleKind;
use crate::jobs::LiveRules;
use std::sync::Arc;

use crate::api::handlers::AppState;
use crate::config::{Config, SharedConfig};
use crate::deltaglider::DynEngine;

/// Build an engine from `cfg` WITHOUT installing it. The admin transition
/// builds in its pre-commit phase and installs last (review 4 config-1).
pub async fn build_engine(app: &AppState, cfg: &Config) -> Result<DynEngine, String> {
    // The new engine shares the encryption-policy slots of the running
    // one, so the runs that drain on the old engine follow the per-bucket
    // policy it publishes at install (issue #116 review D).
    let running = app.engine.load();
    let policies = running.encryption_policies();
    // The sync client keeps the coordination bucket it started with until a
    // restart, so a changed or cleared `config_sync_bucket` must not open
    // that bucket to clients: the new engine reserves both.
    let still_reserved: Vec<String> = running
        .bucket_policy_registry()
        .reserved_buckets()
        .map(str::to_owned)
        .collect();
    drop(running);
    let mut new_engine = DynEngine::new_sharing(cfg, Some(app.metrics.clone()), policies)
        .await
        .map_err(|e| e.to_string())?;
    for bucket in &still_reserved {
        new_engine = new_engine.with_reserved_bucket(bucket);
    }
    // Re-attach the usage counter, the cross-instance reference lock and
    // the RAM budget of request bodies (one per process, carried by the
    // running engine) — a rebuild must not drop any.
    let memory = app.engine.load().memory_budget().clone();
    Ok(new_engine
        .with_census(app.census.clone())
        .with_reference_lock(app.reference_lock.clone())
        .with_memory_budget(memory))
}

/// Drop the runtime rows (state, cursor, lease, run history, failures,
/// parity) of every replication and lifecycle rule that `cfg` does not
/// name. A rule removed or renamed in the YAML (an apply, IaC) kept its
/// rows forever: only a rule delete through the admin API dropped them.
/// Runs after every config apply and at boot. Never fails the caller: a
/// failed purge leaves rows that the next apply or boot drops.
///
/// It also publishes the live rules: a run of a rule that changed or went
/// stops at its next check (`jobs::Control`). A rule that only changed its
/// name keeps its rows, so a paused rule stays paused; a name and a
/// definition changed in one apply are a new rule.
pub fn reconcile_job_rules(db: &crate::config_db::JobsDb, cfg: &Config) {
    let live = LiveRules::of_config(cfg);
    let before = db
        .live_rules
        .replace(Some(live.clone()))
        .filter(|_| !db.rename_failed.take())
        .unwrap_or_else(|| LiveRules::remembered(db));
    let moves = before.renames(&live);
    let renamed = db.jobs().rules_rename(&moves);
    match &renamed {
        Ok(()) => {
            for m in &moves {
                tracing::info!("{} rule '{}' is now '{}'", m.kind.as_str(), m.from, m.to);
            }
        }
        Err(e) => {
            tracing::error!(
                "could not move the rows of {} renamed rule(s), the next apply or start tries again: {e}",
                moves.len()
            );
            db.rename_failed.set(true);
            for m in &moves {
                if let Err(e) = db.jobs().rule_seed_rename(m.kind, &m.from, &m.to) {
                    tracing::error!("rule '{}' does not run, its pause is unknown: {e}", m.to);
                    if let Some(live) = db.live_rules.borrow_mut().as_mut() {
                        live.forget(m.kind, &m.to);
                    }
                }
            }
        }
    }
    // These read their shared pause before they run again.
    for (kind, name) in before.removed(&live) {
        db.pauses_settled.remove(kind, name);
    }
    for m in &moves {
        db.pauses_settled.remove(m.kind, &m.from);
        db.pauses_settled.remove(m.kind, &m.to);
    }
    db.rules_changed.notify_one();
    let replication: Vec<String> = cfg
        .replication
        .rules
        .iter()
        .map(|r| r.name.clone())
        .collect();
    let lifecycle: Vec<String> = cfg.lifecycle.rules.iter().map(|r| r.name.clone()).collect();
    // The old names keep their rows until the rename succeeds.
    let purge = if renamed.is_ok() {
        vec![
            (
                "replication",
                db.jobs()
                    .rules_reconcile(RuleKind::Replication, &replication),
            ),
            (
                "lifecycle",
                db.jobs().rules_reconcile(RuleKind::Lifecycle, &lifecycle),
            ),
        ]
    } else {
        Vec::new()
    };
    for (what, result) in purge {
        match result {
            Ok(0) => {}
            Ok(n) => tracing::info!("dropped the runtime rows of {n} removed {what} rule(s)"),
            Err(e) => tracing::warn!("could not drop the rows of removed {what} rules: {e}"),
        }
    }
    if renamed.is_ok() {
        if let Err(e) = db.jobs().rules_remember(live.definitions()) {
            tracing::warn!("could not keep the rules for the next start: {e}");
        }
    }
    // A lifecycle rule enabled by this apply (or found at boot) without a
    // state row is first due one tick from now, so the Jobs page can show
    // when it first runs, and it never deletes on the next check.
    let first_due = crate::lifecycle::first_due_at(
        crate::lifecycle::current_unix_seconds(),
        crate::lifecycle::scheduler::scheduler_tick(&cfg.lifecycle).as_secs() as i64,
    );
    for rule in cfg.lifecycle.rules.iter().filter(|r| r.enabled) {
        if let Err(e) = db
            .jobs()
            .rule_ensure(RuleKind::Lifecycle, &rule.name, first_due)
        {
            tracing::warn!(
                "could not schedule the first run of lifecycle rule '{}': {e}",
                rule.name
            );
        }
    }
}

/// Why `new` may not replace `old` now: it removes or renames a rule whose
/// run is active on this instance, as a rule delete refuses it.
pub(crate) fn removed_rule_runs(
    db: &crate::config_db::JobsDb,
    old: &Config,
    new: &Config,
) -> Result<Option<String>, crate::config_db::ConfigDbError> {
    let (old, new) = (LiveRules::of_config(old), LiveRules::of_config(new));
    // A swap of names removes none, but the rows of both rules move.
    let renames = old.renames(&new);
    let moved = renames
        .iter()
        .flat_map(|m| [(m.kind, m.from.as_str()), (m.kind, m.to.as_str())]);
    for (kind, name) in old.removed(&new).into_iter().chain(moved) {
        if let Some(run) = db.jobs().rule_active_run(kind, name)? {
            return Ok(Some(format!(
                "{} rule '{name}' has an active run ({}, {}), and this change removes or \
                 renames the rule. Stop the run or wait for its end, then apply again",
                kind.as_str(),
                run.id,
                run.status
            )));
        }
    }
    Ok(None)
}

/// Give the new name of each renamed rule its pause and its schedule while
/// the old config is still live; [`reconcile_job_rules`] moves the rest.
/// Returns the rules of the old config that this paused.
pub(crate) fn seed_renamed_rules(
    db: &crate::config_db::JobsDb,
    old: &Config,
    new: &Config,
) -> Result<Vec<(RuleKind, String)>, crate::config_db::ConfigDbError> {
    let mut paused = Vec::new();
    for m in LiveRules::of_config(old).renames(&LiveRules::of_config(new)) {
        if db.jobs().rule_seed_rename(m.kind, &m.from, &m.to)? {
            paused.push((m.kind, m.to));
        }
    }
    Ok(paused)
}

/// Hot-swap an engine built by [`build_engine`] into `app.engine`.
pub fn install_engine(app: &AppState, engine: DynEngine, context: &str) {
    engine.publish_encryption();
    app.engine.store(Arc::new(engine));
    tracing::info!("{}", context);
}

/// Log line of the transition that puts the old config back after a
/// failed persist.
const ROLLBACK_CONTEXT: &str = "rollback after failed persist";

#[derive(Clone)]
pub struct ConfigMutator {
    pub config: SharedConfig,
    pub app: Arc<AppState>,
    /// The config file every successful mutation persists to. Resolved
    /// once in main; identical to the admin API's persistence target.
    pub persist_path: String,
}

impl ConfigMutator {
    /// Write-lock the config, apply `mutate`, rebuild the engine, persist.
    ///
    /// Rollback contract: the mutation is built on a clone; if the
    /// transition refuses it (a gate, the engine build, a change only the
    /// admin API may make), nothing is swapped and the error is returned.
    /// A persist failure after a successful rebuild is warn-only: the
    /// running state is correct and a later persist (any admin apply)
    /// writes the same content.
    pub async fn mutate_and_apply(
        &self,
        context: &str,
        mutate: impl FnOnce(&mut Config),
    ) -> Result<(), String> {
        self.mutate_inner(context, mutate, false).await
    }

    /// Like [`mutate_and_apply`] but a PERSIST failure is a hard error and
    /// the whole mutation is rolled back (config restored, engine rebuilt
    /// back). Use for mutations where the FILE lagging the running state
    /// is dangerous — the migrate FLIP is the canonical case: if the file
    /// still routed the bucket to the source after a crash, the resumed
    /// cleanup phase would delete live data off a bucket clients are
    /// actively writing to.
    ///
    /// [`mutate_and_apply`]: Self::mutate_and_apply
    pub async fn mutate_and_apply_strict(
        &self,
        context: &str,
        mutate: impl FnOnce(&mut Config),
    ) -> Result<(), String> {
        self.mutate_inner(context, mutate, true).await
    }

    async fn mutate_inner(
        &self,
        context: &str,
        mutate: impl FnOnce(&mut Config),
        persist_required: bool,
    ) -> Result<(), String> {
        use crate::api::admin::{apply_config_transition, TransitionCtx};
        let ctx = || TransitionCtx::Background {
            app: &self.app,
            context,
            restoring: false,
        };
        let mut cfg = self.config.write().await;
        let rollback = cfg.clone();
        // The engine that serves `rollback`: put back as is if the engine
        // rollback below cannot rebuild it.
        let rollback_engine = self.app.engine.load_full();
        // The writer edits a masked view (config::env_mask); it is the server's own
        // (the migrate job), so it may end its `__dgmigrate_*` routes.
        let view = crate::config::env_mask::MaskedView::of(&rollback, true)
            .map_err(|e| format!("config change refused ({context}): {}", e.message()))?;
        let mut edited = view.config.clone();
        mutate(&mut edited);
        let new_cfg = view
            .finish(edited)
            .map_err(|e| format!("config change refused ({context}): {}", e.message()))?;
        new_cfg
            .check_persistable()
            .map_err(|e| format!("config change refused ({context}): {e}"))?;
        // On Err nothing changed: the old config and engine keep serving.
        apply_config_transition(ctx(), &mut cfg, new_cfg)
            .await
            .map_err(|e| format!("engine rebuild failed ({context}): {e}"))?;
        if let Err(e) = cfg.persist_to_file(&self.persist_path) {
            if persist_required {
                // Unwind fully: transition back to the old config AND engine
                // so memory and file agree again.
                let back = TransitionCtx::Background {
                    app: &self.app,
                    context: ROLLBACK_CONTEXT,
                    restoring: true,
                };
                let restore_err = apply_config_transition(back, &mut cfg, rollback.clone())
                    .await
                    .err();
                if restore_err.is_some() {
                    // The file still holds the old config: memory follows
                    // it, and so must the engine (the new one routes the
                    // way the file does not).
                    *cfg = rollback;
                    // Its policies go back into the shared slots too.
                    rollback_engine.publish_encryption();
                    self.app.engine.store(rollback_engine);
                }
                return Err(format!(
                    "config persist to '{}' failed ({context}): {e}{}",
                    self.persist_path,
                    restore_err
                        .map(|r| format!(" (and engine rollback also failed: {r})"))
                        .unwrap_or_default()
                ));
            }
            tracing::warn!(
                "config persist to '{}' failed after '{}': {} — running state is \
                 correct; the next successful persist writes the same content",
                self.persist_path,
                context,
                e
            );
        }
        if let Some(db) = &self.app.jobs_db {
            // Not under the config write lock: a task that holds the DB
            // mutex may wait for the config.
            let live = cfg.clone();
            drop(cfg);
            reconcile_job_rules(&*db.lock().await, &live);
        }
        Ok(())
    }

    /// Read-lock the live config.
    pub async fn read(&self) -> tokio::sync::RwLockReadGuard<'_, Config> {
        self.config.read().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config_db::job_store::FailureInsert;
    use std::os::unix::fs::PermissionsExt;

    fn lifecycle_rules(rules: &[(&str, &str)]) -> Config {
        let rules: String = rules
            .iter()
            .map(|(name, age)| {
                format!("    - name: {name}\n      enabled: true\n      bucket: releases\n      expire_after: {age}\n")
            })
            .collect();
        Config::from_yaml_str(&format!(
            "storage:\n  lifecycle:\n    enabled: true\n    rules:\n{rules}"
        ))
        .unwrap()
    }

    /// The same over a restart: the rule was renamed in the file while the
    /// proxy was down, or before the process could reconcile.
    #[test]
    fn a_rule_renamed_before_a_boot_stays_paused() {
        let db = crate::config_db::JobsDb::in_memory("testpass").unwrap();
        let kind = RuleKind::Lifecycle;
        reconcile_job_rules(&db, &lifecycle_rules(&[("old", "30d")]));
        db.jobs().rule_set_paused(kind, "old", true).unwrap();
        db.live_rules.replace(None);
        reconcile_job_rules(&db, &lifecycle_rules(&[("new", "30d")]));
        assert!(db.jobs().rule_state(kind, "new").unwrap().unwrap().paused);
        assert!(db.jobs().rule_state(kind, "old").unwrap().is_none());
    }

    /// Names swapped, or handed on, in one apply: the rule that was paused is
    /// paused under its new name, with its own history.
    #[test]
    fn a_swap_and_a_chain_of_names_keep_the_pause() {
        let kind = RuleKind::Lifecycle;
        for new in [[("a", "90d"), ("b", "30d")], [("b", "30d"), ("c", "90d")]] {
            for seeded in [true, false] {
                let db = crate::config_db::JobsDb::in_memory("testpass").unwrap();
                let jobs = db.jobs();
                let old = lifecycle_rules(&[("a", "30d"), ("b", "90d")]);
                let new = lifecycle_rules(&new);
                reconcile_job_rules(&db, &old);
                jobs.rule_set_paused(kind, "a", true).unwrap();
                let run = jobs.rule_run_begin(kind, "a", 1, "scheduler").unwrap();
                let why = removed_rule_runs(&db, &old, &new).unwrap();
                assert!(why.is_some(), "a run of a moving rule refuses the apply");
                let done = crate::config_db::job_store::RunStatus::Completed;
                jobs.rule_run_finish(run, done, 2, Default::default(), 3)
                    .unwrap();
                if seeded {
                    let paused = seed_renamed_rules(&db, &old, &new).unwrap();
                    assert_eq!(paused, [(kind, "b".to_string())]);
                }
                reconcile_job_rules(&db, &new);
                assert!(jobs.rule_state(kind, "b").unwrap().unwrap().paused);
                let newest = jobs.rule_latest_run(kind, "b").unwrap();
                assert_eq!(newest.map(|r| r.id), Some(run));
            }
        }
    }

    /// A rule edited into what a removed paused rule did, and the reverse.
    #[test]
    fn a_rule_that_takes_the_name_of_another_keeps_either_pause() {
        let kind = RuleKind::Lifecycle;
        for paused in ["a", "b"] {
            let db = crate::config_db::JobsDb::in_memory("testpass").unwrap();
            let old = lifecycle_rules(&[("a", "30d"), ("b", "90d")]);
            reconcile_job_rules(&db, &old);
            db.jobs().rule_set_paused(kind, paused, true).unwrap();
            reconcile_job_rules(&db, &lifecycle_rules(&[("a", "90d")]));
            assert!(db.jobs().rule_state(kind, "a").unwrap().unwrap().paused);
        }
    }

    /// The database refuses the rename: the old name keeps its rows, the new
    /// one is paused, and the next reconcile finishes the rename. Only the rename
    /// meets the trigger, so a purge of the old name would show.
    #[test]
    fn a_rename_that_fails_loses_no_pause() {
        let db = crate::config_db::JobsDb::in_memory("testpass").unwrap();
        let kind = RuleKind::Lifecycle;
        reconcile_job_rules(&db, &lifecycle_rules(&[("old", "30d")]));
        db.jobs().rule_set_paused(kind, "old", true).unwrap();
        let run = db
            .jobs()
            .rule_run_begin(kind, "old", 1, "scheduler")
            .unwrap();
        db.conn
            .execute_batch(
                "CREATE TRIGGER no_move BEFORE DELETE ON job_rules
                 WHEN OLD.name LIKE char(1) || '%'
                 BEGIN SELECT RAISE(ABORT, 'disk'); END",
            )
            .unwrap();
        let new = lifecycle_rules(&[("new", "30d")]);
        reconcile_job_rules(&db, &new);
        let paused = |name: &str| db.jobs().rule_state(kind, name).unwrap().map(|s| s.paused);
        assert_eq!((paused("old"), paused("new")), (Some(true), Some(true)));
        db.conn.execute_batch("DROP TRIGGER no_move").unwrap();
        let latest = |name: &str| db.jobs().rule_latest_run(kind, name).unwrap().map(|r| r.id);
        // An apply in the same process, without a restart.
        reconcile_job_rules(&db, &new);
        assert_eq!((paused("old"), paused("new")), (None, Some(true)));
        assert_eq!((latest("old"), latest("new")), (None, Some(run)));
    }

    /// Not even the pause reaches the new name: the rule is not live, so no
    /// run of it goes on, until a reconcile moves the rows.
    #[test]
    fn a_renamed_rule_without_its_pause_is_not_live() {
        let db = crate::config_db::JobsDb::in_memory("testpass").unwrap();
        let kind = RuleKind::Lifecycle;
        reconcile_job_rules(&db, &lifecycle_rules(&[("old", "30d")]));
        db.jobs().rule_set_paused(kind, "old", true).unwrap();
        db.conn
            .execute_batch(
                "CREATE TRIGGER no_row BEFORE INSERT ON job_rules WHEN NEW.name = 'new'
                 BEGIN SELECT RAISE(ABORT, 'disk'); END",
            )
            .unwrap();
        let new = lifecycle_rules(&[("new", "30d")]);
        let live = || db.live_rules.borrow().as_ref().unwrap().has(kind, "new");
        reconcile_job_rules(&db, &new);
        assert!(!live());
        db.conn.execute_batch("DROP TRIGGER no_row").unwrap();
        reconcile_job_rules(&db, &new);
        assert!(live());
        assert!(db.jobs().rule_state(kind, "new").unwrap().unwrap().paused);
    }

    /// One apply clones a paused rule and edits the original.
    #[test]
    fn a_paused_rule_edited_next_to_its_clone_stays_paused() {
        let db = crate::config_db::JobsDb::in_memory("testpass").unwrap();
        let kind = RuleKind::Lifecycle;
        reconcile_job_rules(&db, &lifecycle_rules(&[("a", "30d")]));
        db.jobs().rule_set_paused(kind, "a", true).unwrap();
        db.pauses_settled.insert(kind, "a");
        reconcile_job_rules(&db, &lifecycle_rules(&[("a", "7d"), ("b", "30d")]));
        for name in ["a", "b"] {
            let state = db.jobs().rule_state(kind, name).unwrap().unwrap();
            assert!(state.paused, "{name}");
            assert!(!db.pauses_settled.has(kind, name), "{name}");
        }
    }

    /// A rule that goes, or gets its name from another, reads its shared
    /// pause again before it runs; the others go on.
    #[test]
    fn a_rule_that_went_or_moved_is_no_longer_settled() {
        let db = crate::config_db::JobsDb::in_memory("testpass").unwrap();
        let kind = RuleKind::Lifecycle;
        let rules = [("a", "30d"), ("b", "90d"), ("gone", "1d"), ("stays", "2d")];
        reconcile_job_rules(&db, &lifecycle_rules(&rules));
        for (name, _) in rules {
            db.pauses_settled.insert(kind, name);
        }
        let new = lifecycle_rules(&[("a", "90d"), ("b", "30d"), ("stays", "2d")]);
        reconcile_job_rules(&db, &new);
        let settled = ["a", "b", "gone", "stays"].map(|n| db.pauses_settled.has(kind, n));
        assert_eq!(settled, [false, false, false, true]);
    }

    /// Between the apply and its reconcile, a scheduler sees the new name.
    #[test]
    fn a_renamed_rule_is_paused_before_its_reconcile() {
        let db = crate::config_db::JobsDb::in_memory("testpass").unwrap();
        let kind = RuleKind::Lifecycle;
        let (old, new) = (
            lifecycle_rules(&[("old", "30d")]),
            lifecycle_rules(&[("new", "30d")]),
        );
        reconcile_job_rules(&db, &old);
        db.jobs().rule_set_paused(kind, "old", true).unwrap();
        seed_renamed_rules(&db, &old, &new).unwrap();
        db.jobs().rule_ensure(kind, "new", 0).unwrap();
        let state = || db.jobs().rule_state(kind, "new").unwrap().unwrap();
        assert!(state().paused);
        reconcile_job_rules(&db, &new);
        assert!(state().paused);
        assert!(db.jobs().rule_state(kind, "old").unwrap().is_none());
    }

    /// #219: a rename dropped the pause, so a paused delete rule ran again.
    #[test]
    fn a_renamed_rule_stays_paused_and_keeps_its_history() {
        let db = crate::config_db::JobsDb::in_memory("k").unwrap();
        let (jobs, kind) = (db.jobs(), RuleKind::Lifecycle);
        reconcile_job_rules(&db, &lifecycle_rules(&[("old", "30d")]));
        jobs.rule_set_paused(kind, "old", true).unwrap();
        let run = jobs.rule_run_begin(kind, "old", 1, "scheduler").unwrap();
        reconcile_job_rules(&db, &lifecycle_rules(&[("new", "30d")]));
        assert!(jobs.rule_state(kind, "old").unwrap().is_none());
        assert!(jobs.rule_state(kind, "new").unwrap().unwrap().paused);
        assert_eq!(jobs.rule_latest_run(kind, "new").unwrap().unwrap().id, run);
        // Another definition is another rule.
        reconcile_job_rules(&db, &lifecycle_rules(&[("newer", "90d")]));
        assert!(!jobs.rule_state(kind, "newer").unwrap().unwrap().paused);
    }

    #[test]
    fn a_change_that_removes_a_rule_waits_for_its_run() {
        let db = crate::config_db::JobsDb::in_memory("k").unwrap();
        let (jobs, kind) = (db.jobs(), RuleKind::Lifecycle);
        let old = lifecycle_rules(&[("a", "30d"), ("b", "30d")]);
        jobs.rule_ensure(kind, "a", 0).unwrap();
        let run = jobs.rule_run_begin(kind, "a", 1, "scheduler").unwrap();
        let refused =
            |new: &[(&str, &str)]| removed_rule_runs(&db, &old, &lifecycle_rules(new)).unwrap();
        let why = refused(&[("a2", "30d"), ("b", "30d")]).expect("a rename is refused");
        assert!(why.contains("'a'"), "{why}");
        assert!(refused(&[("b", "30d")]).is_some(), "a removal");
        assert_eq!(
            refused(&[("a", "90d")]),
            None,
            "an edit stops the run instead"
        );
        jobs.rule_run_finish(
            run,
            crate::config_db::job_store::RunStatus::Completed,
            2,
            Default::default(),
            3,
        )
        .unwrap();
        assert_eq!(refused(&[("b", "30d")]), None);
    }

    /// #6: an apply that enables a new lifecycle rule schedules its first
    /// run one tick later; a disabled rule gets no schedule, and a rule
    /// that has one keeps it.
    #[test]
    fn an_enabled_new_lifecycle_rule_is_first_due_one_tick_after_the_apply() {
        let cfg = Config::from_yaml_str(
            "storage:\n  lifecycle:\n    tick_interval: 2h\n    rules:\n    - name: new\n      enabled: true\n      bucket: b\n      expire_after: 30d\n    - name: off\n      bucket: b\n      expire_after: 30d\n    - name: known\n      enabled: true\n      bucket: b\n      expire_after: 30d\n",
        )
        .unwrap();
        let db = crate::config_db::JobsDb::in_memory("k").unwrap();
        db.jobs()
            .rule_ensure(RuleKind::Lifecycle, "known", 42)
            .unwrap();
        let now = crate::lifecycle::current_unix_seconds();
        reconcile_job_rules(&db, &cfg);
        let due = db
            .jobs()
            .rule_state(RuleKind::Lifecycle, "new")
            .unwrap()
            .unwrap()
            .next_due_at;
        assert!(
            (now + 7200..=now + 7205).contains(&due),
            "due={due} now={now}"
        );
        assert!(db
            .jobs()
            .rule_state(RuleKind::Lifecycle, "off")
            .unwrap()
            .is_none());
        assert_eq!(
            db.jobs()
                .rule_state(RuleKind::Lifecycle, "known")
                .unwrap()
                .unwrap()
                .next_due_at,
            42
        );
    }

    /// jobs-12: a rule removed from the YAML kept its rows (state, run
    /// history, failures) forever: only a rule delete through the admin
    /// API dropped them. An apply without the rule drops them.
    #[tokio::test]
    async fn an_apply_drops_the_rows_of_removed_rules() {
        let data = tempfile::tempdir().unwrap();
        let yaml = format!(
            "storage:\n  backends:\n  - name: local\n    type: filesystem\n    path: {}\n  default_backend: local\n  lifecycle:\n    rules:\n    - name: keep\n      bucket: b\n      expire_after: 30d\n    - name: old\n      bucket: b\n      expire_after: 30d\n",
            crate::storage::marked_root(data.path()).display()
        );
        let cfg = Config::from_yaml_str(&yaml).unwrap();
        assert_eq!(cfg.lifecycle.rules.len(), 2, "{:?}", cfg.lifecycle);
        let db = crate::config_db::JobsDb::in_memory("k").unwrap();
        for rule in ["keep", "old"] {
            db.jobs().rule_ensure(RuleKind::Lifecycle, rule, 1).unwrap();
            let run = db
                .jobs()
                .rule_run_begin(RuleKind::Lifecycle, rule, 1, "test")
                .unwrap();
            db.jobs()
                .rule_record_failure(
                    RuleKind::Lifecycle,
                    rule,
                    FailureInsert {
                        run_id: Some(run),
                        at: 1,
                        object_key: "k",
                        detail: Some("b"),
                        error: "boom",
                    },
                    10,
                )
                .unwrap();
        }
        db.jobs()
            .rule_ensure(RuleKind::Replication, "gone-repl", 1)
            .unwrap();
        let engine = DynEngine::new(&cfg, None).await.unwrap();
        let app = Arc::new(AppState {
            jobs_db: Some(Arc::new(tokio::sync::Mutex::new(db))),
            ..Arc::into_inner(AppState::for_tests(engine)).unwrap()
        });
        let mutator = ConfigMutator {
            config: cfg.into_shared(),
            app: app.clone(),
            persist_path: data.path().join("c.yaml").display().to_string(),
        };
        mutator
            .mutate_and_apply("test", |c| c.lifecycle.rules.retain(|r| r.name != "old"))
            .await
            .unwrap();
        let db = app.jobs_db.as_ref().unwrap().lock().await;
        assert!(db
            .jobs()
            .rule_state(RuleKind::Lifecycle, "old")
            .unwrap()
            .is_none());
        assert!(db
            .jobs()
            .rule_recent_runs(RuleKind::Lifecycle, "old", 10)
            .unwrap()
            .is_empty());
        assert!(db
            .jobs()
            .rule_failures(RuleKind::Lifecycle, "old", None, 10)
            .unwrap()
            .is_empty());
        assert!(db
            .jobs()
            .rule_state(RuleKind::Lifecycle, "keep")
            .unwrap()
            .is_some());
        assert_eq!(
            db.jobs()
                .rule_failures(RuleKind::Lifecycle, "keep", None, 10)
                .unwrap()
                .len(),
            1
        );
        assert!(db
            .jobs()
            .rule_state(RuleKind::Replication, "gone-repl")
            .unwrap()
            .is_none());
    }

    fn app_with(engine: DynEngine) -> Arc<AppState> {
        AppState::for_tests(engine)
    }

    /// B085: a strict mutation whose persist fails and whose engine
    /// rollback also fails must leave the config and the serving engine on
    /// the SAME routing (the file's): the config went back while the
    /// engine kept routing the bucket to the target.
    #[tokio::test]
    async fn a_failed_strict_rollback_keeps_config_and_engine_in_step() {
        let (src, dst, spare, ro) = (
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
        );
        let yaml = format!(
            "storage:\n  backends:\n  - name: src\n    type: filesystem\n    path: {}\n  - name: dst\n    type: filesystem\n    path: {}\n  - name: spare\n    type: filesystem\n    path: {}\n  default_backend: src\n  buckets:\n    bkt:\n      backend: src\n",
            crate::storage::marked_root(src.path()).display(),
            crate::storage::marked_root(dst.path()).display(),
            crate::storage::marked_root(spare.path()).display()
        );
        let cfg = Config::from_yaml_str(&yaml).unwrap();
        let engine = DynEngine::new(&cfg, None).await.unwrap();
        let app = app_with(engine);
        let mutator = ConfigMutator {
            config: cfg.into_shared(),
            app: app.clone(),
            persist_path: ro.path().join("c.yaml").display().to_string(),
        };
        // The persist fails (read-only dir), and so does a rebuild that
        // needs `spare` (read-only root).
        std::fs::set_permissions(ro.path(), std::fs::Permissions::from_mode(0o500)).unwrap();
        std::fs::set_permissions(spare.path(), std::fs::Permissions::from_mode(0o500)).unwrap();
        if std::fs::write(ro.path().join("probe"), b"x").is_ok() {
            // Root ignores mode bits; fails closed under DGP_TEST_REQUIRE_NONROOT.
            // The permissions are restored first so the tempdirs clean up.
            std::fs::set_permissions(ro.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
            std::fs::set_permissions(spare.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
            crate::test_root::root_skip("a_failed_strict_rollback_keeps_config_and_engine_in_step");
            return;
        }
        let result = mutator
            .mutate_and_apply_strict("test flip", |c| {
                c.buckets.get_mut("bkt").unwrap().backend = Some("dst".into());
                c.backends.retain(|b| b.name != "spare");
            })
            .await;
        std::fs::set_permissions(ro.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::set_permissions(spare.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(result.is_err(), "the persist was meant to fail");
        let cfg_backend = mutator.read().await.buckets["bkt"].backend.clone();
        use crate::storage::StorageBackend;
        let engine_identity = app.engine.load().storage().storage_identity("bkt");
        assert!(
            engine_identity.starts_with(cfg_backend.as_deref().unwrap_or("?")),
            "config routes b to {cfg_backend:?}, the engine to {engine_identity:?}"
        );
    }

    const SK: &str = "SK-VALUE-0001-abcdef";
    const KEY: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

    fn boot_with(data: &std::path::Path, extra: &str) -> Config {
        let text = format!(
            "access:\n  access_key_id: AK\n  secret_access_key: ${{env:SK}}\nstorage:\n  filesystem: {}\n{extra}",
            crate::storage::marked_root(data).display()
        );
        let env = |n: &str| match n {
            "SK" => Some(SK.to_string()),
            "BUCKET_KEY" => Some(KEY.to_string()),
            _ => None,
        };
        Config::from_template_with(&text, &env).unwrap()
    }

    async fn mutator_of(cfg: Config, file: &std::path::Path) -> ConfigMutator {
        let engine = DynEngine::new(&cfg, None).await.unwrap();
        ConfigMutator {
            config: cfg.into_shared(),
            app: AppState::for_tests(engine),
            persist_path: file.display().to_string(),
        }
    }

    /// A background writer sees a mask where a reference stands: a copy of it
    /// to a path with no declared derive step is refused before the transition,
    /// so nothing is live and nothing is written.
    #[tokio::test]
    async fn a_background_edit_that_copies_a_reference_holder_is_refused() {
        let data = tempfile::tempdir().unwrap();
        let file = data.path().join("c.yaml");
        let mutator = mutator_of(boot_with(data.path(), ""), &file).await;
        let err = mutator
            .mutate_and_apply("fake copy site", |c| {
                c.public_url = c.secret_access_key.clone();
            })
            .await
            .expect_err("the copy must be refused");
        assert!(err.contains("/public_url"), "{err}");
        assert!(err.contains("comes from the environment"), "{err}");
        assert!(!err.contains(SK), "{err}");
        assert!(mutator.read().await.public_url.is_none());
        assert!(!file.exists(), "nothing may be written");
        mutator
            .mutate_and_apply("an edit with no copy", |c| c.max_delta_ratio = 0.5)
            .await
            .expect("an edit that copies nothing works");
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("${env:SK}") && !text.contains(SK), "{text}");
    }

    /// The migrate job owns its `__dgmigrate_*` routes: it removes one that a
    /// restart read from the file with references, and the references end
    /// with it, the frozen ones too.
    #[tokio::test]
    async fn the_job_removes_a_route_with_its_frozen_references() {
        let data = tempfile::tempdir().unwrap();
        let route = "__dgmigrate_a_0";
        let extra = format!(
            "  buckets:\n    {route}:\n      encryption:\n        mode: aes256-gcm-proxy\n        key: ${{env:BUCKET_KEY}}\n        key_id: x\n"
        );
        let cfg = boot_with(data.path(), &extra);
        let path = format!("/buckets/{route}/encryption/key");
        assert!(cfg.env_refs.frozen.templates.contains_key(&path));
        let file = data.path().join("c.yaml");
        let mutator = mutator_of(cfg, &file).await;
        mutator
            .mutate_and_apply("remove the route", |c| {
                c.buckets.remove(route);
                c.env_refs
                    .drop_templates_under(&format!("/buckets/{route}"));
            })
            .await
            .expect("the job may remove its route");
        let live = mutator.read().await;
        assert!(live.buckets.is_empty());
        assert!(live.env_refs.template_at(&path).is_none(), "template left");
        assert!(!live.env_refs.frozen.templates.contains_key(&path));
    }
}
