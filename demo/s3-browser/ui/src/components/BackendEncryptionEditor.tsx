/**
 * BackendEncryptionEditor — per-backend encryption subsection inside
 * each card on BackendsPanel.
 *
 * Wraps four mode choices ({none, aes256-gcm-proxy, sse-kms, sse-s3})
 * + the proxy-AES key-generation flow (via `aesKeyGen`). On Apply,
 * constructs a targeted `storage` section PUT that replaces ONLY
 * this backend's `encryption` block and leaves every sibling backend
 * and every non-encryption field on this backend untouched.
 *
 * Layer isolation: the editor knows nothing about other backends.
 * The parent BackendsPanel hands it the current summary + a save
 * callback that composes the section-PUT body from the pending
 * change + the rest of the backends list. This keeps the editor
 * testable in isolation and prevents it from accidentally stomping
 * sibling config.
 */
import { useState, useId } from 'react';
import { Button, Checkbox, Input, Select, Space, Typography } from 'antd';
import { Alert } from './Alert';
import {
  LockOutlined,
  SafetyOutlined,
  WarningOutlined,
  CheckCircleOutlined,
  ReloadOutlined,
} from '@ant-design/icons';
import type { BackendCapabilityVerdict, BackendEncryptionSummary, BackendEncryptionMode } from '../adminApi';
import { atomicWrites, needsAtomicWrites } from '../atomicWrites';
import AtomicWritesNotice from './AtomicWritesNotice';
import { useColors } from '../ThemeContext';
import { useCardStyles } from './shared-styles';
import { generateAesKeyHex } from '../aesKeyGen';
import { useCopyToClipboard } from '../useCopyToClipboard';
import { aesKeyPatch, encryptionKeyEnvVar } from '../backendEncryptionPayload';
import LegacyKeyBanner from './LegacyKeyBanner';
import { ConversionStatusLine } from './ConversionStatus';
import { useFocusRegion } from '../hooks/useRestoreFocus';
import type { ConversionView } from '../adminApi';
import LabelledSwitch from './LabelledSwitch';

const { Text } = Typography;

/**
 * Wire shape of one backend's encryption block as it appears inside
 * a section-PUT body under `storage.backends[i].encryption`.
 *
 * Optional fields match the server's `BackendEncryptionConfig` enum —
 * the operator sends only the fields their chosen mode uses; the
 * server validates via `Config::check`.
 */
export interface BackendEncryptionPatch {
  mode: BackendEncryptionMode;
  key?: string;
  key_id?: string | null;
  kms_key_id?: string;
  bucket_key_enabled?: boolean;
  legacy_key?: string | null;
  legacy_key_id?: string | null;
  opaque_etag?: boolean;
}

interface Props {
  /** Backend name — used only for the env-var hint. */
  backendName: string;
  /** Current server-side summary (non-secret only). */
  current: BackendEncryptionSummary;
  /**
   * Called when the operator clicks Apply. Parent is responsible
   * for: (1) composing the full section-PUT body, (2) running the
   * validate+confirm flow if desired, (3) persisting, and (4)
   * refreshing the summary after success.
   *
   * Returns a Promise that resolves on success. Editor uses the
   * resolution to clear its pending-change state.
   */
  onApply: (patch: BackendEncryptionPatch) => Promise<void>;
  /** An env variable sets this backend's key: show the mode, offer no edits. */
  readOnly?: boolean;
  /**
   * Drop the decrypt-only legacy key (`legacy_key: null`). Offered on the
   * shim banner, enabled only when the server's scan finds nothing that
   * still needs the key. Resolves on success.
   */
  onClearLegacy?: (legacyKeyId: string) => Promise<void>;
  /** The conversions of the buckets that take this backend's setting:
   *  one status row each. */
  conversions?: ReadonlyArray<{ bucket: string; view: ConversionView }>;
  /** Which buckets take this setting (`backendBucketCountText`); shown
   *  under the status line. */
  usage?: string | null;
  /** The backend's atomic-writes verdict (GET /backends `capability`).
   *  Proxy AES needs atomic writes: without them the mode and the key
   *  rotation are disabled, with the reason and "Check again". */
  capability?: BackendCapabilityVerdict;
  /** Backend type (`s3` or `filesystem`). Opaque ETags apply to S3 only. */
  backendType?: string | null;
  /** Toggle `opaque_etag` on a proxy-AES S3 backend without touching its keys. */
  onToggleOpaqueEtag?: (opaqueEtag: boolean) => Promise<void>;
  /** The server's sentence why proxy AES is not offered (GET /backends
   *  `proxy_unavailable`). */
  proxyUnavailable?: string | null;
}

export default function BackendEncryptionEditor({
  backendName,
  backendType,
  current,
  onApply,
  onToggleOpaqueEtag,
  readOnly,
  onClearLegacy,
  conversions,
  usage,
  capability,
  proxyUnavailable,
}: Props) {
  const atomic = atomicWrites(capability);
  const noAtomic = atomic.kind === 'missing';
  const atomicReason = needsAtomicWrites(backendName, atomic);
  const uid = useId();
  const colors = useColors();
  const { cardStyle, inputRadius } = useCardStyles();

  // Pending edit state. `null` = no pending change (summary is the
  // authoritative view). Non-null = operator is staging something.
  const [pending, setPending] = useState<BackendEncryptionPatch | null>(null);
  // Proxy-AES key generation UX: show the generated hex ONCE, gate
  // Apply behind a "stored safely" checkbox so the operator can't
  // accidentally click through without saving it off-box.
  const [pendingKey, setPendingKey] = useState<string | null>(null);
  const [storedSafelyChecked, setStoredSafelyChecked] = useState(false);
  const [applying, setApplying] = useState(false);
  const editRegion = useFocusRegion(pending !== null);
  const [togglingOpaque, setTogglingOpaque] = useState(false);

  const tone = current.mode !== 'none' ? colors.ACCENT_GREEN : colors.TEXT_MUTED;

  // Mode options shown in the dropdown. SSE-KMS/SSE-S3 are S3-only,
  // but the editor doesn't know the backend type here — the server
  // rejects native modes on filesystem via Config::check and the
  // resulting warning surfaces in the Apply dialog. Keeping the
  // dropdown uniform keeps the UI shape predictable; the error
  // path is always specific.
  const modeOptions: Array<{ value: BackendEncryptionMode; label: string; disabled?: boolean }> = [
    { value: 'none', label: 'None (plaintext)' },
    {
      value: 'aes256-gcm-proxy',
      label: noAtomic ? 'AES-256-GCM (proxy-side) — needs atomic writes' : 'AES-256-GCM (proxy-side)',
      // Encryption needs atomic writes (N2); the current mode stays shown.
      disabled: noAtomic && current.mode !== 'aes256-gcm-proxy',
    },
    { value: 'sse-kms', label: 'SSE-KMS (AWS KMS)' },
    { value: 'sse-s3', label: 'SSE-S3 (AWS-managed AES256)' },
  ];

  const startEdit = (mode: BackendEncryptionMode) => {
    if (mode === 'aes256-gcm-proxy') {
      // Generate a fresh key up front. The operator confirms
      // they've stored it before we allow Apply.
      const key = generateAesKeyHex();
      setPendingKey(key);
      setStoredSafelyChecked(false);
      setPending(aesKeyPatch(key, current));
    } else if (mode === 'sse-kms') {
      setPendingKey(null);
      setStoredSafelyChecked(false);
      setPending({ mode, kms_key_id: '', bucket_key_enabled: true });
    } else if (mode === 'sse-s3') {
      setPendingKey(null);
      setStoredSafelyChecked(false);
      setPending({ mode });
    } else {
      // none → disable. No further input needed.
      setPendingKey(null);
      setStoredSafelyChecked(false);
      setPending({ mode: 'none' });
    }
  };

  const cancelEdit = () => {
    setPending(null);
    setPendingKey(null);
    setStoredSafelyChecked(false);
  };

  const { copy } = useCopyToClipboard();
  const copyKey = async () => {
    if (!pendingKey) return;
    await copy(pendingKey, { successMessage: 'Key copied to clipboard' });
  };

  const canApply = (): boolean => {
    if (!pending) return false;
    switch (pending.mode) {
      case 'aes256-gcm-proxy':
        // Key must be set AND operator must confirm they saved it.
        return Boolean(pending.key) && storedSafelyChecked;
      case 'sse-kms':
        return Boolean(pending.kms_key_id && pending.kms_key_id.trim());
      case 'sse-s3':
      case 'none':
        return true;
    }
  };

  // A disabled Apply states its reason as text (never a silent grey button).
  const applyBlockedReason = (): string | null => {
    if (!pending || canApply()) return null;
    if (pending.mode === 'aes256-gcm-proxy') {
      return pending.key
        ? 'Confirm that you stored the key safely to apply.'
        : 'Generate or enter a key to apply.';
    }
    if (pending.mode === 'sse-kms') return 'Enter a KMS key id to apply.';
    return null;
  };

  const doApply = async () => {
    if (!pending || !canApply()) return;
    setApplying(true);
    try {
      await onApply(pending);
      cancelEdit();
    } catch {
      // Parent already surfaces the error message; editor just
      // stays in the current state so the operator can retry.
    } finally {
      setApplying(false);
    }
  };

  // A key change retires the current proxy key into the legacy slot. While
  // that slot holds another key, the server refuses it (section_level.rs,
  // "the legacy slot still holds key id ..."), so do not offer it.
  const keyChangeBlocked = current.mode === 'aes256-gcm-proxy' && current.shim_active;
  const keyChangeBlockedReason =
    'The legacy key slot still holds an older key. Clear the legacy key before you change the key or the mode.';

  // Header row: current status + top-level action.
  const modeLabel =
    current.mode === 'aes256-gcm-proxy'
      ? 'AES-256-GCM (proxy)'
      : current.mode === 'sse-kms'
        ? 'SSE-KMS'
        : current.mode === 'sse-s3'
          ? 'SSE-S3'
          : 'None (plaintext)';
  const detail =
    current.mode === 'aes256-gcm-proxy' && current.key_id
      ? `key id ${current.key_id}`
      : current.mode === 'sse-kms' && current.kms_key_id
        ? current.kms_key_id
        : null;
  // While the mode Select is shown it already names the current mode, so the
  // label says only "Encryption" (one fact, one place). While an edit is open
  // the Select is hidden, and the label names the current mode instead.
  const statusLine = (
    <Text style={{ fontSize: 13, fontFamily: 'var(--font-ui)', color: colors.TEXT_PRIMARY }}>
      Encryption{pending && (
        <>: <strong style={{ color: tone }}>{modeLabel}</strong></>
      )}
      {detail && (
        <span style={{ marginLeft: 4, fontFamily: 'var(--font-mono)', fontSize: 12, overflowWrap: 'anywhere' }}>
          ({detail})
        </span>
      )}
    </Text>
  );

  return (
    <div
      style={{
        ...cardStyle,
        marginTop: 8,
        marginBottom: 0,
        padding: '8px 12px',
        background: colors.BG_ELEVATED,
      }}
    >
      {/* Wraps on narrow screens: the Select drops below the label instead
          of squeezing the label to one letter per line. */}
      <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8, flexWrap: 'wrap' }}>
        <div style={{ display: 'flex', alignItems: 'flex-start', gap: 8, minWidth: 0 }}>
          <LockOutlined style={{ fontSize: 14, color: tone, marginTop: 4 }} />
          <div style={{ minWidth: 0 }}>
            {statusLine}
            {usage && (
              <Text
                type="secondary"
                data-testid="backend-encryption-counts"
                style={{ display: 'block', fontSize: 12 }}
                title="A bucket without an encryption setting of its own takes this backend's setting."
              >
                {usage}
              </Text>
            )}
            {/* The conversions of its buckets: part of the status block.
               Resume is a job request, not a config write: offered also
               when an env var makes the encryption read-only. */}
            {!pending &&
              (conversions ?? []).map((c) => (
                <ConversionStatusLine key={c.bucket} bucket={c.bucket} view={c.view} backend={backendName} capability={capability} legacyKey={current.shim_active} />
              ))}
          </div>
        </div>
        {!pending && !readOnly && (
          <Space wrap>
            {current.mode === 'aes256-gcm-proxy' && (
              <Button
                size="small"
                icon={<ReloadOutlined />}
                onClick={() => startEdit('aes256-gcm-proxy')}
                disabled={keyChangeBlocked || noAtomic}
                title={keyChangeBlocked ? keyChangeBlockedReason : (atomicReason ?? undefined)}
                aria-describedby={!keyChangeBlocked && atomicReason ? `${uid}-rotate-reason` : undefined}
              >
                Rotate key
              </Button>
            )}
            {current.mode === 'aes256-gcm-proxy' && !keyChangeBlocked && atomicReason && (
              <Text id={`${uid}-rotate-reason`} type="secondary" style={{ fontSize: 12 }}>
                {atomicReason}
              </Text>
            )}
            <span data-testid="encryption-mode-select">
              <Select
                aria-label="Encryption mode"
                value={current.mode}
                onChange={(v) => startEdit(v as BackendEncryptionMode)}
                options={modeOptions}
                disabled={keyChangeBlocked}
                title={keyChangeBlocked ? keyChangeBlockedReason : undefined}
                size="small"
                style={{ width: 220, maxWidth: '100%' }}
              />
            </span>
          </Space>
        )}
      </div>

      {/* Shim banner. Info-level: the shim is an intentional
         transition state, not an error. Points the operator at the
         follow-up action (clear legacy_key when objects are gone). */}
      {keyChangeBlocked && !pending && !readOnly && (
        <Text type="secondary" style={{ fontSize: 12, display: 'block', marginTop: 4 }}>
          {keyChangeBlockedReason}
        </Text>
      )}
      {!readOnly && (noAtomic || pending?.mode === 'aes256-gcm-proxy') && (
        <div style={{ marginTop: 8 }}>
          <AtomicWritesNotice backend={backendName} capability={capability} proxyUnavailable={proxyUnavailable} />
        </div>
      )}
      {current.mode === 'aes256-gcm-proxy' && !pending && !readOnly && backendType === 's3' && onToggleOpaqueEtag && (
        <div style={{ marginTop: 8, display: 'flex', alignItems: 'flex-start', gap: 8 }}>
          <LabelledSwitch
            size="small"
            data-testid="backend-opaque-etag-switch"
            label="Opaque ETags (not the MD5)"
            checked={!!current.opaque_etag}
            loading={togglingOpaque}
            onChange={(checked) => {
              setTogglingOpaque(true);
              void onToggleOpaqueEtag(checked).finally(() => setTogglingOpaque(false));
            }}
          />
          <div>
            <Text style={{ fontSize: 12, display: 'block' }}>Opaque ETags (not the MD5)</Text>
            <Text type="secondary" style={{ fontSize: 11, display: 'block' }}>
              Show the backend&apos;s stored ETag instead of the plaintext MD5. Passthrough uploads skip listing tokens.
            </Text>
          </div>
        </div>
      )}
      {current.shim_active && !pending && (
        <LegacyKeyBanner backendName={backendName} legacyKeyId={current.legacy_key_id} readOnly={readOnly} onClearLegacy={onClearLegacy} />
      )}

      {/* Per-mode edit surface. Renders only when `pending` is set. */}
      {pending && (
        <div ref={editRegion} style={{ marginTop: 12 }}>
          {/* The single most-misunderstood fact about at-rest encryption:
              enabling it does NOT rewrite existing objects. Say so up front. */}
          {pending.mode !== 'none' && (
            <Alert
              type="info"
              showIcon
              style={{ fontSize: 12, marginBottom: 8 }}
              title="Applies to newly written objects only"
              description={
                <span>
                  Objects already stored on <code>{backendName}</code> are NOT
                  re-encrypted — they stay on disk exactly as they are until
                  something rewrites them.{' '}
                  {pending.mode === 'aes256-gcm-proxy'
                    ? <>After you apply, the proxy offers a re-encrypt job that
                      rewrites them. You can also start it later with{' '}
                      <b>Re-encrypt existing objects</b> on a bucket in Storage → Buckets.</>
                    : <>Re-upload them, or move them to another folder and back.</>}{' '}
                  Reads work transparently for both old and new objects.
                </span>
              }
            />
          )}
          {pending.mode === 'none' && (
            <Alert
              type="warning"
              showIcon
              icon={<WarningOutlined />}
              style={{ fontSize: 12 }}
              title="Disabling encryption"
              description={
                <span>
                  New writes to backend <code>{backendName}</code> will go to disk as plaintext.
                  Historical encrypted objects stay readable as long as a key is configured; if
                  you later remove the key entirely, those reads will fail rather than silently
                  returning ciphertext.
                </span>
              }
            />
          )}

          {pending.mode === 'aes256-gcm-proxy' && pendingKey && (
            <>
              <Alert
                type="error"
                showIcon
                icon={<WarningOutlined />}
                style={{ fontSize: 12, marginBottom: 8 }}
                title="If you lose this key, encrypted objects on this backend are unrecoverable."
                description="Copy the key to a password manager or a secrets vault BEFORE you click Apply. The full backup (the Backup card on the System page) includes this key while it is in the config file, but not a key that an environment variable supplies, and a backup on the same host is lost with the host."
              />
              <Text type="secondary" style={{ fontSize: 12, display: 'block', marginBottom: 8 }}>
                When you apply, the proxy writes this key in plain text into the config file. A new
                config file is readable only by its owner; a rewritten file keeps the owner and group
                permissions of the old one, and nobody else can read it. To keep the key out of the file, set it in the environment
                variable <code>{encryptionKeyEnvVar(backendName)}</code> instead.
              </Text>
              <label htmlFor={`${uid}-key`} style={{ fontSize: 11, color: colors.TEXT_MUTED, fontFamily: 'var(--font-ui)' }}>
                Generated key (64 hex chars, shown ONCE)
              </label>
              <Input.TextArea
                id={`${uid}-key`}
                value={pendingKey}
                readOnly
                // Fixed rows, not autoSize with min = max: autoSize measured
                // the box at 36 or 44 px depending on when it ran.
                rows={2}
                style={{
                  ...inputRadius,
                  marginTop: 4,
                  fontFamily: 'var(--font-mono)',
                  fontSize: 11,
                  letterSpacing: 0.5,
                }}
              />
              <Space style={{ marginTop: 8 }}>
                <Button size="small" onClick={copyKey}>
                  Copy to clipboard
                </Button>
                <Button
                  size="small"
                  icon={<SafetyOutlined />}
                  onClick={() => {
                    const k = generateAesKeyHex();
                    setPendingKey(k);
                    setPending(aesKeyPatch(k, current));
                    setStoredSafelyChecked(false);
                  }}
                >
                  Re-generate
                </Button>
              </Space>
              <div style={{ marginTop: 8 }}>
                <Checkbox
                  data-testid="encryption-key-stored"
                  aria-label="I stored this encryption key safely"
                  checked={storedSafelyChecked}
                  onChange={(e) => setStoredSafelyChecked(e.target.checked)}
                >
                  <Text style={{ fontSize: 12 }}>
                    I stored this key safely. I understand that losing it makes encrypted
                    objects on backend <code>{backendName}</code> unrecoverable.
                  </Text>
                </Checkbox>
              </div>
              {storedSafelyChecked && (
                <Alert
                  type="info"
                  showIcon
                  icon={<CheckCircleOutlined />}
                  style={{ marginTop: 8, fontSize: 12 }}
                  title="Ready to apply."
                />
              )}
            </>
          )}

          {pending.mode === 'sse-kms' && (
            <>
              <label htmlFor={`${uid}-kms`} style={{ fontSize: 11, color: colors.TEXT_MUTED, fontFamily: 'var(--font-ui)' }}>
                KMS key ARN or alias
              </label>
              <Input
                id={`${uid}-kms`}
                value={pending.kms_key_id ?? ''}
                onChange={(e) =>
                  setPending({ ...pending, kms_key_id: e.target.value })
                }
                placeholder="arn:aws:kms:us-east-1:123456789012:key/abcd-efgh"
                style={{
                  ...inputRadius,
                  marginTop: 4,
                  fontFamily: 'var(--font-mono)',
                  fontSize: 12,
                }}
              />
              <div style={{ marginTop: 8 }}>
                <Checkbox
                  checked={pending.bucket_key_enabled ?? true}
                  onChange={(e) =>
                    setPending({ ...pending, bucket_key_enabled: e.target.checked })
                  }
                >
                  <Text style={{ fontSize: 12 }}>
                    Enable S3 bucket keys (reduces KMS cost on bursty traffic)
                  </Text>
                </Checkbox>
              </div>
            </>
          )}

          {pending.mode === 'sse-s3' && (
            <Text style={{ fontSize: 12, color: colors.TEXT_MUTED, fontFamily: 'var(--font-ui)' }}>
              AWS will encrypt objects with its own AES256 keys. No additional configuration.
            </Text>
          )}

          <Space style={{ marginTop: 12 }}>
            <Button size="small" onClick={cancelEdit} disabled={applying}>
              Cancel
            </Button>
            <Button
              data-testid="encryption-apply"
              aria-label="Apply encryption change"
              size="small"
              type="primary"
              loading={applying}
              disabled={!canApply() || applying}
              onClick={doApply}
            >
              Apply
            </Button>
          </Space>
          {applyBlockedReason() && (
            <Text type="secondary" data-testid="encryption-apply-reason" style={{ fontSize: 12, display: 'block', marginTop: 4 }}>
              {applyBlockedReason()}
            </Text>
          )}
        </div>
      )}
    </div>
  );
}
