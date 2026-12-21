// SPDX-License-Identifier: BUSL-1.1

//! Log level of the S3 errors that the s3s crate reports. s3s logs EVERY error of an
//! operation at ERROR (`s3s::ops`: "op returns error", "failed to prepare", and the bare
//! `error=` event of `ops::call`'s `#[instrument(err)]`), a normal 403 or 404 included.
//! [`DemoteClientRefusals`] moves the ones with a status below 500 to DEBUG. A server error,
//! and an error it cannot read, stay at ERROR. The DEBUG event has a target of this crate,
//! because the log filter holds `s3s::ops` at INFO.

use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::layer::{Context, Layer};

/// The target and the two messages of the s3s error log (crate `s3s`, `ops/mod.rs` `call`).
const S3S_OPS: &str = "s3s::ops";
const OP_MESSAGES: [&str; 2] = ["op returns error", "failed to prepare"];

/// A layer that logs an S3 client refusal at DEBUG instead of ERROR.
pub struct DemoteClientRefusals;

#[derive(Default)]
struct ErrFields {
    message: String,
    /// The error text: field `err` (Debug form) or `error` (Display form).
    err: Option<String>,
}

impl Visit for ErrFields {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        match field.name() {
            "message" => self.message = format!("{value:?}"),
            "err" | "error" => self.err = Some(format!("{value:?}")),
            _ => {}
        }
    }
}

/// The HTTP status of an `S3Error`, read from its `Debug` or `Display` text: the highest of the status of its
/// code and every `status_code: ..` in the text (the message can hold client text, so a match there can only
/// raise it). `None` when the text is no `S3Error` or its code is unknown (the caller then keeps ERROR). The test
/// `the_text_of_real_errors_gives_their_status` pins both texts to the s3s version in use.
fn status_of(text: &str) -> Option<u16> {
    let rest = text
        .strip_prefix("S3Error(Inner { code: ")
        .or_else(|| text.strip_prefix("S3Error { code: "))?;
    let code = rest.split([',', ' ', '(']).next()?;
    let by_code = s3s::S3ErrorCode::from_bytes(code.as_bytes())
        .filter(|c| !matches!(c, s3s::S3ErrorCode::Custom(_)))?
        .status_code()
        .map(|s| s.as_u16())?;
    let explicit = text.split("status_code: ").skip(1).filter_map(|tail| {
        let tail = tail.strip_prefix("Some(").unwrap_or(tail);
        if tail.starts_with("None") {
            return None;
        }
        let digits: String = tail
            .chars()
            .skip_while(|c| !c.is_ascii_digit())
            .take_while(char::is_ascii_digit)
            .collect();
        Some(digits.parse().unwrap_or(500))
    });
    Some(explicit.fold(by_code, u16::max))
}

impl<S: Subscriber> Layer<S> for DemoteClientRefusals {
    fn event_enabled(&self, event: &Event<'_>, _ctx: Context<'_, S>) -> bool {
        let meta = event.metadata();
        if *meta.level() != Level::ERROR || meta.target() != S3S_OPS {
            return true;
        }
        let mut fields = ErrFields::default();
        event.record(&mut fields);
        if !fields.message.is_empty() && !OP_MESSAGES.contains(&fields.message.as_str()) {
            return true;
        }
        let Some((err, status)) = fields
            .err
            .as_deref()
            .and_then(|e| status_of(e).map(|s| (e, s)))
        else {
            return true;
        };
        if status >= 500 {
            return true;
        }
        tracing::debug!(target: "deltaglider_proxy::client_refusal_log", status, err, "{}", fields.message);
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use s3s::{s3_error, S3Error, S3ErrorCode};
    use tracing_subscriber::layer::SubscriberExt;

    /// Both texts of an error give the same status.
    fn both(e: &S3Error) -> Option<u16> {
        let (d, s) = (status_of(&format!("{e:?}")), status_of(&format!("{e}")));
        assert_eq!(d, s, "{e:?} / {e}");
        d
    }

    #[test]
    fn the_text_of_real_errors_gives_their_status() {
        assert_eq!(both(&s3_error!(AccessDenied)), Some(403));
        assert_eq!(both(&s3_error!(NoSuchKey)), Some(404));
        assert_eq!(both(&s3_error!(InternalError)), Some(500));
        assert_eq!(both(&s3_error!(ServiceUnavailable)), Some(503));
        // A message cannot move the code.
        let tricky = s3_error!(InternalError, "code: AccessDenied, status_code: Some(403");
        assert_eq!(both(&tricky), Some(500));
        // An explicit status counts too, and the higher one decides.
        let mut missing = S3Error::new(S3ErrorCode::NoSuchKey);
        missing.set_status_code(http::StatusCode::PRECONDITION_FAILED);
        assert_eq!(both(&missing), Some(412));
        let mut broken = S3Error::new(S3ErrorCode::AccessDenied);
        broken.set_status_code(http::StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(both(&broken), Some(503));
        // Text that is no S3Error, and a code that is not known: no status.
        assert_eq!(status_of("hyper::Error(Canceled)"), None);
        assert_eq!(both(&S3Error::new(S3ErrorCode::Custom("Odd".into()))), None);
    }

    /// The ERROR lines a fmt subscriber with the layer prints for `emit`.
    fn error_lines(emit: impl FnOnce()) -> String {
        let capture = crate::test_log_capture::capture_with(|sink| {
            tracing_subscriber::registry()
                .with(DemoteClientRefusals)
                .with(
                    tracing_subscriber::fmt::layer()
                        .with_ansi(false)
                        .with_writer(sink),
                )
        });
        emit();
        capture
            .text()
            .lines()
            .filter(|l| l.contains("ERROR"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn a_client_refusal_is_not_an_error_line() {
        for (err, op) in [
            (s3_error!(AccessDenied), "GetObject"),
            (s3_error!(NoSuchKey), "GetObject"),
            (s3_error!(SignatureDoesNotMatch), "PutObject"),
        ] {
            let got = error_lines(|| {
                tracing::error!(target: "s3s::ops", op, ?err, "op returns error");
                tracing::error!(target: "s3s::ops", ?err, "failed to prepare");
                tracing::error!(target: "s3s::ops", error = %err);
            });
            assert_eq!(got, "", "{err:?}");
        }
    }

    #[test]
    fn a_server_error_and_other_errors_stay_error_lines() {
        let server = s3_error!(InternalError);
        let got = error_lines(
            || tracing::error!(target: "s3s::ops", op = "PutObject", err = ?server, "op returns error"),
        );
        assert!(got.contains("op returns error"), "{got}");
        let got = error_lines(
            || tracing::error!(target: "s3s::ops", err = "not an S3Error", "op returns error"),
        );
        assert!(got.contains("op returns error"), "{got}");
        let got = error_lines(|| tracing::error!(target: "s3s::ops", "something else broke"));
        assert!(got.contains("something else broke"), "{got}");
        let got = error_lines(
            || tracing::error!(target: "deltaglider_proxy::x", err = ?s3_error!(AccessDenied), "op returns error"),
        );
        assert!(got.contains("op returns error"), "{got}");
    }
}
