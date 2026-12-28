/**
 * Encryption witness — the System page card for several instances that
 * share a `config_sync_bucket` (issue #116 P3).
 *
 * Each instance compares the encryption of its new writes with the setting
 * that the cluster published. Where the two differ, THIS instance refuses
 * writes to that storage. The card shows the verdict (agree / mismatch /
 * unknown / unavailable), each mismatch (this instance's form against the
 * published form and the instance that published it), and a publish action
 * per mismatch and for all of them. A publish of a plaintext form is a
 * downgrade: it asks for a confirmation and sends it in the
 * `X-DGP-Confirm-Encryption-Downgrade` header.
 *
 * A single instance has no witness (the server answers `null`): the card
 * renders nothing.
 */
import { useEffect, useRef, useState } from 'react';
import { Button, Tag, Typography } from 'antd';
import { Alert } from './Alert';
import { message } from '../toast';
import { SafetyCertificateOutlined } from '@ant-design/icons';
import { useEncryptionWitness, usePublishEncryptionWitness } from '../queries/encryptionWitness';
import { useAdminConfig } from '../queries/config';
import {
  describeIntent,
  mismatchReason,
  reasonText,
  isPlaintext,
  publishPlan,
  storageLabel,
  WITNESS_TEXT,
  type WitnessConfig,
  type WitnessMismatch,
  type WitnessState,
} from '../encryptionWitness';
import { confirmDialog } from '../confirmDialog';
import { plainError, type PlainError } from '../plainError';
import PlainErrorAlert from './PlainErrorAlert';
import { ErrorState } from './StatePlaceholders';
import { useColors } from '../ThemeContext';
import { useCardStyles } from './shared-styles';
import SectionHeader from './SectionHeader';
import { tint } from '../themeVars';
import CodeChip from './CodeChip';

const { Text } = Typography;

/** The id of the card: the bucket card's warning links here. */
export const WITNESS_CARD_ID = 'encryption-witness';

const STATE_TONE: Record<WitnessState, 'success' | 'warning' | 'error' | 'default'> = {
  agree: 'success',
  mismatch: 'warning',
  unknown: 'warning',
  unavailable: 'error',
};

export default function EncryptionWitnessCard() {
  const { cardStyle } = useCardStyles();
  const colors = useColors();
  const witness = useEncryptionWitness();
  const { data: cfg } = useAdminConfig();
  const publish = usePublishEncryptionWitness();
  const [publishError, setPublishError] = useState<PlainError | null>(null);
  const ref = useRef<HTMLDivElement>(null);

  const shown = witness.data != null;
  // The bucket card's warning links here with ?focus=encryption-witness.
  useEffect(() => {
    if (!shown) return;
    if (new URLSearchParams(window.location.search).get('focus') !== WITNESS_CARD_ID) return;
    ref.current?.scrollIntoView({ behavior: 'smooth', block: 'start' });
  }, [shown]);

  // A single instance: no witness, no card. While the first answer loads,
  // nothing either (a single instance would see a card flash).
  if (witness.data === null) return null;
  if (witness.data === undefined && !witness.error) return null;

  const run = async (mismatches: WitnessMismatch[], config: WitnessConfig) => {
    const plan = publishPlan(mismatches, config);
    if (plan.downgrades.length > 0) {
      const ok = await confirmDialog({
        title: 'Publish plaintext for the cluster?',
        content: (
          <>
            <p>
              This instance stores {plan.downgrades.map((s) => <CodeChip key={s}>{s}</CodeChip>)} in plaintext. If you
              publish that, the other instances must also write in plaintext: an instance that still encrypts
              refuses writes there until its setting agrees.
            </p>
            <p>New writes are then not encrypted. Objects that are already stored keep their encryption.</p>
          </>
        ),
        okText: 'Publish plaintext',
        danger: true,
      });
      if (!ok) return;
    }
    setPublishError(null);
    try {
      const res = await publish.mutateAsync(plan);
      message.success(`Published this instance's setting. The witness now reports: ${res.status}.`);
    } catch (e) {
      setPublishError(plainError(e, 'The proxy could not publish the setting. Try again.'));
    }
  };

  const status = witness.data;
  const text = status ? { ...WITNESS_TEXT[status.status], tone: STATE_TONE[status.status] } : null;
  const mismatches = status?.mismatches ?? [];

  return (
    <div ref={ref} id={WITNESS_CARD_ID}>
      <div style={{ ...cardStyle, marginBottom: 0 }}>
        <div style={{ display: 'flex', alignItems: 'flex-start', justifyContent: 'space-between', gap: 16 }}>
          <SectionHeader
            icon={<SafetyCertificateOutlined />}
            title="Encryption witness"
            description="For running more than one proxy instance. Each instance compares how it encrypts new writes with the setting that the cluster published in the sync bucket."
          />
          {text && (
            <Tag color={text.tone} data-testid="witness-status">
              {text.tag}
            </Tag>
          )}
        </div>
        {witness.error && !status && (
          <ErrorState compact error={witness.error} what="the witness status" onRetry={() => void witness.refetch()} />
        )}
        {text && <Text type="secondary" style={{ display: 'block', marginBottom: 12 }}>{text.body}</Text>}
        {(status?.previous_key_entries ?? 0) > 0 && (
          <Alert
            type="info"
            showIcon
            data-testid="witness-previous-key"
            title="DGP_CONFIG_DB_KEY_PREVIOUS is still needed"
            description={`${status?.previous_key_entries} shared entries verify only with the previous key. Keep it until this number is 0 on every instance.`}
            style={{ marginBottom: 12 }}
          />
        )}
        {status?.state_error && (
          <Alert
            type="warning"
            showIcon
            data-testid="witness-state-error"
            title="This instance cannot save its witness state"
            description={`${status.state_error}. A restart forgets what this instance saw. It tries again at every check.`}
            style={{ marginBottom: 12 }}
          />
        )}
        {status?.error && (
          <Alert type="warning" showIcon title="Last sync error" description={status.error} style={{ marginBottom: 12 }} />
        )}
        {mismatches.length > 0 && (
          <div role="list" aria-label="Encryption mismatches" style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
            {mismatches.map((m) => (
              <div
                role="listitem"
                key={`${m.backend}/${m.bucket}`}
                style={{
                  border: `1px solid ${tint(colors.ACCENT_AMBER, 33)}`,
                  borderRadius: 8,
                  padding: '8px 12px',
                  display: 'flex',
                  flexWrap: 'wrap',
                  alignItems: 'center',
                  gap: 12,
                }}
              >
                <div style={{ flex: '1 1 320px', minWidth: 0, fontSize: 13, lineHeight: 1.6 }}>
                  <div>
                    <Text strong>{storageLabel(m)}</Text>
                    <Text type="secondary"> on backend </Text>
                    <CodeChip>{m.backend}</CodeChip>
                  </div>
                  <div>
                    <Text type="secondary">This instance: </Text>
                    <Text>{describeIntent(m.local)}</Text>
                  </div>
                  {mismatchReason(m) === 'differs' && m.published ? (
                    <div>
                      <Text type="secondary">Published: </Text>
                      <Text>{describeIntent(m.published)}</Text>
                      {m.set_by && <Text type="secondary"> (set by {m.set_by})</Text>}
                    </div>
                  ) : (
                    <div data-testid="witness-reason">
                      <Text type="secondary">{reasonText(mismatchReason(m))}</Text>
                    </div>
                  )}
                </div>
                <Button
                  size="small"
                  danger={isPlaintext(m.local)}
                  disabled={!cfg || publish.isPending}
                  onClick={() => cfg && void run([m], cfg)}
                  aria-label={`Publish this instance's setting for ${storageLabel(m)} on ${m.backend}`}
                  title="Make this instance's setting the one that the cluster uses. The other instances refuse writes to this storage until their setting agrees."
                >
                  Publish this instance&apos;s setting
                </Button>
              </div>
            ))}
            {mismatches.length > 1 && (
              <div>
                <Button
                  disabled={!cfg || publish.isPending}
                  onClick={() => cfg && void run(mismatches, cfg)}
                  title="Publish this instance's setting for every storage in the list."
                >
                  Publish all
                </Button>
              </div>
            )}
          </div>
        )}
        {publishError && (
          <PlainErrorAlert error={publishError} style={{ marginTop: 12 }} />
        )}
      </div>
    </div>
  );
}
