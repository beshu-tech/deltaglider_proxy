// SPDX-License-Identifier: BUSL-1.1

//! THE judge of a config change that gives S3 requests with no key more
//! access than the live state: such a change needs the request to confirm
//! it (header [`CONFIRM_OPEN_ACCESS_HEADER`]). Three things give that
//! access: open access, bucket public prefixes and operator
//! `allow-anonymous` admission blocks. S3 authentication itself is not
//! touched here. Called only by `static_transition_gates`.

use super::Config;
use crate::admission::spec::{ActionSpec, AdmissionBlockSpec, SimpleAction, TaggedAction};
use crate::bucket_policy::PublicPrefixSnapshot;
use crate::iam::{EmptyIamOutcome, IamState};

/// The request header that confirms an [`OpenAccessChange`] by its token.
pub const CONFIRM_OPEN_ACCESS_HEADER: &str = "x-dgp-confirm-open-access";

/// Whether `headers` confirm that an IAM write opens access: a token whose level part is `open`,
/// or `open-unless-restored-users` that a backup restore confirmed for its config. Both name the same effect.
pub fn opening_confirmed(headers: Option<&axum::http::HeaderMap>) -> bool {
    super::confirmed_subjects(headers, CONFIRM_OPEN_ACCESS_HEADER)
        .iter()
        .any(|t| {
            matches!(
                t.split('+').next(),
                Some("open" | "open-unless-restored-users")
            )
        })
}

/// What a request with no key may do. Ordered: a larger level is more access.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum AnonymousAccess {
    /// Refused, except what public prefixes and admission blocks grant.
    Closed,
    /// IAM users sign now; deleting the last one opens every bucket.
    OpenWithoutUsers,
    /// Every request is served with no key.
    Open,
}

impl AnonymousAccess {
    /// The access of the running state.
    pub fn of_state(live: &IamState) -> Self {
        match live {
            IamState::Disabled => Self::Open,
            _ if live.has_iam_users() && live.when_empty() == EmptyIamOutcome::Disabled => {
                Self::OpenWithoutUsers
            }
            _ => Self::Closed,
        }
    }

    fn word(self) -> &'static str {
        match self {
            Self::Closed => "closed",
            Self::OpenWithoutUsers => "open-without-users",
            Self::Open => "open",
        }
    }
}

/// Whether IAM users exist after the change. `Unknown` counts as none (fail closed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsersAfter {
    Known(bool),
    /// A backup restore that also writes iam.json after the config.
    Unknown,
}

/// Objects that a new public prefix lets anyone read and list.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
pub struct PublicScope {
    pub bucket: String,
    /// `""` = every object of the bucket.
    pub prefix: String,
}

/// A widening that the request did not confirm (`open_access` of a refusal body).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct OpenAccessChange {
    /// The value to send in the header: the parts below, joined by `+`.
    pub token: String,
    /// `open`, `open-without-users` or `open-unless-restored-users` when the level rises.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level: Option<&'static str>,
    pub before: &'static str,
    pub after: &'static str,
    /// New public prefixes that no old one covers.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub public: Vec<PublicScope>,
    /// The admission blocks that decide anonymous access change; their effect is not computed.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub admission: bool,
}

impl OpenAccessChange {
    /// An IAM write that removes the last user while `authentication: none` applies.
    pub fn users_removed() -> Self {
        Self {
            token: "open".into(),
            level: Some("open"),
            before: AnonymousAccess::OpenWithoutUsers.word(),
            after: AnonymousAccess::Open.word(),
            public: Vec::new(),
            admission: false,
        }
    }

    /// The refusal line of the change, for API clients.
    pub fn message(&self) -> String {
        let mut what = Vec::new();
        const ALL: &str =
            "anyone with no key can read, write and delete every object, and create and delete buckets";
        match self.level {
            Some("open-without-users") => {
                what.push(format!("{ALL}, once the last IAM user is deleted"))
            }
            Some("open-unless-restored-users") => {
                what.push(format!("{ALL}, unless the restored backup holds IAM users"))
            }
            Some(_) => what.push(ALL.to_string()),
            None => {}
        }
        if !self.public.is_empty() {
            let scopes: Vec<String> = self
                .public
                .iter()
                .map(|s| format!("{}/{}*", s.bucket, s.prefix))
                .collect();
            what.push(format!(
                "anyone with no key can read and list {}",
                scopes.join(", ")
            ));
        }
        if self.admission {
            what.push(
                "the request rules that decide what requests with no key may do change, and \
                 their effect is not computed"
                    .to_string(),
            );
        }
        format!(
            "the change gives requests with no key more access: {}; send the header \
             {CONFIRM_OPEN_ACCESS_HEADER}: {} to confirm it",
            what.join("; "),
            self.token
        )
    }
}

/// The action of an operator block grants anonymous access (exhaustive: a new action must decide).
fn grants_anonymous(block: &AdmissionBlockSpec) -> bool {
    match &block.action {
        ActionSpec::Simple(SimpleAction::AllowAnonymous) => true,
        ActionSpec::Simple(SimpleAction::Deny | SimpleAction::Continue) => false,
        ActionSpec::Tagged(TaggedAction::Reject { .. }) => false,
    }
}

/// The action of an operator block refuses a request (exhaustive: a new action must decide).
fn refuses(block: &AdmissionBlockSpec) -> bool {
    match &block.action {
        ActionSpec::Simple(SimpleAction::Deny)
        | ActionSpec::Tagged(TaggedAction::Reject { .. }) => true,
        ActionSpec::Simple(SimpleAction::AllowAnonymous | SimpleAction::Continue) => false,
    }
}

/// What a window decides: each run of consecutive blocks with one action, as the sorted set of
/// its matches. Order inside such a run and block names change no decision. `None`: a block did
/// not serialize, so the judge cannot compare (it asks).
fn decisions(window: &[AdmissionBlockSpec]) -> Option<Vec<(String, Vec<String>)>> {
    let mut runs: Vec<(String, Vec<String>)> = Vec::new();
    for block in window {
        let action = serde_json::to_string(&block.action).ok()?;
        let matched = serde_json::to_string(&block.match_).ok()?;
        match runs.last_mut() {
            Some((last, set)) if *last == action => set.push(matched),
            _ => runs.push((action, vec![matched])),
        }
    }
    for (_, set) in &mut runs {
        set.sort();
    }
    Some(runs)
}

/// `new` is `old` with refusing blocks added, in any place: such a change cannot let a request through or show a
/// key (a listing ignores `reject` blocks and a `deny` only hides).
/// Names do not count. A block that does not serialize is not equal (the judge asks).
fn only_adds_refusals(old: &[AdmissionBlockSpec], new: &[AdmissionBlockSpec]) -> bool {
    let key = |b: &AdmissionBlockSpec| {
        Some((
            serde_json::to_string(&b.action).ok()?,
            serde_json::to_string(&b.match_).ok()?,
        ))
    };
    let mut kept = 0;
    for block in new {
        let same = match (old.get(kept), key(block)) {
            (Some(o), Some(k)) => key(o).is_some_and(|ok| ok == k),
            _ => false,
        };
        if same {
            kept += 1;
        } else if !refuses(block) {
            return false;
        }
    }
    kept == old.len()
}

/// The first 16 hex digits of the SHA-256 of `text`.
fn digest(text: &str) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(text.as_bytes()))[..16].to_string()
}

impl Config {
    /// The users that this config leaves in place: the declarative reconcile
    /// makes the DB match its list; other writes keep the live users.
    pub fn users_after(&self, live: &IamState, iam_restored: bool) -> UsersAfter {
        if iam_restored {
            UsersAfter::Unknown
        } else if matches!(self.iam_mode, crate::config_sections::IamMode::Declarative) {
            UsersAfter::Known(!self.iam_users.is_empty())
        } else {
            UsersAfter::Known(live.has_iam_users())
        }
    }

    /// The public prefixes of `self` that no public prefix of `old` covers.
    fn added_public_scopes(&self, old: &Config) -> Vec<PublicScope> {
        let (old, new) = (
            PublicPrefixSnapshot::from_config(&old.buckets),
            PublicPrefixSnapshot::from_config(&self.buckets),
        );
        let mut added: Vec<PublicScope> = self
            .buckets
            .keys()
            .map(|b| b.to_ascii_lowercase())
            .flat_map(|bucket| {
                new.public_prefixes_for_bucket(&bucket)
                    .iter()
                    .filter(|p| !old.is_public_read(&bucket, p))
                    .map(|p| PublicScope {
                        bucket: bucket.clone(),
                        prefix: p.clone(),
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        added.sort();
        added.dedup();
        added
    }

    /// The operator blocks that can change what a request with no key may
    /// do. They all precede the public-prefix blocks, so with a public
    /// prefix or open access every block counts; else the blocks up to the
    /// last `allow-anonymous` one.
    fn anonymous_window(blocks: &[AdmissionBlockSpec], every_block: bool) -> &[AdmissionBlockSpec] {
        if every_block {
            return blocks;
        }
        match blocks.iter().rposition(grants_anonymous) {
            Some(last) => &blocks[..=last],
            None => &[],
        }
    }

    /// THE decision. `None`: the change gives no more access, or `confirmed`
    /// holds its token. `old` is the running config, `live` its IAM state.
    pub fn open_access_change(
        &self,
        old: &Config,
        live: &IamState,
        users: UsersAfter,
        confirmed: &[String],
    ) -> Option<OpenAccessChange> {
        let before = AnonymousAccess::of_state(live);
        let (after, level_token) = match (self.empty_iam_outcome(), users) {
            (EmptyIamOutcome::Disabled, UsersAfter::Known(true)) => {
                (AnonymousAccess::OpenWithoutUsers, "open-without-users")
            }
            (EmptyIamOutcome::Disabled, UsersAfter::Known(false)) => {
                (AnonymousAccess::Open, "open")
            }
            (EmptyIamOutcome::Disabled, UsersAfter::Unknown) => {
                (AnonymousAccess::Open, "open-unless-restored-users")
            }
            _ => (AnonymousAccess::Closed, ""),
        };
        let level = (after > before).then_some(level_token);
        // With every request open before or after, a public prefix adds nothing.
        let public = if before == AnonymousAccess::Open || after == AnonymousAccess::Open {
            Vec::new()
        } else {
            self.added_public_scopes(old)
        };
        let every_block = after == AnonymousAccess::Open
            || !PublicPrefixSnapshot::from_config(&self.buckets).is_empty();
        let window_after = decisions(Self::anonymous_window(&self.admission_blocks, every_block));
        let window_before = decisions(Self::anonymous_window(&old.admission_blocks, every_block));
        // Open with no refusing block lets every request through already: no block can add to it.
        let all_open_before =
            before == AnonymousAccess::Open && !old.admission_blocks.iter().any(refuses);
        // A window that cannot be compared asks (fail closed).
        let windows = serde_json::to_string(&(&window_before, &window_after)).ok();
        let admission = match (&window_before, &window_after, &windows) {
            (Some(b), Some(a), Some(_)) => {
                !all_open_before && (every_block || !a.is_empty()) && a != b
            }
            _ => true,
        } && !only_adds_refusals(&old.admission_blocks, &self.admission_blocks);

        let mut parts: Vec<String> = level.iter().map(|l| l.to_string()).collect();
        if !public.is_empty() {
            let text: Vec<String> = public
                .iter()
                .map(|s| format!("{}/{}", s.bucket, s.prefix))
                .collect();
            parts.push(format!("public@{}", digest(&text.join("\n"))));
        }
        if admission {
            let text = windows.as_deref().unwrap_or("not comparable");
            parts.push(format!("admission@{}", digest(text)));
        }
        if parts.is_empty() {
            return None;
        }
        let token = parts.join("+");
        (!confirmed.contains(&token)).then(|| OpenAccessChange {
            token,
            level,
            before: before.word(),
            after: after.word(),
            public,
            admission,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_iam_write_reads_only_the_level_part_of_a_token() {
        let with = |v: &str| {
            let mut h = axum::http::HeaderMap::new();
            h.insert(CONFIRM_OPEN_ACCESS_HEADER, v.parse().unwrap());
            opening_confirmed(Some(&h))
        };
        assert!(with("open"));
        assert!(with("open-unless-restored-users"));
        assert!(with(
            "open-unless-restored-users+admission@0123456789abcdef"
        ));
        assert!(with(
            "open+public@0123456789abcdef+admission@0123456789abcdef"
        ));
        assert!(!with("open-without-users"));
        assert!(!with("public@0123456789abcdef+admission@0123456789abcdef"));
        assert!(!with("opener"));
        assert!(!opening_confirmed(None));
    }
    use crate::iam::{AuthConfig, IamIndex, IamUser};

    fn pair() -> AuthConfig {
        AuthConfig {
            access_key_id: "AKBOOTSTRAPKEY01".into(),
            secret_access_key: "bootstrap-secret-0123456789".into(),
        }
    }

    fn cfg(with_pair: bool, none: bool) -> Config {
        let mut c = Config::default();
        if with_pair {
            let p = pair();
            c.access_key_id = Some(p.access_key_id);
            c.secret_access_key = Some(p.secret_access_key);
        }
        c.authentication = none.then(|| "none".to_string());
        c
    }

    fn users(when_empty: EmptyIamOutcome) -> IamState {
        let user = IamUser {
            id: 1,
            name: "ci-uploader".into(),
            access_key_id: "AKCIUPLOADER0001".into(),
            secret_access_key: "s".into(),
            enabled: true,
            created_at: String::new(),
            permissions: vec![],
            group_ids: vec![],
            auth_source: "local".into(),
            iam_policies: vec![],
            mapped: Default::default(),
        };
        IamIndex::build_iam_state(vec![user], vec![], when_empty)
    }

    fn judge_from(old: &Config, live: &IamState, new: &Config) -> Option<String> {
        let after = new.users_after(live, false);
        new.open_access_change(old, live, after, &[])
            .map(|c| c.token)
    }

    fn judge(live: &IamState, new: &Config) -> Option<String> {
        judge_from(&Config::default(), live, new)
    }

    /// The Step 1 cases (measured on a running proxy) and the rest of the table.
    #[test]
    fn widening_truth_table() {
        let legacy = IamState::Legacy(pair());
        let deny = IamState::from_outcome(EmptyIamOutcome::DenyAll);
        // Bootstrap keys only: open access is ignored while the pair exists.
        assert_eq!(judge(&legacy, &cfg(true, true)).as_deref(), None);
        // Bootstrap keys only, the pair removed with open access set: every bucket opens.
        assert_eq!(judge(&legacy, &cfg(false, true)).as_deref(), Some("open"));
        // The pair removed with auto-detect: every request is refused, no widening.
        assert_eq!(judge(&legacy, &cfg(false, false)).as_deref(), None);
        // No pair, no user, auto-detect → open access.
        assert_eq!(judge(&deny, &cfg(false, true)).as_deref(), Some("open"));
        // IAM users with the pair as their fallback: nothing changes.
        assert_eq!(
            judge(&users(EmptyIamOutcome::Legacy(pair())), &cfg(true, true)).as_deref(),
            None
        );
        // IAM users, the pair removed with open access set: the last user delete opens.
        assert_eq!(
            judge(&users(EmptyIamOutcome::Legacy(pair())), &cfg(false, true)).as_deref(),
            Some("open-without-users")
        );
        assert_eq!(
            judge(&users(EmptyIamOutcome::DenyAll), &cfg(false, true)).as_deref(),
            Some("open-without-users")
        );
        // Already open, or already open once users go: no widening.
        assert_eq!(
            judge(&IamState::Disabled, &cfg(false, true)).as_deref(),
            None
        );
        assert_eq!(
            judge(&users(EmptyIamOutcome::Disabled), &cfg(false, true)).as_deref(),
            None
        );
        // Narrowing is never asked.
        assert_eq!(
            judge(&IamState::Disabled, &cfg(true, false)).as_deref(),
            None
        );
    }

    fn public(prefixes: &[(&str, &str)]) -> Config {
        let mut c = cfg(true, false);
        for (bucket, prefix) in prefixes {
            c.buckets
                .entry(bucket.to_string())
                .or_default()
                .public_prefixes
                .push(prefix.to_string());
        }
        c
    }

    /// A new public prefix asks, with its scope; one that an old prefix covers does not.
    #[test]
    fn a_new_public_prefix_asks() {
        let live = IamState::Legacy(pair());
        let none = public(&[]);
        let new = public(&[("releases", "pub/"), ("downloads", "")]);
        let change = new
            .open_access_change(&none, &live, UsersAfter::Known(false), &[])
            .expect("asks");
        assert_eq!(change.level, None);
        assert_eq!(
            change.public,
            vec![
                PublicScope {
                    bucket: "downloads".into(),
                    prefix: String::new()
                },
                PublicScope {
                    bucket: "releases".into(),
                    prefix: "pub/".into()
                },
            ]
        );
        assert!(change.token.starts_with("public@"), "{}", change.token);
        assert!(
            change.message().contains("releases/pub/*"),
            "{}",
            change.message()
        );
        // Covered by an old prefix, or removed: nothing new.
        let wide = public(&[("releases", "")]);
        assert_eq!(
            judge_from(&wide, &live, &public(&[("releases", "pub/")])),
            None
        );
        assert_eq!(judge_from(&new, &live, &none), None);
        assert_eq!(judge_from(&new, &live, &new), None);
        // Another scope gives another token: an old confirmation does not cover it.
        let other = public(&[("releases", "beta/")]);
        assert_ne!(judge_from(&none, &live, &other), Some(change.token.clone()));
        // Open access before or after covers every object already.
        let mut open = new.clone();
        open.access_key_id = None;
        open.secret_access_key = None;
        open.authentication = Some("none".into());
        assert_eq!(judge_from(&none, &live, &open).as_deref(), Some("open"));
        assert_eq!(judge_from(&none, &IamState::Disabled, &open), None);
        // Signed IAM users do not change what a public prefix serves.
        assert!(judge_from(&none, &users(EmptyIamOutcome::DenyAll), &new).is_some());
    }

    fn block(name: &str, action: &str) -> AdmissionBlockSpec {
        serde_yaml::from_str(&format!(
            "name: {name}\nmatch:\n  bucket: releases\naction: {action}\n"
        ))
        .unwrap()
    }

    fn with_blocks(mut c: Config, blocks: &[AdmissionBlockSpec]) -> Config {
        c.admission_blocks = blocks.to_vec();
        c
    }

    /// An admission change that can touch anonymous access asks (its effect is not computed).
    #[test]
    fn an_admission_change_that_can_grant_asks() {
        let live = IamState::Legacy(pair());
        let base = cfg(true, false);
        let allow = block("anon", "allow-anonymous");
        let deny = block("stop", "deny");
        let asks = |old: Vec<AdmissionBlockSpec>, new: Vec<AdmissionBlockSpec>, c: &Config| {
            let (old, new) = (with_blocks(c.clone(), &old), with_blocks(c.clone(), &new));
            new.open_access_change(&old, &live, UsersAfter::Known(false), &[])
                .map(|ch| (ch.admission, ch.token))
        };
        // A new allow-anonymous block.
        let (admission, token) = asks(vec![], vec![allow.clone()], &base).expect("asks");
        assert!(admission && token.starts_with("admission@"), "{token}");
        // A deny block removed in front of an allow-anonymous one.
        assert!(asks(
            vec![deny.clone(), allow.clone()],
            vec![allow.clone()],
            &base
        )
        .is_some());
        // A deny block after the last allow-anonymous one, or with no grant at all: no effect.
        assert!(asks(
            vec![allow.clone()],
            vec![allow.clone(), deny.clone()],
            &base
        )
        .is_none());
        assert!(asks(vec![], vec![deny.clone()], &base).is_none());
        assert!(asks(vec![allow.clone()], vec![], &base).is_none());
        // With a public prefix every block counts: a removed deny block can open it.
        let pubbed = public(&[("releases", "")]);
        assert!(asks(vec![deny.clone()], vec![], &pubbed).is_some());
        // A deny block that is only added cannot open anything, at the end or in front.
        for new in [
            vec![allow.clone(), deny.clone()],
            vec![deny.clone(), allow.clone()],
        ] {
            assert!(asks(vec![allow.clone()], new, &pubbed).is_none());
        }
        // An added reject block asks nothing either: a listing ignores it, also in front of a globbed allow-anonymous block.
        let reject = block("nope", "{type: reject, status: 429}");
        let globbed: AdmissionBlockSpec = serde_yaml::from_str(
            "name: zips\nmatch:\n  bucket: releases\n  path_glob: \"*.zip\"\naction: allow-anonymous\n",
        )
        .unwrap();
        for (old, new, scope) in [
            (
                vec![globbed.clone()],
                vec![reject.clone(), globbed.clone()],
                &base,
            ),
            (
                vec![globbed.clone()],
                vec![reject.clone(), globbed.clone()],
                &pubbed,
            ),
            (
                vec![allow.clone()],
                vec![allow.clone(), reject.clone()],
                &pubbed,
            ),
            (
                vec![allow.clone()],
                vec![reject.clone(), deny.clone(), allow.clone()],
                &pubbed,
            ),
        ] {
            assert!(asks(old.clone(), new.clone(), scope).is_none(), "{new:?}");
        }
        // An added continue or allow-anonymous block in front still asks.
        let cont = block("go-on", "continue");
        assert!(asks(
            vec![globbed.clone()],
            vec![cont.clone(), globbed.clone()],
            &base
        )
        .is_some());
        assert!(asks(
            vec![globbed.clone()],
            vec![allow.clone(), globbed.clone()],
            &base
        )
        .is_some());
        assert!(asks(vec![], vec![deny.clone()], &pubbed).is_none());
        // A deny block that is changed (its match narrowed), and an allow block that comes with an added deny block, still ask.
        let mut moved = deny.clone();
        moved.match_.bucket = Some("other".into());
        assert!(asks(vec![deny.clone()], vec![moved], &pubbed).is_some());
        assert!(asks(vec![], vec![deny.clone(), allow.clone()], &pubbed).is_some());
        // With open access the same holds.
        let open = cfg(false, true);
        let open_live = IamState::Disabled;
        let (old, new) = (
            with_blocks(open.clone(), std::slice::from_ref(&deny)),
            with_blocks(open, &[]),
        );
        let ch = new
            .open_access_change(&old, &open_live, UsersAfter::Known(false), &[])
            .expect("asks");
        assert!(ch.admission && ch.level.is_none());
        // Order inside a run of one action and names decide nothing; order across actions does.
        let deny2: AdmissionBlockSpec = serde_yaml::from_str(
            "name: stop2\nmatch:\n  source_ip_list: [\"192.0.2.0/24\"]\naction: deny\n",
        )
        .unwrap();
        let mut renamed = deny.clone();
        renamed.name = "halt".into();
        let pubbed = public(&[("releases", "")]);
        let pair_of = |a: &AdmissionBlockSpec, b: &AdmissionBlockSpec| vec![a.clone(), b.clone()];
        assert!(asks(pair_of(&deny, &deny2), pair_of(&deny2, &deny), &pubbed).is_none());
        assert!(asks(vec![deny.clone()], vec![renamed], &pubbed).is_none());
        assert!(asks(pair_of(&deny, &allow), pair_of(&allow, &deny), &pubbed).is_some());
        // Open with no refusing block lets every request through: no block can add to it.
        let none_before = with_blocks(cfg(false, true), &[]);
        for added in [vec![allow.clone()], vec![deny.clone(), allow.clone()]] {
            let new = with_blocks(cfg(false, true), &added);
            assert!(new
                .open_access_change(&none_before, &open_live, UsersAfter::Known(false), &[])
                .is_none());
        }
    }

    /// Several parts make one token; only that token confirms the change.
    #[test]
    fn the_parts_join_into_one_token() {
        let live = IamState::Legacy(pair());
        let old = cfg(true, true);
        let mut new = with_blocks(
            public(&[("releases", "pub/")]),
            &[block("anon", "allow-anonymous")],
        );
        new.access_key_id = None;
        new.secret_access_key = None;
        new.authentication = Some("none".into());
        let ch = new
            .open_access_change(&old, &live, UsersAfter::Known(true), &[])
            .expect("asks");
        // IAM users still sign: the public prefix and the block serve requests with no key now.
        assert_eq!(ch.level, Some("open-without-users"));
        let parts: Vec<&str> = ch.token.split('+').collect();
        assert_eq!(parts.len(), 3, "{}", ch.token);
        assert_eq!(parts[0], "open-without-users");
        assert!(parts[1].starts_with("public@") && parts[2].starts_with("admission@"));
        let confirm = |t: &str| {
            new.open_access_change(&old, &live, UsersAfter::Known(true), &[t.to_string()])
        };
        assert!(confirm("open-without-users").is_some());
        assert!(confirm(&ch.token).is_none());
    }

    #[test]
    fn users_after_follows_the_write() {
        let live = users(EmptyIamOutcome::DenyAll);
        let c = cfg(false, true);
        assert_eq!(c.users_after(&live, false), UsersAfter::Known(true));
        assert_eq!(
            c.users_after(&IamState::Disabled, false),
            UsersAfter::Known(false)
        );
        assert_eq!(c.users_after(&live, true), UsersAfter::Unknown);
        let mut decl = c.clone();
        decl.iam_mode = crate::config_sections::IamMode::Declarative;
        assert_eq!(decl.users_after(&live, false), UsersAfter::Known(false));
    }

    /// A restore that also writes users cannot say who exists: it asks, as if none.
    #[test]
    fn an_unknown_user_set_asks() {
        let live = users(EmptyIamOutcome::DenyAll);
        let c = cfg(false, true);
        let change = c
            .open_access_change(&Config::default(), &live, UsersAfter::Unknown, &[])
            .unwrap();
        assert_eq!(change.token, "open-unless-restored-users");
        assert_eq!((change.before, change.after), ("closed", "open"));
    }

    #[test]
    fn only_the_exact_token_confirms() {
        let live = IamState::Legacy(pair());
        let c = cfg(false, true);
        let ask = |confirmed: &[&str]| {
            let confirmed: Vec<String> = confirmed.iter().map(|s| s.to_string()).collect();
            c.open_access_change(
                &Config::default(),
                &live,
                UsersAfter::Known(false),
                &confirmed,
            )
        };
        assert!(ask(&[]).is_some());
        assert!(ask(&["open-without-users"]).is_some());
        assert!(ask(&["closed"]).is_some());
        assert!(ask(&["open"]).is_none());
        assert!(ask(&["x", "open"]).is_none());
        assert!(ask(&[])
            .unwrap()
            .message()
            .contains(CONFIRM_OPEN_ACCESS_HEADER));
    }
}
