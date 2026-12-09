// SPDX-License-Identifier: BUSL-1.1

//! Typed environment-variable parsing helpers.
//!
//! A `DGP_*` setting is parsed once, by its row of the `tunables!` table
//! (`tuning.rs`), through `lookup_parse` / `lookup_bool` over an injected lookup.

/// An environment lookup. Injected so env-reading logic is testable without
/// touching the process environment.
pub type EnvLookup<'a> = &'a dyn Fn(&str) -> Option<String>;

/// The real process environment, as an [`EnvLookup`]. With
/// [`process_env_os`], the one reader of the process environment: clippy
/// refuses `std::env::var` everywhere else (`clippy.toml`).
#[allow(
    clippy::disallowed_methods,
    reason = "the one reader of the process environment"
)]
pub fn process_env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// [`process_env`] for a value that need not be UTF-8 (a path).
#[allow(
    clippy::disallowed_methods,
    reason = "the one reader of the process environment"
)]
pub fn process_env_os(name: &str) -> Option<std::ffi::OsString> {
    std::env::var_os(name)
}

/// Parse an env var into a typed value, warning on invalid input.
pub fn lookup_parse<T: std::str::FromStr>(env: EnvLookup, var: &str) -> Option<T>
where
    T::Err: std::fmt::Display,
{
    env(var).and_then(|raw| {
        raw.parse()
            .map_err(|e| eprintln!("Warning: ignoring invalid {var}=\"{raw}\": {e}"))
            .ok()
    })
}

/// Parse a boolean env var, returning `default` if absent or
/// unrecognised. Accepts (case-insensitive, trimmed): `true`, `1`,
/// `yes`, `on` as true; `false`, `0`, `no`, `off` as false.
///
/// Unrecognised values log a warning and fall back to `default` so
/// operator typos don't silently flip behaviour in either direction.
pub fn lookup_bool(env: EnvLookup, var: &str, default: bool) -> bool {
    let Some(raw) = env(var) else {
        return default;
    };
    let trimmed = raw.trim();
    match trimmed.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => true,
        "false" | "0" | "no" | "off" => false,
        other => {
            tracing::warn!(
                target: "deltaglider_proxy::config",
                var = %var,
                value = %other,
                "env var `{}={}` is not a recognised boolean (expected true/1/yes/on or \
                 false/0/no/off); falling back to default={}",
                var,
                other,
                default
            );
            default
        }
    }
}
