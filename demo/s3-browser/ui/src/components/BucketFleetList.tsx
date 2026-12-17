/**
 * BucketFleetList v2 — THE bucket list. Merges the old fleet view and
 * the Top-buckets table (which showed the same rows twice, side by
 * side, with different decorations) into one full-width list.
 *
 * Each row, on a shared column grid so numerals align down the page:
 *   rank · name + backend chip + status · ratio bar (kept|saved, new
 *   palette) over a footprint under-bar · bytes before→after · saved %
 *   (tier-colored) · age · per-row scan/stop action.
 *
 * Palette story matches the hero: dense teal = kept, luminous green =
 * saved. Rows answer hover with a surface tint and a glow on the
 * saved field.
 */
import { Button } from 'antd';
import { useState } from 'react';
import { PlayCircleOutlined, StopOutlined, ReloadOutlined } from '@ant-design/icons';
import { useColors } from '../ThemeContext';
import type { AdminConfig } from '../adminApi';
import { formatBytes, relativeTime, noun } from '../utils';
import { fmtNum } from './dashboard/chartDefaults';
import type { BucketRow } from './AnalyticsSection';
import { useIsNarrow } from '../useIsNarrow';
import { BREAKPOINT } from './shared-styles';
import TruncatedName from './TruncatedName';
import { savingsColors } from '../savings';
import { tint } from '../themeVars';
import { formatDateTime } from '../dateTime';

interface Props {
  bucketRows: BucketRow[];
  colors: ReturnType<typeof useColors>;
  config: AdminConfig | null;
  queue: string[];
  scansLoaded: boolean;
  backendOf: (bucket: string) => string | null;
  onStopOne: (bucket: string) => void;
  onScanOne: (bucket: string) => void;
}

/** Tier color for a savings percentage. */
function tierColor(colors: ReturnType<typeof useColors>, pct: number, hasData: boolean): string {
  if (!hasData) return colors.TEXT_FAINT;
  if (pct >= 50) return savingsColors(colors).text;
  if (pct >= 20) return colors.KEPT_TEXT;
  if (pct > 0) return colors.TEXT_SECONDARY;
  return colors.ACCENT_AMBER;
}

export default function BucketFleetList({
  bucketRows,
  colors,
  config,
  queue,
  scansLoaded,
  backendOf,
  onStopOne,
  onScanOne,
}: Props) {
  // Phone: the six-column row is wider than the screen and the numbers were
  // cut off at the right; a two-line row keeps them visible.
  const narrow = useIsNarrow(BREAKPOINT.phone);
  const maxOriginal = Math.max(1, ...bucketRows.map(r => r.totalOriginal));
  return (
    <div
      style={{
        flex: 1,
        minHeight: 0,
        overflow: 'auto',
        display: 'flex',
        flexDirection: 'column',
        justifyContent: bucketRows.length <= 4 ? 'space-evenly' : 'flex-start',
        gap: 4,
      }}
    >
      {bucketRows.map((b, i) => (
        <FleetRow
          key={b.bucket}
          b={b}
          rank={i + 1}
          maxOriginal={maxOriginal}
          colors={colors}
          config={config}
          queue={queue}
          scansLoaded={scansLoaded}
          backendOf={backendOf}
          onStopOne={onStopOne}
          onScanOne={onScanOne}
          narrow={narrow}
        />
      ))}
    </div>
  );
}

function FleetRow({
  b,
  rank,
  maxOriginal,
  colors,
  config,
  queue,
  scansLoaded,
  backendOf,
  onStopOne,
  onScanOne,
  narrow,
}: {
  b: BucketRow;
  rank: number;
  maxOriginal: number;
  colors: ReturnType<typeof useColors>;
  config: AdminConfig | null;
  queue: string[];
  scansLoaded: boolean;
  backendOf: (bucket: string) => string | null;
  onStopOne: (bucket: string) => void;
  onScanOne: (bucket: string) => void;
  /** Under 600px: name, saved % and action on line 1; bar and bytes on line 2. */
  narrow: boolean;
}) {
  const [hover, setHover] = useState(false);
  const hasData = b.totalOriginal > 0;
  const keptPct = hasData ? 100 - b.savingsPercent : 0;
  const footprintPct = (b.totalOriginal / maxOriginal) * 100;
  const pctColor = tierColor(colors, b.savingsPercent, hasData);

  const backendName = backendOf(b.bucket);
  const backendMeta = config?.backends?.find(x => x.name === backendName);
  const backendTip = backendMeta
    ? `${backendMeta.backend_type}${backendMeta.endpoint ? ` · ${backendMeta.endpoint}` : ''}`
    : backendName ?? '';

  // Per-row scan action: stop (live) / dequeue (queued) / scan.
  const isQueuedNonHead = !b.scanning && queue.includes(b.bucket);

  return (
    <div
      onMouseEnter={() => setHover(true)}
      onMouseLeave={() => setHover(false)}
      style={{
        display: 'grid',
        ...(narrow
          ? {
              gridTemplateColumns: 'minmax(0, 1fr) auto 30px',
              gridTemplateAreas: '"name pct action" "bar bytes bytes"',
              columnGap: 12,
              rowGap: 8,
            }
          : {
              gridTemplateColumns:
                '20px minmax(130px, 0.9fr) minmax(180px, 1.6fr) minmax(150px, auto) 58px 30px',
              gridTemplateAreas: '"rank name bar bytes pct action"',
              gap: 16,
            }),
        alignItems: 'center',
        padding: '8px 12px',
        margin: '0 -12px',
        borderRadius: 8,
        background: hover ? tint(colors.TEXT_FAINT, 8) : 'transparent',
        transition: 'background 120ms ease',
        position: 'relative',
      }}
    >
      {/* rank */}
      <span
        style={{
          gridArea: 'rank',
          display: narrow ? 'none' : undefined,
          fontFamily: 'var(--font-mono)',
          fontSize: 11,
          color: colors.TEXT_FAINT,
          textAlign: 'right',
        }}
      >
        {rank}
      </span>

      {/* name + chips */}
      <div style={{ gridArea: 'name', minWidth: 0 }}>
        <div
          style={{
            display: 'flex',
            alignItems: 'center',
            gap: 8,
            fontFamily: 'var(--font-mono)',
            fontSize: 13,
            fontWeight: 600,
            color: colors.TEXT_PRIMARY,
            overflow: 'hidden',
            whiteSpace: 'nowrap',
          }}
        >
          <TruncatedName text={b.bucket} />
          {b.scanning && (
            <span
              title="Live scan in progress"
              style={{
                width: 6,
                height: 6,
                borderRadius: 6,
                flexShrink: 0,
                background: colors.ACCENT_BLUE,
                animation: 'dgScanPulse 1.2s ease-in-out infinite',
              }}
            />
          )}
          {backendName && (
            <span
              title={backendTip}
              style={{
                fontSize: 11,
                fontWeight: 700,
                color: colors.TEXT_MUTED,
                border: `1px solid ${colors.BORDER}`,
                borderRadius: 4,
                padding: '1px 4px',
                fontFamily: 'var(--font-ui)',
                letterSpacing: '0.04em',
                textTransform: 'lowercase',
                cursor: 'help',
                flexShrink: 0,
              }}
            >
              {backendName}
            </span>
          )}
        </div>
        <div style={{ fontSize: 12, color: colors.TEXT_MUTED, marginTop: 2, fontFamily: 'var(--font-ui)' }}>
          {b.scanning && b.objectCount === 0 ? (
            <span style={{ color: colors.ACCENT_BLUE }}>Scanning…</span>
          ) : !b.completedAt && !b.scanning ? (
            <span style={{ color: colors.ACCENT_AMBER }}>not scanned</span>
          ) : (
            <>
              {fmtNum(b.objectCount)} {noun(b.objectCount, 'object')}
              {b.completedAt && (
                <>
                  {' '}·{' '}
                  <span title={formatDateTime(b.completedAt)}>
                    scanned {relativeTime(b.completedAt)}
                  </span>
                </>
              )}
            </>
          )}
        </div>
      </div>

      {/* ratio bar + footprint under-bar */}
      <div style={{ gridArea: 'bar', display: 'flex', flexDirection: 'column', gap: 4, minWidth: 0 }}>
        <div
          role="img"
          aria-label={
            hasData ? `${b.bucket}: ${b.savingsPercent.toFixed(1)}% saved` : `${b.bucket}: no data`
          }
          style={{
            width: '100%',
            height: 18,
            background: colors.BAR_TRACK,
            border: `1px solid ${colors.BORDER}`,
            borderRadius: 5,
            overflow: 'hidden',
            display: 'flex',
            position: 'relative',
            boxShadow: colors.INSET_SHADOW,
          }}
        >
          {hasData && (
            <>
              <div
                style={{
                  width: `max(${keptPct}%, 2px)`,
                  background: colors.BAR_KEPT,
                  transition: 'width 0.4s cubic-bezier(0.16,1,0.3,1)',
                  flexShrink: 0,
                }}
                title={`Kept: ${formatBytes(b.totalStored)}`}
              />
              <div
                style={{
                  width: `${b.savingsPercent}%`,
                  background: `repeating-linear-gradient(45deg, rgba(255,255,255,0.10) 0 1px, transparent 1px 7px), ${colors.BAR_SAVED}`,
                  boxShadow: hover ? `0 0 14px ${colors.GLOW_GREEN}` : 'none',
                  transition: 'width 0.4s cubic-bezier(0.16,1,0.3,1), box-shadow 0.15s',
                }}
                title={`Saved: ${formatBytes(b.savings)}`}
              />
              {b.savingsPercent > 0 && b.savingsPercent < 100 && (
                <div
                  aria-hidden
                  style={{
                    position: 'absolute',
                    top: 0,
                    bottom: 0,
                    width: 1.5,
                    left: `calc(${keptPct}% - 0.75px)`,
                    background: 'rgba(255,255,255,0.6)',
                    opacity: 0.6,
                  }}
                />
              )}
            </>
          )}
        </div>
        <div
          style={{
            width: '100%',
            height: 4,
            background: colors.BAR_TRACK,
            borderRadius: 2,
            overflow: 'hidden',
            position: 'relative',
          }}
          title={`${formatBytes(b.totalOriginal)} (${footprintPct.toFixed(1)}% of largest)`}
        >
          <div
            style={{
              width: `${Math.max(1, footprintPct)}%`,
              height: '100%',
              background: `linear-gradient(90deg, ${colors.TEXT_FAINT}, ${colors.TEXT_MUTED})`,
              opacity: 0.55,
              borderRadius: 2,
              transition: 'width 0.4s cubic-bezier(0.16,1,0.3,1)',
            }}
          />
        </div>
      </div>

      {/* bytes before → after */}
      <span
        style={{
          gridArea: 'bytes',
          fontFamily: 'var(--font-mono)',
          fontSize: 11,
          fontWeight: 500,
          color: colors.TEXT_MUTED,
          fontVariantNumeric: 'tabular-nums',
          textAlign: 'right',
          whiteSpace: 'nowrap',
        }}
      >
        {hasData ? (
          <>
            {formatBytes(b.totalOriginal)}
            <span style={{ opacity: 0.5 }}> → </span>
            <span style={{ color: colors.KEPT_TEXT, fontWeight: 600 }}>
              {formatBytes(b.totalStored)}
            </span>
          </>
        ) : (
          '—'
        )}
      </span>

      {/* saved % */}
      <span
        style={{
          gridArea: 'pct',
          fontFamily: 'var(--font-mono)',
          fontSize: 13,
          fontWeight: 700,
          color: pctColor,
          fontVariantNumeric: 'tabular-nums',
          textAlign: 'right',
        }}
      >
        {hasData ? `${b.savingsPercent.toFixed(1)}%` : '—'}
      </span>

      {/* action */}
      {b.scanning ? (
        <Button
          size="small"
          danger
          icon={<StopOutlined />}
          onClick={() => onStopOne(b.bucket)}
          style={{ gridArea: 'action' }}
          title={`Stop scanning ${b.bucket}`}
        />
      ) : isQueuedNonHead ? (
        <Button
          size="small"
          type="default"
          icon={<StopOutlined />}
          onClick={() => onStopOne(b.bucket)}
          style={{ gridArea: 'action' }}
          title={`Remove ${b.bucket} from scan queue`}
        />
      ) : (
        <Button
          size="small"
          type="text"
          icon={b.completedAt ? <ReloadOutlined /> : <PlayCircleOutlined />}
          onClick={() => onScanOne(b.bucket)}
          style={{ gridArea: 'action' }}
          title={
            b.completedAt
              ? `Rescan ${b.bucket} (scanned ${relativeTime(b.completedAt)})`
              : `Scan ${b.bucket}`
          }
          aria-label={b.completedAt ? `Rescan ${b.bucket}` : `Scan ${b.bucket}`}
          disabled={!scansLoaded}
        />
      )}
    </div>
  );
}
