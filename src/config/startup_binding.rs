// SPDX-License-Identifier: BUSL-1.1

//! What this process bound at startup. Each field is read once at boot, so a change is live only after a restart.

use super::{Config, TlsConfig};
use std::net::SocketAddr;
use std::sync::OnceLock;

#[derive(Debug, Clone, PartialEq)]
pub struct StartupBinding {
    listen_addr: SocketAddr,
    blocking_threads: Option<usize>,
    tls: Option<TlsConfig>,
    config_sync_bucket: Option<String>,
}

static BOUND: OnceLock<StartupBinding> = OnceLock::new();

impl StartupBinding {
    fn of(cfg: &Config) -> Self {
        Self {
            listen_addr: cfg.listen_addr,
            blocking_threads: cfg.blocking_threads,
            tls: cfg.tls.clone(),
            config_sync_bucket: cfg.config_sync_bucket.clone(),
        }
    }

    /// Record what this process runs with. `main` calls it once before it serves; a second call keeps the first.
    pub fn bind(cfg: &Config) {
        let _ = BOUND.set(Self::of(cfg));
    }

    /// The binding of the running process. Without a `bind` (a unit test) the given config is the running one.
    pub fn running(fallback: &Config) -> Self {
        BOUND.get().cloned().unwrap_or_else(|| Self::of(fallback))
    }

    /// `(field, sentence)` for each field of `new` that differs from what this process runs with.
    fn differing(&self, new: &Config) -> Vec<(&'static str, String)> {
        let mut out = Vec::new();
        if self.listen_addr != new.listen_addr {
            out.push((
                "listen_addr",
                format!(
                    "listen address changed to {} — restart required",
                    new.listen_addr
                ),
            ));
        }
        // main.rs sizes the tokio blocking pool before the runtime exists.
        if self.blocking_threads != new.blocking_threads {
            out.push((
                "blocking_threads",
                "blocking thread count changed — restart required".to_string(),
            ));
        }
        // TLS and the sync poller start once: a change is saved but has no effect until a restart.
        if self.tls != new.tls {
            out.push((
                "tls",
                "TLS settings changed — restart required to (re)bind the listener".to_string(),
            ));
        }
        if self.config_sync_bucket != new.config_sync_bucket {
            out.push((
                "config_sync_bucket",
                "config sync bucket changed — restart required to (re)start the sync poller"
                    .to_string(),
            ));
        }
        out
    }

    /// Put the binding of `own` into `incoming`: a restore keeps the bind settings of this node.
    /// One sentence per setting where `incoming` had another value.
    pub fn keep_own(own: &Config, incoming: &mut Config) -> Vec<String> {
        let own = Self::of(own);
        let backup = Self::of(incoming);
        let sentences = own.kept_sentences(&backup);
        let Self {
            listen_addr,
            blocking_threads,
            tls,
            config_sync_bucket,
        } = own;
        incoming.listen_addr = listen_addr;
        incoming.blocking_threads = blocking_threads;
        incoming.tls = tls;
        incoming.config_sync_bucket = config_sync_bucket;
        sentences
    }

    fn kept_sentences(&self, backup: &Self) -> Vec<String> {
        let mut out = Vec::new();
        let shown = |v: Option<String>, none: &str| v.unwrap_or_else(|| none.to_string());
        if self.listen_addr != backup.listen_addr {
            out.push(format!(
                "This node keeps its own listen address {}. The backup has {}.",
                self.listen_addr, backup.listen_addr
            ));
        }
        if self.blocking_threads != backup.blocking_threads {
            let n = |v: Option<usize>| shown(v.map(|n| n.to_string()), "the default");
            out.push(format!(
                "This node keeps its own blocking thread count ({}). The backup has {}.",
                n(self.blocking_threads),
                n(backup.blocking_threads)
            ));
        }
        if self.tls != backup.tls {
            out.push(
                "This node keeps its own TLS settings. The backup has other TLS settings."
                    .to_string(),
            );
        }
        if self.config_sync_bucket != backup.config_sync_bucket {
            out.push(format!(
                "This node keeps its own config sync bucket ({}). The backup has {}.",
                shown(self.config_sync_bucket.clone(), "none"),
                shown(backup.config_sync_bucket.clone(), "none")
            ));
        }
        out
    }

    /// One warning per restart-only field of `new` that this process does not run with yet.
    pub fn warnings(&self, new: &Config) -> Vec<String> {
        self.differing(new).into_iter().map(|(_, w)| w).collect()
    }

    /// The names of those fields.
    pub fn pending(&self, new: &Config) -> Vec<&'static str> {
        self.differing(new).into_iter().map(|(f, _)| f).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    /// R25-6: the second import of the old address said "restart required" for the address that runs.
    #[test]
    fn a_change_back_to_the_running_value_needs_no_restart() {
        let running = Config {
            listen_addr: addr("127.0.0.1:51352"),
            ..Config::default()
        };
        let bound = StartupBinding::of(&running);
        let mut pending = running.clone();
        pending.listen_addr = addr("127.0.0.1:51353");
        assert_eq!(bound.pending(&pending), ["listen_addr"]);
        assert_eq!(
            bound.warnings(&pending),
            ["listen address changed to 127.0.0.1:51353 — restart required"]
        );
        // The live config holds the pending value; the import sets the running one again.
        assert!(bound.warnings(&running).is_empty());
        assert!(bound.pending(&running).is_empty());
    }

    #[test]
    fn every_restart_only_field_is_a_pending_name() {
        let base = Config::default();
        let bound = StartupBinding::of(&base);
        let mut c = base.clone();
        c.listen_addr = addr("127.0.0.1:1");
        c.blocking_threads = Some(3);
        c.tls = Some(TlsConfig {
            enabled: true,
            cert_path: None,
            key_path: None,
        });
        c.config_sync_bucket = Some("s".into());
        assert_eq!(
            bound.pending(&c),
            [
                "listen_addr",
                "blocking_threads",
                "tls",
                "config_sync_bucket"
            ]
        );
    }

    /// R35-7: no sentence names a setting by its field name.
    #[test]
    fn restart_sentences_use_plain_labels() {
        let base = Config::default();
        let bound = StartupBinding::of(&base);
        let mut c = base.clone();
        c.listen_addr = addr("127.0.0.1:1");
        c.blocking_threads = Some(3);
        c.tls = Some(TlsConfig {
            enabled: true,
            cert_path: None,
            key_path: None,
        });
        c.config_sync_bucket = Some("s".into());
        for w in bound.warnings(&c) {
            assert!(!w.contains('_'), "{w}");
        }
    }

    /// R35-1: a restore keeps every bind setting of this node and says what the backup had.
    #[test]
    fn a_restore_keeps_the_bind_settings_of_this_node() {
        let own = Config {
            listen_addr: addr("127.0.0.1:9000"),
            ..Config::default()
        };
        let mut incoming = own.clone();
        incoming.listen_addr = addr("127.0.0.1:9001");
        incoming.blocking_threads = Some(3);
        incoming.tls = Some(TlsConfig {
            enabled: true,
            cert_path: None,
            key_path: None,
        });
        incoming.config_sync_bucket = Some("shared".into());
        let kept = StartupBinding::keep_own(&own, &mut incoming);
        assert_eq!(incoming.listen_addr, own.listen_addr);
        assert_eq!(incoming.blocking_threads, own.blocking_threads);
        assert_eq!(incoming.tls, own.tls);
        assert_eq!(incoming.config_sync_bucket, own.config_sync_bucket);
        assert_eq!(
            kept,
            [
                "This node keeps its own listen address 127.0.0.1:9000. The backup has 127.0.0.1:9001.",
                "This node keeps its own blocking thread count (the default). The backup has 3.",
                "This node keeps its own TLS settings. The backup has other TLS settings.",
                "This node keeps its own config sync bucket (none). The backup has shared.",
            ]
        );
        // A backup with the same settings says nothing.
        let mut same = own.clone();
        assert!(StartupBinding::keep_own(&own, &mut same).is_empty());
    }
}
