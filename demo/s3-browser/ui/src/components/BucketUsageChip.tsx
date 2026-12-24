import { healthCauseSentence } from '../plainError';
import { useQuery, useMutation, useQueryClient } from '@tanstack/react-query';
import { ReloadOutlined } from '@ant-design/icons';
import { getUsage, startBucketScan } from '../adminApi';
import { useBucketOrigins } from '../queries/backends';
import { invalidateBucketTotals } from '../queries/bucketScans';
import { qk } from '../queries/keys';
import { useColors } from '../ThemeContext';
import { about, counterOf, NOT_SCANNED } from '../usageCounter';
import { formatBytes, noun } from '../utils';
import { useAdminConfig } from '../queries/config';
import { bucketPolicyFor } from '../bucketPolicyLookup';
import { agoWithDate } from '../dateTime';
import { SPACE } from './shared-styles';
import { tint } from '../themeVars';

/**
 * Bucket-size text in the TopBar: the census counter (`<size> · <N> objects`),
 * kept on every write. ⟳ starts a scan job of the bucket, which reconciles
 * the counter when no write overlaps it. Hidden without an admin session.
 */
export default function BucketUsageChip({
  bucket,
  canAdmin,
  inFolder = false,
}: {
  bucket: string;
  canAdmin: boolean;
  /** True when the breadcrumb shows a folder: the pill sits right after it
   *  but counts the WHOLE bucket, so it says so instead of reading as the
   *  folder's own size. */
  inFolder?: boolean;
}) {
  const c = useColors();
  const qc = useQueryClient();

  const { data } = useQuery({
    queryKey: qk.bucketUsage(bucket),
    queryFn: () => getUsage(bucket),
    enabled: canAdmin && !!bucket,
    staleTime: 15_000,
    // A scan of the bucket runs: read it once a second until it ends.
    refetchInterval: (q) => (q.state.data?.running ? 1000 : false),
  });

  const rescan = useMutation({
    mutationFn: () => startBucketScan(bucket),
    onSettled: () => invalidateBucketTotals(qc, bucket),
  });
  const scanning = rescan.isPending || Boolean(data?.running);

  // When the bucket's backend is unreachable, the running counter is
  // UNVERIFIABLE — showing the stale number as fact misled the beshu-b2
  // incident (21,317 objects displayed for a bucket the proxy couldn't even
  // reach). Render a warning chip instead. Shares the cached origins query.
  const origins = useBucketOrigins({ enabled: canAdmin && !!bucket });
  const unavailable = origins.data?.buckets.find((b) => b.name === bucket)?.unavailable;
  // The quota, when the bucket has one: the server's gate compares it with
  // the STORED bytes, so the chip shows those against it.
  const { data: config } = useAdminConfig({ enabled: canAdmin && !!bucket });
  const quota = bucketPolicyFor(config, bucket)?.quota_bytes ?? null;

  // No session, no data, or no census (no jobs database) → render nothing.
  if (!canAdmin || !data || data.object_count == null || data.logical_bytes == null || data.stored_bytes == null) {
    return null;
  }

  if (unavailable) {
    return (
      <span
        title={`Backend unreachable. The stored size and count cannot be verified. ${healthCauseSentence(unavailable)}`}
        style={{
          display: 'inline-flex',
          alignItems: 'center',
          gap: SPACE.xxs,
          padding: `2px ${SPACE.xs}px`,
          borderRadius: 6,
          border: `1px solid ${tint(c.ACCENT_AMBER, 40)}`,
          background: c.BG_ELEVATED,
          fontSize: 12,
          lineHeight: '18px',
          color: c.ACCENT_AMBER,
          whiteSpace: 'nowrap',
          cursor: 'default',
        }}
      >
        <span style={{ width: 7, height: 7, borderRadius: '50%', background: c.ACCENT_AMBER }} />
        Backend unreachable
      </span>
    );
  }

  // The last scan could not read the size of some objects: the counter kept
  // its value, and the scan's own numbers are an estimate.
  const estimate = data.scan?.estimated ? data.scan : undefined;
  const scope = `Whole bucket "${bucket}" (all folders). `;
  const scannedTitle =
    scope +
    (data.last_scan_at != null
      ? `Last full scan ${agoWithDate(data.last_scan_at * 1000)}`
      : 'Not reconciled: the running total of writes and deletes can be wrong (the bucket was never scanned, the last scan ran while writes changed the bucket, or a write could not read the object it replaced). Use ⟳ to reconcile when no writes are running') +
    (estimate
      ? '. The last scan could not read the size of some objects, so it kept the running total' +
        `; the scan estimated about ${formatBytes(estimate.logical_bytes)} in ${estimate.object_count.toLocaleString()} ${noun(estimate.object_count, 'object')}`
      : '');

  // No counter figures (never scanned, reads zero): say so, never "0 B".
  const counter = counterOf({ object_count: data.object_count, logical_bytes: data.logical_bytes, stored_bytes: data.stored_bytes, never_scanned: data.never_scanned ?? true, scan: data.scan });

  // Quota: share of it used, amber from 90 %. A quota of 0 freezes the bucket.
  const quotaShare = counter && quota != null && quota > 0 ? data.stored_bytes / quota : null;
  const quotaTone = quota === 0 || (quotaShare != null && quotaShare >= 0.9) ? c.ACCENT_AMBER : c.TEXT_MUTED;
  const quotaTitle = quota == null
    ? ''
    : quota === 0
      ? ' Quota 0: the bucket takes no new writes.'
      : ` Quota: ${formatBytes(data.stored_bytes)} stored of ${formatBytes(quota)} (writes that pass the quota are refused).`;

  // Plain text after the breadcrumb, not a box: a framed pill the height of
  // the header read as a second breadcrumb tab. The Header's 52px line
  // height is reset so the row stays one line of text.
  // The tooltip is the name of the button, and says what it does now.
  const scanLabel = scanning ? `Scanning bucket ${bucket}` : `${counter ? 'Rescan' : 'Scan'} bucket ${bucket} (full scan)`;
  return (
    <span
      title={scannedTitle + quotaTitle}
      style={{
        display: 'inline-flex',
        alignItems: 'center',
        gap: SPACE.xxs,
        fontSize: 12,
        lineHeight: '18px',
        color: c.TEXT_SECONDARY,
        whiteSpace: 'nowrap',
        cursor: 'default',
        fontFamily: 'var(--font-ui)',
      }}
    >
      {inFolder && <span style={{ color: c.TEXT_MUTED }}>Bucket total</span>}
      {counter ? (
        <>
          {(estimate || counter.approximate) && (
            <span style={{ color: c.ACCENT_AMBER }} aria-label="estimated">
              ≈
            </span>
          )}
          <strong style={{ color: c.TEXT_PRIMARY, fontVariantNumeric: 'tabular-nums' }}>
            {formatBytes(counter.logical_bytes)}
          </strong>
          <span style={{ color: c.TEXT_MUTED }}>·</span>
          <span style={{ fontVariantNumeric: 'tabular-nums' }}>
            {counter.object_count.toLocaleString()} {noun(counter.object_count, 'object')}
          </span>
        </>
      ) : (
        <strong style={{ color: c.ACCENT_AMBER }}>{NOT_SCANNED}</strong>
      )}
      {counter && quota != null && (
        <>
          <span style={{ color: c.TEXT_MUTED }}>·</span>
          <span data-testid="bucket-quota" style={{ color: quotaTone, fontVariantNumeric: 'tabular-nums' }}>
            {quota === 0
              ? 'Frozen (quota 0)'
              : `${about(counter)}${Math.min(999, Math.round((quotaShare ?? 0) * 100))}% of ${formatBytes(quota)} quota`}
          </span>
        </>
      )}
      <button
        type="button"
        onClick={() => !scanning && rescan.mutate()}
        disabled={scanning}
        title={scanLabel}
        aria-label={scanLabel}
        style={{
          display: 'inline-flex', padding: 0, border: 'none', background: 'none',
          cursor: scanning ? 'default' : 'pointer',
          color: c.ACCENT_BLUE,
          fontSize: 11,
        }}
      >
        <ReloadOutlined spin={scanning} aria-hidden="true" />
      </button>
    </span>
  );
}
