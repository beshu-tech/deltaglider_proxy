// SPDX-License-Identifier: BUSL-1.1

//! S3 client construction: the SSRF guard on custom endpoints, the
//! request deadlines and the request timer.

use super::*;

/// The URL kind of a backend: `allow_local` (or `DGP_BACKEND_ALLOW_LOCAL`)
/// opens loopback and plain `http://`; nothing opens link-local or metadata.
pub(crate) fn s3_endpoint_kind(allow_local: bool) -> crate::security::UrlKind {
    s3_endpoint_kind_with(
        allow_local,
        crate::config::tuning::current().backend_allow_local,
    )
}

/// [`s3_endpoint_kind`] with the value of `DGP_BACKEND_ALLOW_LOCAL` given by
/// the caller (a unit test reads no process env).
pub(crate) fn s3_endpoint_kind_with(
    allow_local: bool,
    env_allow: bool,
) -> crate::security::UrlKind {
    if allow_local || env_allow {
        crate::security::UrlKind::BackendDev
    } else {
        crate::security::UrlKind::Backend
    }
}

/// The outbound-URL check of [`guard_s3_endpoint`], without a client: the
/// admin API runs it on a new backend so a refused endpoint is a 400, not a
/// failed engine rebuild (500). Returns the URL kind the resolver enforces.
pub(crate) fn check_s3_endpoint(
    ep: &str,
    allow_local: bool,
) -> Result<crate::security::UrlKind, String> {
    let kind = s3_endpoint_kind(allow_local);
    crate::security::validate_outbound_url(ep, kind).map_err(|e| endpoint_refusal(ep, &e))?;
    Ok(kind)
}

/// Pure: the sentence of a refused endpoint. The setting names are in the
/// linked docs only, because the Add backend dialog has no such control.
fn endpoint_refusal(ep: &str, e: &crate::security::UrlValidationError) -> String {
    use crate::security::UrlValidationError as E;
    let why = match e {
        E::Empty => "it is empty".to_string(),
        E::Parse(_) => "it is not a valid URL".to_string(),
        E::BadScheme(scheme) => format!("it uses {scheme}://, and only https:// is allowed"),
        E::NoHost => "it has no host name".to_string(),
        E::ForbiddenIp(_) => {
            "its address is in a loopback, link-local, private or cloud-metadata network"
                .to_string()
        }
        E::ForbiddenHost(_) => {
            "its host name (such as localhost or a name that ends in .internal) is not allowed"
                .to_string()
        }
    };
    format!(
        "The proxy does not connect to the endpoint {ep:?}, because {why}. An operator can \
         allow http:// and private-network endpoints for a backend in the server \
         configuration. See /_/docs/reference/configuration#s3-backend."
    )
}

/// Point `builder` at the operator-supplied endpoint `ep`, SSRF-guarded:
/// THE one place an S3 client gets a custom endpoint (engine backends,
/// config sync, S3 leases, the reference lock, health and capability
/// probes). A source test refuses a direct `endpoint_url` call elsewhere.
///
/// Rejects endpoints that point at cloud instance-metadata services,
/// RFC1918 / loopback / link-local ranges, or other internal hosts.
/// Without this the S3 client becomes an SSRF pivot: a compromised admin
/// can swap the endpoint to http://169.254.169.254 and the proxy will
/// faithfully relay signed requests against IMDS.
///
/// `BackendDev` keeps the door open for local MinIO so dev/CI deployments
/// still work — opted into via either the typed `BackendConfig::S3.allow_local`
/// field (the preferred path) or the legacy `DGP_BACKEND_ALLOW_LOCAL=true`
/// env var. A hardened production env must keep both off.
#[allow(
    clippy::disallowed_methods,
    reason = "THE endpoint setter: runs the SSRF check first"
)]
pub(crate) fn guard_s3_endpoint(
    builder: aws_sdk_s3::config::Builder,
    ep: &str,
    allow_local: bool,
) -> Result<aws_sdk_s3::config::Builder, String> {
    let kind = check_s3_endpoint(ep, allow_local)?;
    let mut builder = builder.endpoint_url(ep);
    // The text check above cannot see DNS: a name whose record points at
    // IMDS (or rebinds there) passed. Private answers stay allowed: on-prem
    // storage behind internal DNS is normal.
    if let Some(host) = reqwest::Url::parse(ep)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
    {
        builder = builder.http_client(ssrf_guarded_http_client(
            crate::security::SdkSsrfGuardedResolver::new(kind, host.trim_matches(['[', ']'])),
        ));
    }
    Ok(builder)
}

/// The SDK's default HTTPS client (hyper 1 + rustls/aws-lc, env proxy
/// config, SDK connector settings), with an SSRF-guarded DNS resolver.
/// Mirrors `aws_smithy_runtime::client::http::default_https_client`.
pub(super) fn ssrf_guarded_http_client(
    resolver: crate::security::SdkSsrfGuardedResolver,
) -> aws_smithy_runtime_api::client::http::SharedHttpClient {
    use aws_smithy_http_client::{proxy::ProxyConfig, tls, Builder, ConnectorBuilder};
    Builder::new().build_with_connector_fn(move |settings, runtime_components| {
        let mut conn = ConnectorBuilder::default().tls_provider(tls::Provider::Rustls(
            tls::rustls_provider::CryptoMode::AwsLc,
        ));
        conn.set_connector_settings(settings.cloned());
        if let Some(rc) = runtime_components {
            conn.set_sleep_impl(rc.sleep_impl());
        }
        conn.set_proxy_config(Some(ProxyConfig::from_env()));
        conn.build_with_resolver(resolver.clone())
    })
}

/// `DGP_BACKEND_REQUEST_TIMEOUT_SECS` (default 30; 0 turns it off): the
/// deadline for one backend request without a large body, retries included.
/// A hung backend then costs a request this long, not minutes.
pub(crate) fn backend_request_timeout() -> Option<std::time::Duration> {
    crate::config::tuning::current().backend_request_timeout()
}

/// The slowest body rate that an upload's deadline allows for.
const UPLOAD_FLOOR_BYTES_PER_SEC: u64 = 1024 * 1024;

/// Pure: the whole-operation deadline (all SDK attempts included) of an
/// upload of `bytes`: the request deadline `base`, plus one second per MiB
/// of body (`UPLOAD_FLOOR_BYTES_PER_SEC`). `None` (the request deadline is
/// off) leaves uploads without one.
pub(super) fn upload_deadline(
    base: Option<std::time::Duration>,
    bytes: u64,
) -> Option<std::time::Duration> {
    base.map(|b| {
        b.saturating_add(std::time::Duration::from_secs(
            bytes.div_ceil(UPLOAD_FLOOR_BYTES_PER_SEC),
        ))
    })
}

/// The attempt and read timeout of an upload that has no deadline of its
/// own (the request deadline is off, or the upload is one part of a larger
/// one), and of the wait for a CompleteMultipartUpload.
pub(super) const LONG_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3600);

/// Pure: the timeouts of an upload whose whole-operation deadline is
/// `operation` (`None`: it has none). The client's read timeout
/// (`DGP_S3_READ_TIMEOUT_SECS`, 60 s) is a deadline for the whole request,
/// from the first byte of the body to the response headers: a body that
/// needs longer than that to leave (a part of 64 MiB over a slow link) never
/// gets an answer, and every retry sends it again from its start. So an
/// upload carries its own limits: the attempt timeout and the read timeout
/// equal its deadline (or [`LONG_TIMEOUT`]). A body that does not move is
/// ended by the stalled-stream protection (`DGP_S3_STALL_GRACE_SECS`), not
/// by these. The connect timeout stays.
pub(super) fn upload_timeouts(
    operation: Option<std::time::Duration>,
) -> aws_sdk_s3::config::timeout::TimeoutConfig {
    let limit = operation.unwrap_or(LONG_TIMEOUT);
    let mut timeouts = aws_sdk_s3::config::timeout::TimeoutConfig::builder()
        .operation_attempt_timeout(limit)
        .read_timeout(limit);
    if let Some(operation) = operation {
        timeouts = timeouts.operation_timeout(operation);
    }
    timeouts.build()
}

/// `DGP_S3_COMPLETE_TIMEOUT_SECS` (default 900): how long one attempt of a
/// CompleteMultipartUpload may wait for its answer. The backend joins the
/// parts before it answers. Read when a backend is built.
pub(super) fn complete_timeout() -> std::time::Duration {
    crate::config::tuning::current().s3_complete_timeout()
}

/// Pure: the timeouts of a CompleteMultipartUpload: an attempt and its read
/// timeout last `wait`, and the operation has no deadline of its own. The
/// SDK sends at most 3 attempts (`RetryConfig::adaptive`, `max=3` in the
/// `amz-sdk-request` header), so a hung backend holds the object lock, the
/// request slots and the spool for at most 3 x `wait` (45 min by default).
pub(super) fn complete_timeouts(
    wait: std::time::Duration,
) -> aws_sdk_s3::config::timeout::TimeoutConfig {
    aws_sdk_s3::config::timeout::TimeoutConfig::builder()
        .operation_attempt_timeout(wait)
        .read_timeout(wait)
        .build()
}

/// A retry partition of its own for one backend definition. The SDK's
/// default partition is process-wide per region (`s3-<region>`): its retry
/// token bucket and its adaptive rate limiter were shared by every backend
/// in the region, so SlowDowns from one backend slowed the others and
/// emptied their retry quota. A custom partition owns its token bucket and
/// rate limiter; the two clients of one backend share it (a clone). Named
/// by a hash of the definition (the definition holds the secret).
pub(super) fn backend_retry_partition(
    config: &BackendConfig,
) -> aws_sdk_s3::config::retry::RetryPartition {
    use sha2::Digest;
    let fp = crate::coordination::capability::fingerprint(config);
    let hash = hex::encode(sha2::Sha256::digest(fp.as_bytes()));
    aws_sdk_s3::config::retry::RetryPartition::custom(format!("dgp-backend-{}", &hash[..12]))
        .build()
}

impl S3Backend {
    /// `DGP_BACKEND_REQUEST_TIMEOUT_SECS` as a duration; `None` when off.
    /// The deadline of one backend request without a large body.
    pub fn request_timeout() -> Option<std::time::Duration> {
        backend_request_timeout()
    }

    /// Build an S3 client from a BackendConfig without creating an S3Backend.
    /// Useful for one-off operations like testing connectivity. Its
    /// requests are timed under the backend label `unnamed`.
    pub async fn build_client(config: &BackendConfig) -> Result<Client, StorageError> {
        Self::build_client_with(config, None).await
    }

    /// [`Self::build_client`] with a whole-operation deadline (all retries
    /// included) on top of the per-attempt timeouts.
    pub(super) async fn build_client_with(
        config: &BackendConfig,
        operation_timeout: Option<std::time::Duration>,
    ) -> Result<Client, StorageError> {
        let timer = super::timing::RequestTimer::from_tuning(Default::default());
        Self::build_client_in(
            config,
            operation_timeout,
            backend_retry_partition(config),
            timer,
        )
        .await
    }

    /// [`Self::build_client_with`] in the retry partition `partition`,
    /// timed by `timer` (`storage::s3::timing`).
    pub(super) async fn build_client_in(
        config: &BackendConfig,
        operation_timeout: Option<std::time::Duration>,
        partition: aws_sdk_s3::config::retry::RetryPartition,
        timer: super::timing::RequestTimer,
    ) -> Result<Client, StorageError> {
        let (
            endpoint,
            region,
            force_path_style,
            access_key_id,
            secret_access_key,
            allow_local,
            session_token,
        ) = match config {
            BackendConfig::S3 {
                endpoint,
                region,
                force_path_style,
                access_key_id,
                secret_access_key,
                allow_local,
                session_token,
            } => (
                endpoint.clone(),
                region.clone(),
                *force_path_style,
                access_key_id.clone(),
                secret_access_key.clone(),
                *allow_local,
                session_token.clone(),
            ),
            _ => {
                return Err(StorageError::Other(
                    "S3Backend requires S3 configuration".to_string(),
                ))
            }
        };

        // Require explicit credentials — never fall back to the default AWS credential chain
        // (env vars, ~/.aws/credentials, instance metadata, etc.)
        let credentials = match (access_key_id, secret_access_key) {
            (Some(ref key_id), Some(ref secret)) => Credentials::new(
                key_id,
                secret,
                session_token,
                None,
                "deltaglider_proxy-config",
            ),
            _ => {
                return Err(StorageError::Other(
                    "S3 backend requires explicit credentials: set DGP_BE_AWS_ACCESS_KEY_ID and DGP_BE_AWS_SECRET_ACCESS_KEY".to_string(),
                ));
            }
        };

        // Build S3 client directly — no aws-config needed since we use static credentials.
        // Disable automatic request checksums (CRC32/CRC64) added by the SDK by default.
        // S3-compatible stores (Hetzner, MinIO, Backblaze B2) reject these headers with
        // BadRequest. Setting WhenRequired preserves compatibility with both AWS S3 and
        // S3-compatible endpoints. See: Python deltaglider [6.1.1] for the equivalent fix.
        // Per-attempt + read/connect timeouts so a stalled socket fails
        // fast (per multipart part) instead of hanging the whole copy
        // until lease lapse. Phase B streaming relies on these to bound a
        // mid-part GET/PUT. All env-overridable in seconds.
        let tuning = crate::config::tuning::current();
        let (read_timeout, connect_timeout, attempt_timeout, stall_grace) = (
            tuning.s3_read_timeout_secs,
            tuning.s3_connect_timeout_secs,
            tuning.s3_attempt_timeout_secs,
            tuning.s3_stall_grace_secs,
        );
        let mut timeout_config = aws_sdk_s3::config::timeout::TimeoutConfig::builder()
            .read_timeout(std::time::Duration::from_secs(read_timeout))
            .connect_timeout(std::time::Duration::from_secs(connect_timeout))
            .operation_attempt_timeout(std::time::Duration::from_secs(attempt_timeout));
        if let Some(t) = operation_timeout {
            timeout_config = timeout_config.operation_timeout(t);
        }
        let timeout_config = timeout_config.build();
        let stalled_stream_protection =
            aws_sdk_s3::config::StalledStreamProtectionConfig::enabled()
                .grace_period(std::time::Duration::from_secs(stall_grace))
                .build();

        let mut s3_config_builder = aws_sdk_s3::config::Builder::new()
            .behavior_version(BehaviorVersion::latest())
            .region(aws_sdk_s3::config::Region::new(region))
            .credentials_provider(credentials)
            .force_path_style(force_path_style)
            .timeout_config(timeout_config)
            // Adaptive retry = the SDK's rate limiter: a 503 SlowDown from
            // the backend throttles every later request in the partition
            // (HEAD bursts, listings, replication reads) instead of each
            // call site hammering a struggling backend. THE retry layer for
            // throttles, 5xx and timeouts: the application loops retry only
            // what the SDK does not (`objects::is_unidentified_400`). The
            // partition is this backend's own (`backend_retry_partition`).
            .retry_config(aws_sdk_s3::config::retry::RetryConfig::adaptive())
            .retry_partition(partition)
            .stalled_stream_protection(stalled_stream_protection)
            .request_checksum_calculation(
                aws_sdk_s3::config::RequestChecksumCalculation::WhenRequired,
            )
            .response_checksum_validation(
                aws_sdk_s3::config::ResponseChecksumValidation::WhenRequired,
            );

        if let Some(ref ep) = endpoint {
            s3_config_builder = guard_s3_endpoint(s3_config_builder, ep, allow_local)
                .map_err(StorageError::Other)?;
        }

        Ok(timer.client(s3_config_builder))
    }
}

#[cfg(test)]
mod upload_timeout_tests {
    use super::*;
    use std::time::Duration;

    /// An upload's attempt and read timeout are its deadline (or the long
    /// timeout when it has none), so the 60 s read timeout of the client
    /// never ends a body that is still moving.
    #[test]
    fn an_upload_carries_its_own_attempt_and_read_timeout() {
        let t = upload_timeouts(Some(Duration::from_secs(94)));
        assert_eq!(t.operation_timeout(), Some(Duration::from_secs(94)));
        assert_eq!(t.operation_attempt_timeout(), Some(Duration::from_secs(94)));
        assert_eq!(t.read_timeout(), Some(Duration::from_secs(94)));
        assert_eq!(t.connect_timeout(), None, "the connect timeout stays");
        let none = upload_timeouts(None);
        assert_eq!(none.operation_timeout(), None);
        assert_eq!(none.operation_attempt_timeout(), Some(LONG_TIMEOUT));
        assert_eq!(none.read_timeout(), Some(LONG_TIMEOUT));
    }

    /// A Complete waits `DGP_S3_COMPLETE_TIMEOUT_SECS` (900 s by default)
    /// for its answer, not an hour.
    #[test]
    fn a_complete_waits_its_own_bounded_time() {
        let t = complete_timeouts(Duration::from_secs(900));
        assert_eq!(
            t.operation_attempt_timeout(),
            Some(Duration::from_secs(900))
        );
        assert_eq!(t.read_timeout(), Some(Duration::from_secs(900)));
        assert_eq!(t.operation_timeout(), None);
        assert!(complete_timeout() < LONG_TIMEOUT, "the default is bounded");
    }
}

#[cfg(test)]
mod endpoint_refusal_tests {
    use super::check_s3_endpoint;

    /// The refusal says what is refused and who can allow it, with no setting names.
    #[test]
    fn a_refused_endpoint_is_a_plain_sentence() {
        for (ep, why) in [
            ("http://s3.example.com", "it uses http://"),
            ("https://127.0.0.1:9000", "loopback, link-local, private"),
            ("https://localhost:9000", "host name"),
            ("not a url", "not a valid URL"),
        ] {
            let text = check_s3_endpoint(ep, false).unwrap_err();
            assert!(text.contains(why), "{ep}: {text}");
            assert!(text.contains("server configuration"), "{text}");
            assert!(
                text.contains("/_/docs/reference/configuration#s3-backend"),
                "{text}"
            );
            for word in ["allow_local", "DGP_", "dev/CI", "Refusing"] {
                assert!(!text.contains(word), "{ep}: {word} in {text}");
            }
        }
    }
}
