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
                    "listen_addr changed to {} — restart required",
                    new.listen_addr
                ),
            ));
        }
        // main.rs sizes the tokio blocking pool before the runtime exists.
        if self.blocking_threads != new.blocking_threads {
            out.push((
                "blocking_threads",
                "blocking_threads changed — restart required".to_string(),
            ));
        }
        // TLS and the sync poller start once: a change is saved but has no effect until a restart.
        if self.tls != new.tls {
            out.push((
                "tls",
                "tls config changed — restart required to (re)bind the listener".to_string(),
            ));
        }
        if self.config_sync_bucket != new.config_sync_bucket {
            out.push((
                "config_sync_bucket",
                "config_sync_bucket changed — restart required to (re)start the sync poller"
                    .to_string(),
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
            ["listen_addr changed to 127.0.0.1:51353 — restart required"]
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
}
