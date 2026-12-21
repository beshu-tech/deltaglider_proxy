import { Button } from 'antd';
import { InboxOutlined } from '@ant-design/icons';
import TruncatedName from '../components/TruncatedName';
import { useColors } from '../ThemeContext';
import { formatClockShort } from '../dateTime';
import type { BucketAvailability } from '../bucketAvailability';

interface Props {
  /** The bucket of the URL: not in the bucket list, or listed with its backend flagged. */
  bucket: string;
  /** The buckets the user can open instead. */
  buckets: string[];
  onOpenBucket: (bucket: string) => void;
  /** What the server said about the bucket: "unavailable" is a backend that does not answer, not a missing bucket. */
  availability?: BucketAvailability;
  onRetry?: () => void;
  /** A check runs now, and when the last one answered (ms). */
  busy?: boolean;
  checkedAt?: number | null;
}

/**
 * A linked bucket that does not exist, or that the user cannot see. The URL
 * stays as it was linked: the page says so and offers the real buckets,
 * instead of opening another bucket in silence.
 */
export default function MissingBucketScreen({ bucket, buckets, onOpenBucket, availability, onRetry, busy, checkedAt }: Props) {
  const { TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY } = useColors();
  const down = availability === 'unavailable';
  const checking = availability === 'checking';
  return (
    <div
      role="status"
      style={{ display: 'flex', flexDirection: 'column', alignItems: 'center', gap: 12, padding: '64px 16px', textAlign: 'center' }}
    >
      <InboxOutlined aria-hidden="true" style={{ fontSize: 32, color: TEXT_MUTED }} />
      <h2 style={{ margin: 0, fontSize: 20, fontWeight: 600, color: TEXT_PRIMARY, fontFamily: 'var(--font-ui)', overflowWrap: 'anywhere' }}>
        {down ? (
          <>
            Backend of <code>{bucket}</code> does not answer
          </>
        ) : checking ? (
          <>
            Checking <code>{bucket}</code>
          </>
        ) : (
          <>
            No bucket named <code>{bucket}</code>
          </>
        )}
      </h2>
      <p style={{ margin: 0, maxWidth: 520, fontSize: 14, color: TEXT_SECONDARY, fontFamily: 'var(--font-ui)', lineHeight: 1.5 }}>
        {down
          ? `The storage backend of this bucket is not available now. The bucket and its objects are not lost. Try again in a moment.${checkedAt && !busy ? ` Checked at ${formatClockShort(checkedAt)}.` : ''}`
          : checking
            ? 'Asking the server whether the bucket is available.'
            : 'This bucket does not exist, or your account cannot see it. Check the link, or open one of your buckets.'}
      </p>
      {down && onRetry && (
        <Button loading={busy} onClick={onRetry}>
          {busy ? 'Checking…' : 'Try Again'}
        </Button>
      )}
      {buckets.length > 0 && (
        <div style={{ display: 'flex', flexWrap: 'wrap', gap: 8, justifyContent: 'center', maxWidth: 'min(640px, 100%)' }}>
          {buckets.map((b) => (
            // D12: a long bucket name stays inside the screen, cut in the middle.
            <Button
              key={b}
              onClick={() => onOpenBucket(b)}
              style={{ fontFamily: 'var(--font-mono)', maxWidth: '100%', minWidth: 0 }}
            >
              <TruncatedName text={b} />
            </Button>
          ))}
        </div>
      )}
    </div>
  );
}
