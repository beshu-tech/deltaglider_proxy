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
        .with_bucket_usage(app.bucket_usage.clone())
        .with_reference_lock(app.reference_lock.clone())
        .with_memory_budget(memory))
}

/// Drop the runtime rows (state, cursor, lease, run history, failures,
/// parity) of every replication and lifecycle rule that `cfg` does not
/// name. A rule removed or renamed in the YAML (an apply, IaC) kept its
/// rows forever: only a rule delete through the admin API dropped them.
/// Runs after every config apply and at boot. Never fails the caller: a
/// failed purge leaves rows that the next apply or boot drops.
pub fn reconcile_job_rules(db: &crate::config_db::JobsDb, cfg: &Config) {
    let replication: Vec<String> = cfg
        .replication
        .rules
        .iter()
        .map(|r| r.name.clone())
        .collect();
    let lifecycle: Vec<String> = cfg.lifecycle.rules.iter().map(|r| r.name.clone()).collect();
    for (what, result) in [
        (
            "replication",
            db.jobs()
                .rules_reconcile(RuleKind::Replication, &replication),
        ),
        (
            "lifecycle",
            db.jobs().rules_reconcile(RuleKind::Lifecycle, &lifecycle),
        ),
    ] {
        match result {
            Ok(0) => {}
            Ok(n) => tracing::info!("dropped the runtime rows of {n} removed {what} rule(s)"),
            Err(e) => tracing::warn!("could not drop the rows of removed {what} rules: {e}"),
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
            data.path().display()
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
            "storage:\n  backends:\n  - name: src\n    type: filesystem\n    path: {}\n  - name: dst\n    type: filesystem\n    path: {}\n  - name: spare\n    type: filesystem\n    path: {}\n  default_backend: src\n  buckets:\n    b:\n      backend: src\n",
            src.path().display(),
            dst.path().display(),
            spare.path().display()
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
                c.buckets.get_mut("b").unwrap().backend = Some("dst".into());
                c.backends.retain(|b| b.name != "spare");
            })
            .await;
        std::fs::set_permissions(ro.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::set_permissions(spare.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(result.is_err(), "the persist was meant to fail");
        let cfg_backend = mutator.read().await.buckets["b"].backend.clone();
        use crate::storage::StorageBackend;
        let engine_identity = app.engine.load().storage().storage_identity("b");
        assert!(
            engine_identity.starts_with(cfg_backend.as_deref().unwrap_or("?")),
            "config routes b to {cfg_backend:?}, the engine to {engine_identity:?}"
        );
    }

    const SK: &str = "SK-VALUE-0001-abcdef";
    const KEY: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

    fn boot_with(data: &std::path::Path, extra: &str) -> Config {
        let text = format!(
            "access:\n  access_key_id: AK\n  secret_access_key: ${{env:SK}}\nstorage:\n  backend:\n    type: filesystem\n    path: {}\n{extra}",
            data.display()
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
