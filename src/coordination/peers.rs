// SPDX-License-Identifier: BUSL-1.1

//! Pause and kill of rules across proxy instances. Every instance keeps its
//! own jobs DB, so the requests travel as small objects in the coordination
//! bucket:
//!
//! - `_dgp/control/pause/<kind>/<rule>.json`: the pause of a rule, the truth
//!   for every instance that has the rule. Each change has a new revision,
//!   and an instance obeys a revision once (`plan_pause`);
//! - `_dgp/control/runs/<instance>.json`: the active rule runs of an
//!   instance, written again while it has runs (a heartbeat);
//! - `_dgp/control/kill/<instance>/<run>.json`: a kill of one run, deleted
//!   by its instance.
//!
//! A round every `ROUND_EVERY` copies them into the local jobs DB, where
//! `Control` and the schedulers read them. `<instance>` is a new id per
//! process, so a kill never reaches a run of a later process. Staleness is
//! judged by "no new ETag for so long on my own clock", never by a peer's
//! clock.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

use aws_sdk_s3::Client;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::config_db::job_store::{RuleKind, RunStatus};
use crate::config_db::{ConfigDbError, JobsDb};

const ROOT: &str = "_dgp/control/";
/// How long a request takes to reach a peer, at most, on a healthy bucket.
const ROUND_EVERY: Duration = Duration::from_secs(10);
/// The whole round, and an admin write, give up after this.
const DEADLINE: Duration = Duration::from_secs(30);
const HEARTBEAT: Duration = Duration::from_secs(60);
/// A peer whose runs object did not change for this long is gone.
const PEER_GONE: Duration = Duration::from_secs(200);
/// An unclaimed kill or the runs of a gone peer are deleted after this.
const PURGE_AFTER: Duration = Duration::from_secs(3600);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct PauseBody {
    paused: bool,
    /// New with every pause and resume.
    rev: String,
    /// `LiveRules::fingerprint` of the rule on the instance that wrote this.
    does: String,
}

impl PauseBody {
    fn new(paused: bool, does: String) -> Self {
        let rev = uuid::Uuid::new_v4().to_string();
        Self { paused, rev, does }
    }
}

/// What a round does with the pause of one rule.
#[derive(Debug, PartialEq, Eq)]
enum PausePlan {
    Keep,
    /// Take the shared state.
    Obey,
    /// Write the local pause to the bucket: nobody shared it.
    Share,
}

/// `rev`: the revision that this instance last obeyed. A local pause that was
/// never shared (made without the bucket, or under the old name of the rule)
/// beats a resume: a rule that stays paused deletes nothing. `does`: what the
/// local rule does. A resume of another rule of that name is not for it.
fn plan_pause(
    shared: Option<&PauseBody>,
    paused: bool,
    rev: Option<&str>,
    does: &str,
) -> PausePlan {
    let Some(shared) = shared else {
        return if paused {
            PausePlan::Share
        } else {
            PausePlan::Keep
        };
    };
    match rev {
        Some(rev) if rev == shared.rev && paused == shared.paused => PausePlan::Keep,
        Some(rev) if rev != shared.rev && paused && !shared.paused && shared.does != does => {
            PausePlan::Keep
        }
        Some(rev) if rev != shared.rev => PausePlan::Obey,
        _ if paused && !shared.paused => PausePlan::Share,
        _ => PausePlan::Obey,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct KillBody {
    kind: String,
    rule: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct RunBody {
    kind: String,
    rule: String,
    run_id: i64,
    status: String,
    started_at: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct RunsBody {
    node: String,
    /// Changes with every write, so a heartbeat is a new ETag.
    beat: u64,
    runs: Vec<RunBody>,
}

/// An active run of a rule on another proxy instance.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PeerRun {
    /// What a kill names as `instance`.
    pub instance: String,
    /// The node id, for people.
    pub node: String,
    pub run_id: i64,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<i64>,
}

/// An object of the last listing, and since when it has this ETag.
struct Known {
    etag: String,
    since: Instant,
    /// Its body; `None` for a kill, and for a body that does not parse.
    body: Option<Body>,
}

enum Body {
    Pause(PauseBody),
    Runs(RunsBody),
}

/// What the rounds remember. Its lock is held over a round and over an admin
/// pause, so a round never puts an older pause back.
#[derive(Default)]
struct Turn {
    known: HashMap<String, Known>,
    published: Vec<RunBody>,
    published_at: Option<Instant>,
    beat: u64,
}

pub struct PeerControl {
    client: Client,
    bucket: String,
    node: String,
    instance: String,
    turn: Mutex<Turn>,
    /// Active runs of the peers by (kind, rule).
    peers: parking_lot::RwLock<BTreeMap<(String, String), Vec<PeerRun>>>,
}

fn pause_key(kind: RuleKind, rule: &str) -> String {
    format!("{ROOT}pause/{}/{rule}.json", kind.as_str())
}

fn kill_key(instance: &str, run_id: i64) -> String {
    format!("{ROOT}kill/{instance}/{run_id}.json")
}

fn runs_key(instance: &str) -> String {
    format!("{ROOT}runs/{instance}.json")
}

/// What a listed key is.
#[derive(Debug, PartialEq, Eq)]
enum Parsed<'a> {
    Pause(RuleKind, &'a str),
    Kill { instance: &'a str, run_id: i64 },
    Runs(&'a str),
}

fn parse_key(key: &str) -> Option<Parsed<'_>> {
    let (area, rest) = key
        .strip_prefix(ROOT)?
        .strip_suffix(".json")?
        .split_once('/')?;
    match area {
        "pause" => {
            let (kind, rule) = rest.split_once('/')?;
            Some(Parsed::Pause(RuleKind::parse(kind)?, rule))
        }
        "kill" => {
            let (instance, run) = rest.split_once('/')?;
            let run_id = run.parse().ok()?;
            Some(Parsed::Kill { instance, run_id })
        }
        "runs" => Some(Parsed::Runs(rest)),
        _ => None,
    }
}

/// Set or end the pause of a rule in the local jobs DB. A resume makes due
/// what the pause held.
pub(crate) fn set_local_pause(
    db: &JobsDb,
    kind: RuleKind,
    rule: &str,
    paused: bool,
    now: i64,
) -> Result<(), ConfigDbError> {
    let jobs = db.jobs();
    match (kind, paused) {
        (_, true) => {
            jobs.rule_set_paused(kind, rule, true)?;
            // A pause that comes during a run counts, also when run-now
            // started the run on a paused rule.
            jobs.end_pause_waiver(kind, rule)?;
        }
        (RuleKind::Replication, false) => {
            jobs.rule_resume(kind, rule, now)?;
        }
        (RuleKind::Lifecycle, false) => {
            jobs.rule_set_paused(kind, rule, false)?;
            jobs.rule_due_now_if_stopped_by_pause(kind, rule, now)?;
        }
    }
    Ok(())
}

/// What the rule of this name does on this instance.
pub(crate) fn local_rule(db: &JobsDb, kind: RuleKind, rule: &str) -> String {
    let live = db.live_rules.borrow();
    live.as_ref()
        .map_or(String::new(), |l| l.fingerprint(kind, rule))
}

/// A renamed rule first obeys what peers did to it under its old name.
fn follow_rename<'a>(
    db: &JobsDb,
    kind: RuleKind,
    rule: &str,
    shared: impl Fn(&str) -> Option<&'a PauseBody>,
) -> Result<(), ConfigDbError> {
    if let Some(was) = db.jobs().rule_renamed_from(kind, rule)? {
        // A pause to share goes to the new name, right after this.
        meet_pause(db, kind, rule, shared(&was))?;
        db.jobs().rule_forget_rename(kind, rule)?;
    }
    Ok(())
}

/// Obey the shared pause of a rule in the local jobs DB. Returns the local
/// pause to share, when nobody shared it.
fn meet_pause(
    db: &JobsDb,
    kind: RuleKind,
    rule: &str,
    shared: Option<&PauseBody>,
) -> Result<Option<PauseBody>, ConfigDbError> {
    let jobs = db.jobs();
    let does = local_rule(db, kind, rule);
    let state = jobs.rule_state(kind, rule)?;
    let paused = state.as_ref().is_some_and(|s| s.paused);
    let rev = jobs.rule_pause_rev(kind, rule)?;
    match (plan_pause(shared, paused, rev.as_deref(), &does), shared) {
        (PausePlan::Share, _) => return Ok(Some(PauseBody::new(true, does))),
        (PausePlan::Obey, Some(want)) => {
            let now = crate::event_outbox::current_unix_seconds();
            if state.is_none() && want.paused {
                // A lifecycle rule without a row is not enabled yet. After its
                // resume it is not due at once, so its preview can be read.
                let later = match kind {
                    RuleKind::Lifecycle => 24 * 3600,
                    RuleKind::Replication => 0,
                };
                jobs.rule_ensure(kind, rule, now + later)?;
            }
            if paused != want.paused {
                set_local_pause(db, kind, rule, want.paused, now)?;
                let word = if want.paused { "paused" } else { "resumed" };
                tracing::info!("{} rule '{rule}' {word} by a peer", kind.as_str());
            } else if paused && rev.is_some() {
                // A resume and a pause since the last round: the pause counts.
                jobs.end_pause_waiver(kind, rule)?;
            }
            jobs.rule_set_pause_rev(kind, rule, &want.rev)?;
        }
        _ => {}
    }
    Ok(None)
}

impl PeerControl {
    pub fn new(client: Client, bucket: String, node: String) -> Self {
        Self {
            client,
            bucket,
            node,
            instance: uuid::Uuid::new_v4().to_string(),
            turn: Mutex::default(),
            peers: Default::default(),
        }
    }

    /// Run the rounds for the life of the process.
    pub fn spawn(self: &Arc<Self>, db: Arc<Mutex<JobsDb>>) {
        let me = self.clone();
        tokio::spawn(async move {
            let mut failing = false;
            let rules_changed = db.lock().await.rules_changed.clone();
            loop {
                let done = within(me.round(&db)).await;
                match (&done, failing) {
                    (Err(e), false) => tracing::warn!(
                        "pauses and kills do not travel between proxy instances now, and a rule whose \
                         pause this instance did not read yet does not start: {e}"
                    ),
                    (Ok(()), true) => {
                        tracing::info!("pauses and kills travel between proxy instances again")
                    }
                    _ => {}
                }
                failing = done.is_err();
                tokio::select! {
                    () = tokio::time::sleep(ROUND_EVERY) => {}
                    () = rules_changed.notified() => {}
                }
            }
        });
    }

    /// The active runs of a rule on the other instances.
    pub fn runs_of(&self, kind: RuleKind, rule: &str) -> Vec<PeerRun> {
        let key = (kind.as_str().to_string(), rule.to_string());
        self.peers.read().get(&key).cloned().unwrap_or_default()
    }

    /// Pause or resume a rule everywhere: the shared object first, then the
    /// local jobs DB through `local`, which gets the revision to keep. On an
    /// error nothing changed here, but a write whose answer was lost is in
    /// the bucket, and the next round obeys it.
    pub(crate) async fn set_pause<T, F: std::future::Future<Output = T>>(
        &self,
        kind: RuleKind,
        rule: &str,
        paused: bool,
        does: String,
        local: impl FnOnce(String) -> F,
    ) -> Result<T, String> {
        // Held until the local write is done; a round ends within DEADLINE.
        let mut turn = self.turn.lock().await;
        let body = PauseBody::new(paused, does);
        let rev = body.rev.clone();
        within(self.share(&mut turn, kind, rule, body)).await?;
        Ok(local(rev).await)
    }

    async fn share(
        &self,
        turn: &mut Turn,
        kind: RuleKind,
        rule: &str,
        body: PauseBody,
    ) -> Result<(), String> {
        let key = pause_key(kind, rule);
        let etag = self.put(&key, &body).await?;
        turn.known.insert(key, Known::new(etag, Body::Pause(body)));
        Ok(())
    }

    /// Ask `instance` to kill its run `run_id` of the rule. False when the
    /// instance does not report that run as active.
    pub(crate) async fn kill(
        &self,
        kind: RuleKind,
        rule: &str,
        instance: &str,
        run_id: i64,
    ) -> Result<bool, String> {
        let runs = self.runs_of(kind, rule);
        if !runs
            .iter()
            .any(|r| r.instance == instance && r.run_id == run_id)
        {
            return Ok(false);
        }
        let body = KillBody {
            kind: kind.as_str().into(),
            rule: rule.into(),
        };
        within(self.put(&kill_key(instance, run_id), &body)).await?;
        Ok(true)
    }

    /// One exchange with the bucket.
    async fn round(&self, db: &Arc<Mutex<JobsDb>>) -> Result<(), String> {
        let mut turn = self.turn.lock().await;
        // Before the read: a rule that comes later waits for the next round.
        let Some(live) = db.lock().await.live_rules.borrow().clone() else {
            return Ok(());
        };
        self.read_changes(&mut turn).await?;
        let rules = live.names();
        let mut settled = Ok(());
        for (kind, rule) in &rules {
            let one = self.settle_pause(&mut turn, db, *kind, rule).await;
            settled = settled.and(one);
        }
        settled?;
        self.publish_runs(&mut turn, db, &rules).await?;
        self.obey_kills(&mut turn, db).await?;
        self.note_peers(&turn);
        Ok(())
    }

    /// Bring the shared and the local pause of one rule together. The object
    /// of a rule that went stays: another instance may still have the rule.
    async fn settle_pause(
        &self,
        turn: &mut Turn,
        db: &Arc<Mutex<JobsDb>>,
        kind: RuleKind,
        rule: &str,
    ) -> Result<(), String> {
        let shared = |name: &str| match turn.known.get(&pause_key(kind, name)) {
            Some(Known {
                body: Some(Body::Pause(p)),
                ..
            }) => Some(p),
            _ => None,
        };
        let to_share = {
            let db = db.lock().await;
            follow_rename(&db, kind, rule, shared)
                .and_then(|()| meet_pause(&db, kind, rule, shared(rule)))
                .inspect(|_| {
                    if db
                        .live_rules
                        .borrow()
                        .as_ref()
                        .is_some_and(|l| l.has(kind, rule))
                    {
                        db.pauses_settled.insert(kind, rule);
                    }
                })
                .map_err(|e| e.to_string())?
        };
        let Some(body) = to_share else {
            return Ok(());
        };
        let rev = body.rev.clone();
        self.share(turn, kind, rule, body).await?;
        let db = db.lock().await;
        db.jobs()
            .rule_set_pause_rev(kind, rule, &rev)
            .map_err(|e| e.to_string())
    }

    /// Write the active rule runs of this instance when they changed, and
    /// as a heartbeat while there are any.
    async fn publish_runs(
        &self,
        turn: &mut Turn,
        db: &Arc<Mutex<JobsDb>>,
        rules: &[(RuleKind, String)],
    ) -> Result<(), String> {
        let runs = {
            let db = db.lock().await;
            active_runs(&db, rules).map_err(|e| e.to_string())?
        };
        let beat_due =
            !runs.is_empty() && turn.published_at.is_none_or(|t| t.elapsed() >= HEARTBEAT);
        if runs == turn.published && !beat_due {
            return Ok(());
        }
        let key = runs_key(&self.instance);
        if runs.is_empty() {
            self.delete(&key).await?;
        } else {
            turn.beat += 1;
            let body = RunsBody {
                node: self.node.clone(),
                beat: turn.beat,
                runs: runs.clone(),
            };
            self.put(&key, &body).await?;
        }
        turn.published = runs;
        turn.published_at = Some(Instant::now());
        Ok(())
    }

    /// List the control objects and read the bodies of the changed ones.
    async fn read_changes(&self, turn: &mut Turn) -> Result<(), String> {
        let listed = self.list().await?;
        turn.known.retain(|key, _| listed.contains_key(key));
        for (key, etag) in listed {
            if turn.known.get(&key).is_some_and(|k| k.etag == etag) {
                continue;
            }
            let body = match parse_key(&key) {
                Some(Parsed::Pause(..)) => self.get(&key).await?.map(Body::Pause),
                Some(Parsed::Runs(_)) => self.get(&key).await?.map(Body::Runs),
                Some(Parsed::Kill { .. }) => None,
                None => continue,
            };
            let since = Instant::now();
            turn.known.insert(key, Known { etag, since, body });
        }
        Ok(())
    }

    /// Apply the kills of this instance to the local jobs DB, and purge what
    /// nobody will read.
    async fn obey_kills(&self, turn: &mut Turn, db: &Arc<Mutex<JobsDb>>) -> Result<(), String> {
        let mut spent = Vec::new();
        for (key, known) in &turn.known {
            let old = known.since.elapsed() >= PURGE_AFTER;
            match (parse_key(key), &known.body) {
                (Some(Parsed::Kill { instance, run_id }), _) if instance == self.instance => {
                    if let Some(kill) = self.get::<KillBody>(key).await? {
                        if let Some(kind) = RuleKind::parse(&kill.kind) {
                            db.lock()
                                .await
                                .jobs()
                                .rule_run_request_kill(kind, &kill.rule, run_id)
                                .map_err(|e| e.to_string())?;
                            tracing::info!("run {run_id} of rule '{}' killed by a peer", kill.rule);
                        }
                    }
                    spent.push(key.clone());
                }
                (Some(Parsed::Kill { .. }), _) if old => spent.push(key.clone()),
                (Some(Parsed::Runs(i)), _) if old && i != self.instance => spent.push(key.clone()),
                _ => {}
            }
        }
        for key in spent {
            self.delete(&key).await?;
            turn.known.remove(&key);
        }
        Ok(())
    }

    fn note_peers(&self, turn: &Turn) {
        let mut peers: BTreeMap<(String, String), Vec<PeerRun>> = BTreeMap::new();
        for (key, known) in &turn.known {
            let (Some(Parsed::Runs(instance)), Some(Body::Runs(body))) =
                (parse_key(key), &known.body)
            else {
                continue;
            };
            if instance == self.instance || known.since.elapsed() >= PEER_GONE {
                continue;
            }
            for r in &body.runs {
                peers
                    .entry((r.kind.clone(), r.rule.clone()))
                    .or_default()
                    .push(PeerRun {
                        instance: instance.to_string(),
                        node: body.node.clone(),
                        run_id: r.run_id,
                        status: r.status.clone(),
                        started_at: r.started_at,
                    });
            }
        }
        *self.peers.write() = peers;
    }

    async fn put(&self, key: &str, body: &impl Serialize) -> Result<String, String> {
        let bytes = serde_json::to_vec(body).map_err(|e| e.to_string())?;
        let put = self.client.put_object().bucket(&self.bucket).key(key);
        let out = put
            .content_type("application/json")
            .body(bytes.into())
            .send()
            .await
            .map_err(|e| failed("write", key, &e))?;
        Ok(out.e_tag().unwrap_or_default().to_string())
    }

    /// The body, or `None` when the object is gone or does not parse.
    async fn get<B: DeserializeOwned>(&self, key: &str) -> Result<Option<B>, String> {
        let get = self.client.get_object().bucket(&self.bucket).key(key);
        let out = match get.send().await {
            Ok(out) => out,
            Err(e)
                if crate::coordination::cas::is_object_absent(
                    &crate::coordination::cas::sdk_error_signal(&e),
                ) =>
            {
                return Ok(None)
            }
            Err(e) => return Err(failed("read", key, &e)),
        };
        // small: a control object is one JSON record of this module.
        let bytes = out.body.collect().await.map_err(|e| e.to_string())?;
        Ok(serde_json::from_slice(&bytes.into_bytes()).ok())
    }

    async fn delete(&self, key: &str) -> Result<(), String> {
        let delete = self.client.delete_object().bucket(&self.bucket).key(key);
        match delete.send().await {
            Ok(_) => Ok(()),
            Err(e) => Err(failed("delete", key, &e)),
        }
    }

    async fn list(&self) -> Result<HashMap<String, String>, String> {
        let mut pages = self
            .client
            .list_objects_v2()
            .bucket(&self.bucket)
            .prefix(ROOT)
            .into_paginator()
            .send();
        let mut found = HashMap::new();
        while let Some(page) = pages.next().await {
            for o in page.map_err(|e| failed("list", ROOT, &e))?.contents() {
                if let Some(key) = o.key() {
                    found.insert(key.to_string(), o.e_tag().unwrap_or_default().to_string());
                }
            }
        }
        Ok(found)
    }
}

impl Known {
    fn new(etag: String, body: Body) -> Self {
        Self {
            etag,
            since: Instant::now(),
            body: Some(body),
        }
    }
}

async fn within<T>(
    work: impl std::future::Future<Output = Result<T, String>>,
) -> Result<T, String> {
    tokio::time::timeout(DEADLINE, work)
        .await
        .unwrap_or_else(|_| Err("the coordination bucket did not answer in time".into()))
}

fn failed<E>(what: &str, key: &str, e: &aws_sdk_s3::error::SdkError<E>) -> String
where
    E: aws_sdk_s3::error::ProvideErrorMetadata,
{
    let signal = crate::coordination::cas::sdk_error_signal(e);
    format!("could not {what} '{key}' in the coordination bucket ({signal})")
}

fn active_runs(db: &JobsDb, rules: &[(RuleKind, String)]) -> Result<Vec<RunBody>, ConfigDbError> {
    let mut runs = Vec::new();
    for (kind, rule) in rules {
        if let Some(r) = db.jobs().rule_active_run(*kind, rule)? {
            if !matches!(r.status, RunStatus::Running | RunStatus::Cancelling) {
                continue;
            }
            runs.push(RunBody {
                kind: kind.as_str().into(),
                rule: rule.clone(),
                run_id: r.id,
                status: r.status.to_string(),
                started_at: r.started_at,
            });
        }
    }
    Ok(runs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::{LiveRules, RuleDefinition};
    use crate::storage::FakeS3;

    const LC: RuleKind = RuleKind::Lifecycle;

    struct Node {
        control: PeerControl,
        db: Arc<Mutex<JobsDb>>,
    }

    impl Node {
        async fn new(endpoint: &str, name: &str, rules: &[&str]) -> Self {
            let backend = crate::config::BackendConfig::S3 {
                endpoint: Some(endpoint.into()),
                region: "us-east-1".into(),
                force_path_style: true,
                access_key_id: Some("k".into()),
                secret_access_key: Some("s".into()),
                allow_local: true,
                session_token: None,
            };
            let client = crate::config_db_sync::ConfigDbSync::build_client(&backend)
                .await
                .unwrap();
            let node = Self {
                control: PeerControl::new(client, "coord".into(), name.into()),
                db: Arc::new(Mutex::new(JobsDb::in_memory("testpass").unwrap())),
            };
            for r in rules {
                let db = node.db.lock().await;
                db.jobs().rule_ensure(LC, r, 0).unwrap();
            }
            node.publish(rules).await;
            node
        }

        async fn publish(&self, rules: &[&str]) {
            let live = LiveRules::of(rules.iter().map(|r| (LC, *r, RuleDefinition::for_test())));
            self.db.lock().await.live_rules.replace(Some(live));
        }

        async fn round(&self) {
            self.control.round(&self.db).await.unwrap();
        }

        async fn pause(&self, rule: &str, paused: bool) -> Result<(), String> {
            let local = |rev: String| async move {
                let db = self.db.lock().await;
                set_local_pause(&db, LC, rule, paused, 5).unwrap();
                db.jobs().rule_set_pause_rev(LC, rule, &rev).unwrap();
            };
            let does = local_rule(&*self.db.lock().await, LC, rule);
            self.control.set_pause(LC, rule, paused, does, local).await
        }

        async fn paused(&self, rule: &str) -> bool {
            let db = self.db.lock().await;
            let state = db.jobs().rule_state(LC, rule).unwrap();
            state.unwrap().paused
        }

        async fn start(&self, rule: &str) -> i64 {
            let db = self.db.lock().await;
            db.jobs().rule_run_begin(LC, rule, 1, "scheduler").unwrap()
        }

        async fn status(&self, run: i64) -> RunStatus {
            let db = self.db.lock().await;
            let run = db.jobs().run(run).unwrap();
            run.unwrap().status
        }
    }

    fn renamed(from: &str, to: &str) -> crate::jobs::Rename {
        crate::jobs::Rename {
            kind: LC,
            from: from.into(),
            to: to.into(),
            replaces: false,
            stays: false,
        }
    }

    async fn two_nodes(rules: &[&str]) -> (Node, Node, Arc<FakeS3>) {
        let (endpoint, fake) = crate::storage::fake_s3::start().await;
        let a = Node::new(&endpoint, "node-a", rules).await;
        let b = Node::new(&endpoint, "node-b", rules).await;
        (a, b, fake)
    }

    #[test]
    fn keys_round_trip() {
        assert_eq!(
            parse_key(&pause_key(LC, "a/b.json")),
            Some(Parsed::Pause(LC, "a/b.json"))
        );
        let kill = kill_key("i", 7);
        let want = Parsed::Kill {
            instance: "i",
            run_id: 7,
        };
        assert_eq!(parse_key(&kill), Some(want));
        assert_eq!(parse_key(&runs_key("i")), Some(Parsed::Runs("i")));
        for other in [
            "_dgp/leases/lifecycle/r.json",
            "_dgp/control/pause/x/r.json",
        ] {
            assert_eq!(parse_key(other), None, "{other}");
        }
    }

    #[tokio::test]
    async fn a_pause_and_a_resume_reach_the_peer() {
        let (a, b, _fake) = two_nodes(&["r", "other"]).await;
        a.pause("r", true).await.unwrap();
        b.round().await;
        assert!(a.paused("r").await && b.paused("r").await);
        assert!(!b.paused("other").await);
        b.pause("r", false).await.unwrap();
        a.round().await;
        assert!(!a.paused("r").await, "the newer resume wins");
        b.round().await;
        assert!(!b.paused("r").await, "a round puts no older pause back");
    }

    #[tokio::test]
    async fn a_pause_the_bucket_refuses_changes_nothing_here() {
        let (a, _b, fake) = two_nodes(&["r"]).await;
        fake.fail("PUT", "control/pause", 403, "AccessDenied", 9);
        let e = a.pause("r", true).await.unwrap_err();
        assert!(e.contains("AccessDenied"), "{e}");
        assert!(!a.paused("r").await);
    }

    #[tokio::test]
    async fn a_kill_stops_the_named_run_of_the_peer_only() {
        let (a, b, fake) = two_nodes(&["r"]).await;
        let mine = a.start("r").await;
        let run = b.start("r").await;
        assert_eq!(mine, run, "run ids are per instance");
        b.round().await;
        a.round().await;
        let seen = a.control.runs_of(LC, "r");
        assert_eq!(seen.len(), 1, "its own run is not a peer run");
        assert_eq!((seen[0].node.as_str(), seen[0].run_id), ("node-b", run));

        let instance = seen[0].instance.clone();
        let unknown = a.control.kill(LC, "r", &instance, run + 1).await;
        assert!(!unknown.unwrap(), "a run that the peer does not report");
        assert!(a.control.kill(LC, "r", &instance, run).await.unwrap());
        b.round().await;
        assert_eq!(b.status(run).await, RunStatus::Cancelling);
        a.round().await;
        assert_eq!(a.status(mine).await, RunStatus::Running);
        assert_eq!(fake.stored_count("coord/_dgp/control/kill/"), 0, "spent");
    }

    #[tokio::test]
    async fn a_peer_that_stopped_writing_has_no_runs() {
        let (a, b, _fake) = two_nodes(&["r"]).await;
        b.start("r").await;
        b.round().await;
        a.round().await;
        assert_eq!(a.control.runs_of(LC, "r").len(), 1);
        let mut turn = a.control.turn.lock().await;
        for k in turn.known.values_mut() {
            k.since = Instant::now().checked_sub(PEER_GONE).unwrap();
        }
        a.control.note_peers(&turn);
        assert!(a.control.runs_of(LC, "r").is_empty());
    }

    #[test]
    fn a_pause_is_obeyed_once_and_a_local_one_is_never_lost() {
        use PausePlan::*;
        let shared = |paused| PauseBody {
            paused,
            rev: "new".into(),
            does: "x".into(),
        };
        let (on, off) = (shared(true), shared(false));
        for (shared, paused, rev, want) in [
            (None, false, None, Keep),
            (None, true, None, Share),
            (None, true, Some("old"), Share),
            (Some(&on), false, None, Obey),
            (Some(&on), true, None, Obey),
            (Some(&on), false, Some("old"), Obey),
            (Some(&on), true, Some("old"), Obey),
            (Some(&on), true, Some("new"), Keep),
            (Some(&on), false, Some("new"), Obey),
            (Some(&off), false, None, Obey),
            (Some(&off), true, None, Share),
            (Some(&off), true, Some("old"), Obey),
            (Some(&off), true, Some("new"), Share),
            (Some(&off), false, Some("new"), Keep),
        ] {
            assert_eq!(
                plan_pause(shared, paused, rev, "x"),
                want,
                "{shared:?} {paused} {rev:?}"
            );
        }
    }

    /// A pause from before the bucket, against an older shared resume.
    #[tokio::test]
    async fn a_pause_that_only_one_instance_knows_is_shared() {
        let (a, b, _fake) = two_nodes(&["never", "resumed"]).await;
        b.pause("resumed", false).await.unwrap();
        for rule in ["never", "resumed"] {
            let db = a.db.lock().await;
            set_local_pause(&db, LC, rule, true, 5).unwrap();
        }
        a.round().await;
        b.round().await;
        for rule in ["never", "resumed"] {
            assert!(a.paused(rule).await && b.paused(rule).await, "{rule}");
        }
        b.pause("never", false).await.unwrap();
        a.round().await;
        assert!(!a.paused("never").await, "a later resume still wins");
    }

    #[tokio::test]
    async fn a_fresh_instance_obeys_the_pause_before_it_takes_a_rule_lease() {
        const R: RuleKind = RuleKind::Replication;
        let (a, b, _fake) = two_nodes(&[]).await;
        for n in [&a, &b] {
            let live = LiveRules::of([(R, "r", RuleDefinition::for_test())]);
            n.db.lock().await.live_rules.replace(Some(live));
        }
        a.db.lock().await.jobs().rule_ensure(R, "r", 0).unwrap();
        let local = |_rev: String| async {};
        a.control
            .set_pause(R, "r", true, String::new(), local)
            .await
            .unwrap();

        use crate::coordination::CoordinationLease;
        let lease = crate::coordination::S3Lease::new(
            b.control.client.clone(),
            "coord".into(),
            "node-b".into(),
        )
        .with_profile(Default::default())
        .after_pauses(b.db.lock().await.pauses_settled.clone());
        let take = || lease.try_acquire(crate::jobs::Kind::Replication, "r", "o", 0, 60);
        let e = take().await.unwrap_err().to_string();
        assert!(e.contains("pause of rule 'r'"), "{e}");
        b.round().await;
        let state = b.db.lock().await.jobs().rule_state(R, "r").unwrap();
        assert!(state.expect("the round makes the row").paused);
        assert!(take().await.unwrap());
    }

    /// Resume and pause within one round: the run that run-now started on
    /// the paused rule stops, as on the instance that got the requests.
    #[tokio::test]
    async fn a_new_pause_ends_the_waiver_of_a_peer_run() {
        let (a, b, _fake) = two_nodes(&["r"]).await;
        b.pause("r", true).await.unwrap();
        a.round().await;
        let run = a.start("r").await;
        a.db.lock().await.jobs().rule_run_waive_pause(run).unwrap();
        let waived = || async {
            let db = a.db.lock().await;
            let params = db.jobs().run(run).unwrap().unwrap().params;
            params.is_some_and(|p| p.to_string().contains("pause_waived"))
        };
        a.round().await;
        assert!(waived().await, "the old pause does not stop it");
        b.pause("r", false).await.unwrap();
        b.pause("r", true).await.unwrap();
        a.round().await;
        assert!(!waived().await);

        a.db.lock().await.jobs().rule_run_waive_pause(run).unwrap();
        a.pause("r", true).await.unwrap();
        assert!(
            !waived().await,
            "a pause sent to this instance stops it too"
        );
    }

    #[tokio::test]
    async fn the_shared_pause_follows_a_rename_and_stays_for_the_others() {
        let (a, b, _fake) = two_nodes(&["old"]).await;
        a.pause("old", true).await.unwrap();
        a.db.lock()
            .await
            .jobs()
            .rules_rename(&[renamed("old", "new")])
            .unwrap();
        a.publish(&["new"]).await;
        a.round().await;
        assert!(a.paused("new").await);
        b.round().await;
        assert!(b.paused("old").await, "b did not rename the rule yet");
        b.db.lock().await.jobs().rule_ensure(LC, "new", 0).unwrap();
        b.publish(&["new"]).await;
        b.round().await;
        assert!(b.paused("new").await);
    }

    /// A peer paused the rule, and this instance renamed it before its round.
    #[tokio::test]
    async fn a_rename_before_the_round_keeps_the_pause_of_a_peer() {
        let (a, b, _fake) = two_nodes(&["old"]).await;
        a.round().await;
        b.pause("old", true).await.unwrap();
        let moves = [renamed("old", "new")];
        {
            let db = a.db.lock().await;
            let rules = [(LC, "old", "x")];
            db.jobs().rules_remember(rules.into_iter()).unwrap();
            db.jobs().rules_rename(&moves).unwrap();
        }
        a.publish(&["new"]).await;
        a.round().await;
        assert!(a.paused("new").await);
        b.pause("old", false).await.unwrap();
        a.round().await;
        assert!(a.paused("new").await, "the old name is another rule now");
    }

    /// The gate is per rule: one that an apply adds waits for its pause too.
    #[tokio::test]
    async fn a_rule_that_comes_later_waits_for_its_shared_pause() {
        let (a, b, _fake) = two_nodes(&["r"]).await;
        a.pause("r", true).await.unwrap();
        b.publish(&[]).await;
        let settled = b.db.lock().await.pauses_settled.clone();
        b.round().await;
        assert!(!settled.has(LC, "r"));
        b.publish(&["r"]).await;
        b.round().await;
        assert!(settled.has(LC, "r") && b.paused("r").await);
    }

    /// The config is per instance: after a swap of names on one of them, a
    /// resume there is not for the other rule of that name.
    #[tokio::test]
    async fn a_resume_reaches_only_the_rule_that_does_the_same() {
        let (a, b, _fake) = two_nodes(&["x"]).await;
        a.pause("x", true).await.unwrap();
        b.round().await;
        let other = RuleDefinition {
            body: "other".into(),
            ..RuleDefinition::for_test()
        };
        let live = LiveRules::of([(LC, "x", other)]);
        a.db.lock().await.live_rules.replace(Some(live));
        a.pause("x", false).await.unwrap();
        b.round().await;
        assert!(b.paused("x").await);
        b.publish(&["x"]).await;
        a.publish(&["x"]).await;
        a.pause("x", false).await.unwrap();
        b.round().await;
        assert!(!b.paused("x").await);
    }

    /// No row yet: the rule is disabled here, and an apply enables it later.
    #[tokio::test]
    async fn a_pause_of_a_disabled_lifecycle_rule_is_kept() {
        let (a, b, _fake) = two_nodes(&["r"]).await;
        b.publish(&["r", "off"]).await;
        a.pause("off", true).await.unwrap_or(());
        b.round().await;
        let settled = b.db.lock().await.pauses_settled.has(LC, "off");
        assert!(settled && b.paused("off").await);
    }
}
