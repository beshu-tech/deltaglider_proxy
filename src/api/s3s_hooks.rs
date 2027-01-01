// SPDX-License-Identifier: BUSL-1.1

//! The two s3s hooks the S3 router installs: the secret-key lookup s3s
//! verifies signatures with, and the access check that binds the identity
//! our SigV4 middleware resolved to the key s3s verified.
//!
//! They live in the library (not `startup.rs`) so the middleware-vs-s3s
//! contract test drives the same hooks as production.

use s3s::access::{S3Access, S3AccessContext};
use s3s::auth::{S3Auth, SecretKey};

use crate::iam::{IamState, SharedIamState};

/// s3s secret-key provider backed by the live IAM state.
#[derive(Clone)]
pub struct DeltaGliderS3sAuth {
    pub iam_state: SharedIamState,
    /// The coordination status (`Default`: no coordination bucket).
    pub coordination: crate::coordination::CoordinationStatus,
}

#[async_trait::async_trait]
impl S3Auth for DeltaGliderS3sAuth {
    async fn get_secret_key(&self, access_key: &str) -> s3s::S3Result<SecretKey> {
        let iam = self.iam_state.load();
        // The users of an unconfirmed IAM database are not looked up (the
        // SigV4 middleware refuses first; this is the second gate).
        let iam = self
            .coordination
            .credential_view(&iam)
            .map_err(|_| s3s::s3_error!(ServiceUnavailable))?;
        match iam {
            IamState::Disabled => {
                // s3s verifies every signed request, open mode included (it
                // needs the secret to read aws-chunked bodies). Open mode
                // accepts the "same access key + secret" dummy pattern
                // (test/test, anonymous/anonymous); any other pair fails
                // with SignatureDoesNotMatch, as the docs and the startup
                // banner say.
                Ok(SecretKey::from(access_key.to_string()))
            }
            IamState::Legacy(auth)
                if crate::security::secret_eq(
                    access_key.as_bytes(),
                    auth.access_key_id.as_bytes(),
                ) =>
            {
                // The pair comes from `Config::bootstrap_pair` (same rule);
                // checked again here, where the signature is verified.
                Ok(SecretKey::from(
                    if crate::iam::secret::is_usable(&auth.secret_access_key) {
                        auth.secret_access_key.as_str()
                    } else {
                        crate::security::unmatchable_secret()
                    },
                ))
            }
            // An unknown or disabled key id: a secret nobody has, so s3s
            // answers SignatureDoesNotMatch as for a wrong secret.
            IamState::Iam(index) => Ok(SecretKey::from(index.signing_secret(access_key))),
            _ => Ok(SecretKey::from(
                crate::security::unmatchable_secret().to_string(),
            )),
        }
    }
}

/// The only S3 operations the anonymous (`$anonymous`) principal may run:
/// public reads and public listings. Judged on the s3s operation, never on
/// the method or the query text.
const ANONYMOUS_OPS: [&str; 4] = ["GetObject", "HeadObject", "ListObjects", "ListObjectsV2"];

/// Pure: whether the anonymous principal may run the s3s operation `op`.
pub(crate) fn anonymous_may_run(op: &str) -> bool {
    ANONYMOUS_OPS.contains(&op)
}

/// The access hook's answer, after the body-size check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HookVerdict {
    /// The key id has no principal: SignatureDoesNotMatch.
    Unresolved,
    /// `$anonymous` asked for an operation it may not run: AccessDenied.
    AnonymousOperation,
    /// s3s verified another identity than the one resolved: SignatureDoesNotMatch.
    Mismatch,
    /// The recorded IAM verdict refuses: AccessDenied.
    Denied,
    /// The post-verification gates decide.
    Gates,
}

/// Pure: THE order of the access hook. The IAM verdict is answered only
/// after the identity is bound to the key s3s verified.
pub(crate) fn hook_verdict(
    op: &str,
    unresolved: bool,
    resolved: Option<&crate::iam::AuthenticatedUser>,
    verified: Option<&str>,
    denied: bool,
) -> HookVerdict {
    if unresolved {
        return HookVerdict::Unresolved;
    }
    if resolved.is_some_and(|u| u.is_anonymous()) && !anonymous_may_run(op) {
        return HookVerdict::AnonymousOperation;
    }
    if !crate::api::auth::resolved_identity_is_verified(resolved, verified) {
        return HookVerdict::Mismatch;
    }
    if denied {
        HookVerdict::Denied
    } else {
        HookVerdict::Gates
    }
}

/// s3s access hook: refuses a request unless s3s verified the identity the
/// SigV4 middleware resolved, then answers the authorization verdict that
/// the IAM middleware recorded, then runs the post-verification gates.
///
/// THE order: no layer before this hook shows an authorization verdict (or
/// anything else that depends on which key ids exist) to a caller whose
/// signature s3s has not verified. This hook runs after s3s checked the
/// signature and before s3s reads any body (`ops/mod.rs`: the access check
/// precedes `extract_full_body`, and no operation handler has run).
#[derive(Clone)]
pub struct VerifiedIdentityS3sAccess;

#[async_trait::async_trait]
impl S3Access for VerifiedIdentityS3sAccess {
    async fn check(&self, cx: &mut S3AccessContext<'_>) -> s3s::S3Result<()> {
        // The outer middleware resolves identity and records the IAM verdict;
        // this hook binds it to the key s3s verified and answers it.
        check_grant_xml_body_size(
            cx.s3_op().name(),
            cx.headers().get(axum::http::header::CONTENT_LENGTH),
        )?;
        let verified = cx.credentials().map(|c| c.access_key.clone());
        let resolved = crate::iam::request_principal(cx.extensions_mut()).cloned();
        let unresolved = cx
            .extensions_mut()
            .get::<crate::api::auth::UnresolvedCredential>()
            .is_some();
        let denied = cx
            .extensions_mut()
            .get::<crate::iam::middleware::AuthzDenied>()
            .cloned();
        let verdict = hook_verdict(
            cx.s3_op().name(),
            unresolved,
            resolved.as_deref(),
            verified.as_deref(),
            denied.is_some(),
        );
        match verdict {
            // No principal for the key id: s3s could verify only another identity.
            HookVerdict::Unresolved => Err(s3s::s3_error!(SignatureDoesNotMatch)),
            HookVerdict::AnonymousOperation => {
                tracing::warn!(
                    "SECURITY | event=anonymous_operation_refused | op={}",
                    cx.s3_op().name()
                );
                Err(s3s::s3_error!(AccessDenied))
            }
            HookVerdict::Mismatch => {
                // s3s verified another identity than the one we resolved.
                tracing::warn!(
                    "SECURITY | event=identity_mismatch | resolved={} | verified={}",
                    resolved
                        .as_ref()
                        .map(|u| u.access_key_id.as_str())
                        .unwrap_or(""),
                    verified.as_deref().unwrap_or("<none>")
                );
                Err(s3s::s3_error!(SignatureDoesNotMatch))
            }
            HookVerdict::Denied | HookVerdict::Gates => {
                // Only a real verified credential counts as an auth success
                // for the brute-force limiter; anonymous/open requests don't.
                if verified.is_some() {
                    if let Some(outcome) =
                        cx.extensions_mut().get::<crate::api::auth::AuthOutcome>()
                    {
                        outcome.mark_verified();
                        if resolved.as_deref().is_some_and(|u| !u.is_anonymous()) {
                            outcome.mark_identified();
                        }
                    }
                }
                // The IAM verdict is shown only now: the signature is verified
                // (or the request needs none: anonymous, open access).
                if let Some(denied) = denied {
                    // Audit-log every IAM denial with the resolved (action,
                    // bucket, key) the check evaluated.
                    crate::audit::audit_traffic(
                        "access_denied",
                        &denied.user,
                        &format!("{:?}", denied.action),
                        cx.headers(),
                        &denied.bucket,
                        &denied.key,
                    );
                    return Err(s3s::s3_error!(AccessDenied));
                }
                // The maintenance + backend-health gates run HERE, after s3s
                // verified the signature: their 503 names a busy bucket or a
                // backend's state, which a forged signature must not learn.
                let (method, path) = (cx.method().clone(), cx.uri().path().to_owned());
                let query = cx.uri().query().map(str::to_owned);
                // Through the one error bridge, like the form-POST path: the
                // client gets the gate's own message, and the response layer
                // adds the 503's `Retry-After`.
                crate::maintenance::gate::check_verified_request_q(
                    cx.extensions_mut(),
                    &method,
                    &path,
                    query.as_deref(),
                )
                .map_err(s3s::S3Error::from)
            }
        }
    }
}

/// The largest XML request body s3s reads (s3s default: 20 MB). The
/// largest legitimate one, CompleteMultipartUpload with 10,000 parts, an
/// entity-escaped ETag, a SHA-256 checksum and indentation per part, is
/// about 2.1 MB; the cap leaves room for longer ETags and DeleteObjects
/// with 1,000 entity-escaped keys.
pub const S3S_XML_MAX_BODY_SIZE: usize = 4 * 1024 * 1024;

/// The largest file part s3s reads for a `PostObject`. The router never lets
/// such a request reach s3s (the browser form is served by the form handler,
/// every other multipart POST is refused), so this is a second bound.
pub const S3S_POST_OBJECT_MAX_FILE_SIZE: u64 = 1024 * 1024;

/// The operations whose XML body s3s parses through a `Grantee` start tag,
/// the only tag whose attributes it iterates (`Grant` and `TargetGrant` in
/// s3s 0.14 `xml/generated.rs`; re-check on an s3s bump). quick-xml 0.40 (pinned by
/// s3s 0.14) checks those attributes for duplicate names in O(N²)
/// (RUSTSEC-2026-0194): a 1 MB tag of 140,000 attributes took 17 s of CPU
/// in a release build. Their bodies get a smaller cap.
const GRANT_XML_OPS: [&str; 4] = [
    "PutBucketAcl",
    "PutObjectAcl",
    "PutBucketLogging",
    "RestoreObject",
];

/// An S3 ACL holds at most 100 grants: a few tens of KB of XML.
pub const GRANT_XML_MAX_BODY_SIZE: u64 = 64 * 1024;

/// Pure: refuses a `GRANT_XML_OPS` body whose `Content-Length` is over
/// `GRANT_XML_MAX_BODY_SIZE`. Without a valid `Content-Length`, s3s
/// refuses a non-empty XML body itself (`MissingContentLength`), and hyper
/// never delivers more bytes than the header names.
pub(crate) fn check_grant_xml_body_size(
    op: &str,
    content_length: Option<&axum::http::HeaderValue>,
) -> s3s::S3Result<()> {
    let len = content_length
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok());
    match len {
        Some(len) if GRANT_XML_OPS.contains(&op) && len > GRANT_XML_MAX_BODY_SIZE => {
            Err(s3s::s3_error!(
                MaxMessageLengthExceeded,
                "the {op} body is over {GRANT_XML_MAX_BODY_SIZE} bytes"
            ))
        }
        _ => Ok(()),
    }
}

/// s3s holds a whole signed aws-chunked chunk in memory to check it; SDKs sign 64 to 128 KiB.
const S3S_SIGNED_CHUNK_MAX_SIZE: usize = 16 * 1024 * 1024;

/// The s3s configuration the S3 router runs with.
/// `clock_skew_secs`: `DGP_CLOCK_SKEW_SECONDS` ([`crate::config::RuntimeTuning`]).
pub fn s3s_config(clock_skew_secs: u32) -> std::sync::Arc<s3s::config::StaticConfigProvider> {
    // Pass the documented skew tolerance to s3s; it used its own default.
    let mut config = s3s::config::S3Config::default();
    config.presigned_url_max_skew_time_secs = clock_skew_secs;
    config.xml_max_body_size = S3S_XML_MAX_BODY_SIZE;
    config.post_object_max_file_size = S3S_POST_OBJECT_MAX_FILE_SIZE;
    // The ingest owns the object size limit (`max_object_size`, may exceed 5 GiB).
    config.put_object_max_size = None;
    // AWS has no `x-s3s-payload-length` header: a client must not set the body length with it.
    config.payload_length_extension = false;
    config.aws_chunked_stream_max_chunk_size = S3S_SIGNED_CHUNK_MAX_SIZE;
    // ONE list of headers that may stay unsigned: ours.
    config.unsigned_amz_header_allowlist = crate::api::auth::UNSIGNED_AMZ_EXEMPT
        .iter()
        .map(|h| h.to_string())
        .collect();
    std::sync::Arc::new(s3s::config::StaticConfigProvider::new(std::sync::Arc::new(
        config,
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use s3s::config::S3ConfigProvider as _;

    /// An enabled user whose stored secret is empty, blank or an `${env:…}`
    /// ref gets no usable secret from the lookup: a signature made with that
    /// value never verifies.
    #[tokio::test]
    async fn a_user_without_a_usable_secret_gets_the_unmatchable_secret() {
        use s3s::auth::S3Auth as _;
        for stored in ["", "  ", "${env:ADMIN_SK}"] {
            let user = crate::iam::IamUser {
                id: 1,
                name: "admin".into(),
                access_key_id: "AKNOSECRET".into(),
                secret_access_key: stored.into(),
                enabled: true,
                created_at: String::new(),
                permissions: vec![],
                group_ids: vec![],
                auth_source: "local".into(),
                iam_policies: vec![],
                mapped: Default::default(),
            };
            let auth = DeltaGliderS3sAuth {
                iam_state: std::sync::Arc::new(arc_swap::ArcSwap::from_pointee(IamState::Iam(
                    crate::iam::IamIndex::from_users(vec![user]),
                ))),
                coordination: Default::default(),
            };
            let secret = auth.get_secret_key("AKNOSECRET").await.unwrap();
            assert_eq!(
                secret.expose(),
                crate::security::unmatchable_secret(),
                "{stored:?}"
            );
        }
    }

    #[test]
    fn the_anonymous_principal_runs_only_reads_and_lists() {
        for op in ["GetObject", "HeadObject", "ListObjects", "ListObjectsV2"] {
            assert!(anonymous_may_run(op), "{op}");
        }
        for op in [
            "ListMultipartUploads",
            "ListParts",
            "ListObjectVersions",
            "ListBuckets",
            "HeadBucket",
            "GetBucketAcl",
            "GetBucketVersioning",
            "GetBucketLocation",
            "GetObjectAcl",
            "GetObjectTagging",
            "GetObjectAttributes",
            "PutObject",
            "CreateMultipartUpload",
            "DeleteObject",
            "PostObject",
        ] {
            assert!(!anonymous_may_run(op), "{op}");
        }
    }

    /// The `?` of `text` that do not end the `check_grant_xml_body_size(..)`
    /// call. A `?` inside its arguments counts; the call is not cut out.
    fn stray_questions(text: &str) -> usize {
        let name = "check_grant_xml_body_size(";
        let at = text.find(name).expect("the allowed size check");
        let open = at + name.len();
        let mut depth = 1usize;
        let close = text[open..]
            .char_indices()
            .find(|&(_, c)| {
                match c {
                    '(' => depth += 1,
                    ')' => depth -= 1,
                    _ => {}
                }
                depth == 0
            })
            .map(|(i, _)| open + i)
            .expect("the size check is closed");
        let ends_call = text[close + 1..].starts_with('?');
        text.matches('?').count() - usize::from(ends_call)
    }

    #[test]
    fn the_hook_guard_sees_a_question_mark_inside_the_size_check_arguments() {
        let ok = "check_grant_xml_body_size(op, cx.headers().get(h))?;\nlet x = 1;";
        assert_eq!(stray_questions(ok), 0);
        let inside = "check_grant_xml_body_size(op, cx.identity()?)?;";
        assert_eq!(stray_questions(inside), 1);
        let after = "check_grant_xml_body_size(op, h)?;\nlet v = other()?;";
        assert_eq!(stray_questions(after), 1);
        let before = "let v = other()?;\ncheck_grant_xml_body_size(op, h);";
        assert_eq!(stray_questions(before), 1);
    }

    /// Source guard, on the body of the live `check` only: nothing refuses
    /// before `hook_verdict`, and the recorded verdict is read only there
    /// and in the `Denied | Gates` arm, after the identity binding.
    #[test]
    fn the_authorization_verdict_is_answered_after_the_identity_is_verified() {
        crate::source_scan::subject::require_defined(
            "the_authorization_verdict_is_answered_after_the_identity_is_verified",
            &["hook_verdict"],
        );
        let body = crate::source_scan::prod_fn_text("src/api/s3s_hooks.rs", "check");
        let call = body
            .find("hook_verdict(")
            .expect("check calls hook_verdict");
        let arm = body
            .find("HookVerdict::Denied | HookVerdict::Gates")
            .expect("the arm that answers the recorded verdict");
        assert!(call < arm, "the arm comes before the verdict call");
        let before_call = &body[..call];
        for bad in ["return Err", "Err(", "AccessDenied"] {
            assert!(
                !before_call.contains(bad),
                "`{bad}` before hook_verdict in check: a refusal there skips the identity binding"
            );
        }
        // `?` refuses too. Allowed: the one that ends the grant XML size check,
        // which reads only the operation and Content-Length, never the identity.
        assert_eq!(
            stray_questions(before_call),
            0,
            "`?` before hook_verdict in check (other than the one that ends the identity-free \
             size check): a refusal there skips the identity binding"
        );
        let before_arm = &body[..arm];
        assert_eq!(
            before_arm.matches("denied").count(),
            2,
            "the recorded verdict is read before the Denied | Gates arm (only its binding and \
             `denied.is_some()` are allowed)"
        );
    }

    /// The identity binding wins over the recorded verdict, and the
    /// anonymous operation check wins over both.
    #[test]
    fn hook_verdict_truth_table() {
        let alice = crate::iam::AuthenticatedUser::new("alice", "AKALICE".to_string(), vec![]);
        let anon = crate::iam::AuthenticatedUser::new(
            crate::iam::types::ANONYMOUS_USER_NAME,
            String::new(),
            vec![],
        );
        let v = hook_verdict;
        assert_eq!(
            v("GetObject", true, Some(&alice), Some("AKALICE"), true),
            HookVerdict::Unresolved
        );
        assert_eq!(
            v("HeadBucket", false, Some(&anon), None, true),
            HookVerdict::AnonymousOperation
        );
        assert_eq!(
            v("GetObject", false, Some(&anon), None, true),
            HookVerdict::Denied
        );
        assert_eq!(
            v("GetObject", false, Some(&alice), Some("AKBOB"), true),
            HookVerdict::Mismatch
        );
        assert_eq!(
            v("GetObject", false, Some(&alice), None, true),
            HookVerdict::Mismatch
        );
        assert_eq!(
            v("GetObject", false, Some(&alice), Some("AKALICE"), true),
            HookVerdict::Denied
        );
        assert_eq!(
            v("GetObject", false, Some(&alice), Some("AKALICE"), false),
            HookVerdict::Gates
        );
        assert_eq!(
            v("PutObject", false, None, Some("AKX"), false),
            HookVerdict::Gates
        );
    }

    #[test]
    fn s3s_reads_a_post_object_file_up_to_a_small_cap() {
        assert_eq!(
            s3s_config(900).snapshot().post_object_max_file_size,
            S3S_POST_OBJECT_MAX_FILE_SIZE
        );
    }

    #[test]
    fn s3s_reads_xml_bodies_up_to_the_cap() {
        assert_eq!(
            s3s_config(900).snapshot().xml_max_body_size,
            S3S_XML_MAX_BODY_SIZE
        );
    }

    #[test]
    fn the_non_aws_payload_length_header_is_off() {
        assert!(!s3s_config(900).snapshot().payload_length_extension);
    }

    #[test]
    fn a_signed_chunk_holds_at_most_16_mib() {
        let max = s3s_config(900).snapshot().aws_chunked_stream_max_chunk_size;
        assert_eq!(max, 16 * 1024 * 1024);
    }

    /// The largest legitimate XML body fits under the cap and parses.
    #[test]
    fn the_largest_complete_multipart_upload_fits_the_cap() {
        let mut xml = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <CompleteMultipartUpload xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">\n",
        );
        let sha256 = "47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=";
        for n in 1..=10_000 {
            xml.push_str(&format!(
                "    <Part>\n        <ETag>&quot;{n:032x}&quot;</ETag>\n        \
                 <ChecksumSHA256>{sha256}</ChecksumSHA256>\n        \
                 <PartNumber>{n}</PartNumber>\n    </Part>\n"
            ));
        }
        xml.push_str("</CompleteMultipartUpload>\n");
        assert!(
            xml.len() <= S3S_XML_MAX_BODY_SIZE,
            "{} bytes > cap {}",
            xml.len(),
            S3S_XML_MAX_BODY_SIZE
        );
        let mut de = s3s::xml::Deserializer::new(xml.as_bytes());
        let parsed: s3s::dto::CompletedMultipartUpload =
            s3s::xml::Deserialize::deserialize(&mut de).expect("parses");
        assert_eq!(parsed.parts.map(|p| p.len()), Some(10_000));
    }

    #[test]
    fn grant_xml_bodies_over_the_cap_are_refused() {
        let len = |n: u64| axum::http::HeaderValue::from_str(&n.to_string()).unwrap();
        let over = len(GRANT_XML_MAX_BODY_SIZE + 1);
        let at = len(GRANT_XML_MAX_BODY_SIZE);
        for op in GRANT_XML_OPS {
            let err = check_grant_xml_body_size(op, Some(&over)).unwrap_err();
            assert_eq!(err.code(), &s3s::S3ErrorCode::MaxMessageLengthExceeded);
            assert!(check_grant_xml_body_size(op, Some(&at)).is_ok());
            assert!(check_grant_xml_body_size(op, None).is_ok());
        }
        for op in ["CompleteMultipartUpload", "DeleteObjects", "PutObject"] {
            assert!(check_grant_xml_body_size(op, Some(&over)).is_ok());
        }
    }

    /// The worst `Grantee` tag the cap lets through: about 9,300 distinct
    /// attributes. It took 0.07 s (release) and 0.4 s (debug) to refuse, and
    /// the parse grows with the square of the attributes: the cap is the bound.
    #[test]
    fn the_worst_grantee_tag_under_the_cap_parses_fast() {
        // That timing holds for this cap only: a larger one needs a new measure.
        assert_eq!(GRANT_XML_MAX_BODY_SIZE, 64 * 1024);
        let mut xml = String::from("<AccessControlPolicy><AccessControlList><Grant><Grantee");
        let alphabet: Vec<char> = ('a'..='z').chain('A'..='Z').collect();
        'outer: for a in &alphabet {
            for b in &alphabet {
                for c in &alphabet {
                    if xml.len() as u64 + 200 > GRANT_XML_MAX_BODY_SIZE {
                        break 'outer;
                    }
                    xml.push_str(&format!(" {a}{b}{c}=''"));
                }
            }
        }
        xml.push_str(
            "><ID>x</ID></Grantee><Permission>READ</Permission></Grant>\
             </AccessControlList></AccessControlPolicy>",
        );
        assert!(xml.len() as u64 <= GRANT_XML_MAX_BODY_SIZE);
        let (done, parsed) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut de = s3s::xml::Deserializer::new(xml.as_bytes());
            let _: Result<s3s::dto::AccessControlPolicy, _> =
                s3s::xml::Deserialize::deserialize(&mut de);
            let _ = done.send(());
        });
        // 150 times the measured debug time: only a worse parser takes it.
        parsed
            .recv_timeout(std::time::Duration::from_secs(60))
            .expect("the parse of a capped tag takes minutes");
    }
}
