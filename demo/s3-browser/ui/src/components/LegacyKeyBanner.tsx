/**
 * LegacyKeyBanner — the decrypt-only legacy key of one encryption site:
 * a backend (Backends page) or one bucket's own block (bucket card, issue
 * #116). "Check usage" runs the server's scan of the objects and delta
 * references that still carry the legacy key id; "Clear legacy key" is
 * enabled only when the scan answers `safe_to_clear`.
 *
 * With `bucket`, the scan asks for that bucket's own legacy key id
 * (`legacy-key-usage?bucket=`); the server still reads every bucket on the
 * backend, because a key id can sit in a neighbour.
 */
import { useState } from 'react';
import { Button, Space } from 'antd';
import { Alert } from './Alert';
import { LEGACY_KEY_SCAN_LIMIT } from '../adminApi';
import { usageSummary } from '../legacyKeyUsage';
import { useLegacyKeyUsage } from '../queries/backends';
import { confirmDialog } from '../confirmDialog';
import { plainError } from '../plainError';

export default function LegacyKeyBanner({
  backendName,
  bucket,
  legacyKeyId,
  readOnly,
  onClearLegacy,
}: {
  backendName: string;
  /** Scope: one bucket's own legacy key. */
  bucket?: string;
  /** The legacy key id the site holds now; a check of another id does not count. */
  legacyKeyId?: string;
  readOnly?: boolean;
  onClearLegacy?: (legacyKeyId: string) => Promise<void>;
}) {
  // The check HEADs every object of the backend: it runs only on a click.
  const usage = useLegacyKeyUsage(backendName, bucket);
  const owner = bucket ? <>bucket <code>{bucket}</code></> : <>backend <code>{backendName}</code></>;
  const [clearing, setClearing] = useState(false);
  // A cached check of an older key id says nothing about the key held now.
  const u = legacyKeyId !== undefined && usage.data?.legacy_key_id === legacyKeyId ? usage.data : undefined;

  const clear = async () => {
    if (!onClearLegacy || !u || !legacyKeyId) return;
    const ok = await confirmDialog({
      title: 'Clear the legacy key?',
      content: (
        <span>
          The proxy removes <code>legacy_key</code> and <code>legacy_key_id</code> from {owner}. An object encrypted under the legacy key id{' '}
          <code>{u.legacy_key_id}</code> cannot be read any more after this. The check found no such
          object, but keep a copy of the old key until you are sure, for example until the backups made
          before the rotation expire.
        </span>
      ),
      okText: 'Clear',
      danger: true,
    });
    if (!ok) return;
    setClearing(true);
    try {
      await onClearLegacy(legacyKeyId);
    } finally {
      setClearing(false);
    }
  };

  return (
    <Alert
      type="info"
      showIcon
      style={{ marginTop: 8, fontSize: 12 }}
      title="Decrypt-only shim active"
      description={
        <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
          <span>
            A legacy key is configured on {bucket ? 'this bucket' : 'this backend'}. Objects written
            under that key still decrypt; new writes use the current mode. Clear the legacy key once
            no object uses it.
          </span>
          {!u && !usage.isFetching && !usage.error && (
            <span>
              Check usage reads the metadata of up to{' '}
              {LEGACY_KEY_SCAN_LIMIT.toLocaleString('en-US')} objects on this backend. On a local
              backend, 20,000 objects take about a second; a remote backend takes longer.
            </span>
          )}
          {usage.isFetching && <span>Checking which objects still use the legacy key…</span>}
          {usage.error && <span>{plainError(usage.error, 'Could not check for objects under the old key').text}</span>}
          {u && <span>{usageSummary(u)}</span>}
          {u && u.examples.length > 0 && (
            <span style={{ fontFamily: 'var(--font-mono)', fontSize: 11, overflowWrap: 'anywhere' }}>
              For example: {u.examples.join(', ')}
            </span>
          )}
          {u && u.errors.length > 0 && (
            <span style={{ fontFamily: 'var(--font-mono)', fontSize: 11, overflowWrap: 'anywhere' }}>
              Not readable: {u.errors.join('; ')}
            </span>
          )}
          <Space wrap>
            <Button size="small" onClick={() => void usage.refetch()} loading={usage.isFetching}>
              {u || usage.error || usage.data ? 'Check again' : 'Check usage'}
            </Button>
            {onClearLegacy && !readOnly && (
              <Button
                size="small"
                danger
                disabled={!u?.safe_to_clear || usage.isFetching}
                loading={clearing}
                onClick={() => void clear()}
              >
                Clear legacy key
              </Button>
            )}
          </Space>
        </div>
      }
    />
  );
}
