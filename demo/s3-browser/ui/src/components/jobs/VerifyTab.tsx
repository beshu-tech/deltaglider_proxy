/**
 * Verify tab — on-demand source-vs-dest parity audit for a replication rule.
 *
 * State machine: idle → loading → result (in-sync verdict | difference report)
 * → error. The GREEN "Verified in sync" verdict is the deliverable: a bespoke
 * framed panel (NOT a generic AntD success Alert) — a soft green halo around a
 * large ✓, the matched count as the visual anchor, an honest provenance footnote.
 *
 * Server-side state: `useParityStatus` gives the cached verdict on mount and
 * polls while a scan runs; `useStartVerify` kicks one off. No auto-run on
 * mount, and it does NOT touch the editable Definition form.
 */
import { useEffect, useRef, useState } from 'react';
import { Alert, Button, Tag, Typography } from 'antd';
import RecordList from './RecordList';
import {
  CaretRightOutlined,
  CheckOutlined,
  InfoCircleOutlined,
  ReloadOutlined,
  SafetyCertificateOutlined,
  WarningOutlined,
} from '@ant-design/icons';
import type { ParityFinding, ParityOutcome, ParityPhase, UnresolvedKey, Verifier } from '../../adminApi';
import type { PendingReverify } from '../../jobsView';
import {
  computeRate,
  conflictPolicyLabel,
  fixActionMeta,
  isActiveJobStatus,
  parityKindMeta,
  rerunVerdictMeta,
  stepPendingReverify,
} from '../../jobsView';
import {
  auditBlockedReason,
  displayRate,
  distinctErrors,
  headlineFor,
  unreadCause,
  verifyPhaseLabel,
  verifyProgress,
} from './verifyView';
import {
  useCancelVerify,
  useJobs,
  useParityStatus,
  useRunReplicationNow,
  useStartVerify,
} from '../../queries/jobs';
import { useColors } from '../../ThemeContext';
import { useTweenedCount } from '../../hooks/useTweenedCount';
import { relativeTime, noun } from '../../utils';
import PlainErrorAlert from '../PlainErrorAlert';
import { plainError } from '../../plainError';
import { EmptyState } from '../StatePlaceholders';
import { tint } from '../../themeVars';

const { Text } = Typography;

interface Props {
  ruleName: string;
}

/** Human label for the metadata source that produced a finding. */
function verifierLabel(v: Verifier | undefined): string | null {
  switch (v) {
    case 'sha256':
      return 'sha-256';
    case 'etag_size':
      return 'etag + size';
    case 'size_only':
      return 'size only';
    default:
      return null;
  }
}

/**
 * Smoothed objects/sec from the live `scanned` count. Resets when the scan
 * stops, restarts or enters a new phase (scanned drops or goes undefined).
 * A one-second clock lets the shown rate decay while the count stands still
 * (`displayRate`), so a stalled audit does not show its old speed.
 */
function useObjRate(scanned: number | undefined): string {
  const prev = useRef<{ scanned: number; ts: number; rate: number | null }>({
    scanned: 0,
    ts: 0,
    rate: null,
  });
  const [sample, setSample] = useState<{ rate: number | null; lastForward: number | null }>({
    rate: null,
    lastForward: null,
  });
  const [now, setNow] = useState(() => Date.now());

  useEffect(() => {
    const id = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(id);
  }, []);

  useEffect(() => {
    if (scanned == null) {
      prev.current = { scanned: 0, ts: 0, rate: null };
      setSample({ rate: null, lastForward: null });
      return;
    }
    const t = Date.now();
    const p = prev.current;
    if (scanned < p.scanned || p.ts === 0) {
      // fresh scan, new phase, or first sample — seed, no rate yet
      prev.current = { scanned, ts: t, rate: null };
      setSample({ rate: null, lastForward: t });
      return;
    }
    if (scanned === p.scanned) return;
    const next = computeRate(p.rate, p.scanned, p.ts, scanned, t);
    prev.current = { scanned, ts: t, rate: next };
    setSample({ rate: next, lastForward: t });
  }, [scanned]);

  return displayRate(sample.rate, sample.lastForward, now);
}

/** Severity drives the halo + headline color. Driven by the server's
 *  authoritative `verdict` when present (safe→green, incomplete→blue,
 *  at_risk→red if any byte-mismatch else amber); falls back to the old
 *  count-arithmetic for pre-field outcomes so a stale row still renders. */
type Tone = 'green' | 'amber' | 'red' | 'blue';

function toneFor(o: ParityOutcome): Tone {
  if (o.verdict) {
    switch (o.verdict) {
      case 'safe':
        return 'green';
      case 'incomplete':
        return 'blue';
      case 'at_risk':
        return o.checksum_mismatch > 0 ? 'red' : 'amber';
    }
  }
  // Legacy fallback (outcome serialized before `verdict` existed).
  if (o.in_sync) return 'green';
  if (o.checksum_mismatch > 0) return 'red';
  if (o.missing_on_dest === 0 && o.orphan_on_dest === 0 && o.unverifiable > 0) return 'blue';
  return 'amber';
}

/** Derived body sentence for pre-field (legacy) outcomes with no summary. */
function legacyBody(o: ParityOutcome): string {
  if (o.in_sync) return `All ${o.matched.toLocaleString()} ${noun(o.matched, 'object')} match. No missing files, no extras.`;
  const realDiffs = o.missing_on_dest + o.orphan_on_dest + o.checksum_mismatch;
  if (realDiffs === 0)
    return `Nothing is missing or different, but some objects couldn't be fully verified.`;
  return `${o.matched.toLocaleString()} of ${o.source_objects.toLocaleString()} source objects match. Some are missing or different on the destination.`;
}

export default function VerifyTab({ ruleName }: Props) {
  const c = useColors();
  // Server-side status: instant cached verdict on mount (survives navigation +
  // restart), polls while a scan runs. `start` POSTs to kick one off.
  const status = useParityStatus(ruleName);
  const start = useStartVerify(ruleName);
  const cancel = useCancelVerify(ruleName);
  const runNow = useRunReplicationNow();
  // The rule's jobs-list row (shared, already-polled query) tells when the
  // run started by "Run now" settles.
  const jobs = useJobs();
  const ruleRow = jobs.data?.jobs.find((j) => j.id === `replication:${ruleName}`) ?? null;
  const [pendingReverify, setPendingReverify] = useState<PendingReverify | null>(null);
  const startVerify = start.mutate;
  useEffect(() => {
    if (!pendingReverify) return;
    const step = stepPendingReverify(pendingReverify, ruleRow);
    if (step.start) {
      setPendingReverify(null);
      startVerify();
    } else if (step.next !== pendingReverify) {
      setPendingReverify(step.next);
    }
  }, [pendingReverify, ruleRow, startVerify]);

  const s = status.data;
  const cancelling = s?.status === 'cancelling' || cancel.isPending;
  // The verify is a job run: queued, running or cancelling is active.
  const active = !!s && s.status !== 'idle' && isActiveJobStatus(s.status);
  const running = active || cancelling || start.isPending;
  // While an audit runs, the server hands over the previous verdict apart
  // (`previous_outcome`); it stays in view, dimmed, under the live progress.
  const outcome = s?.outcome ?? (running ? s?.previous_outcome : undefined);
  const phase = s?.phase;
  // A replication run of the rule is in progress: the server refuses an audit.
  const blocked = running ? null : auditBlockedReason(ruleRow?.status);

  const run = () => {
    if (!blocked) start.mutate();
  };
  // Re-read only the objects the last audit could not read.
  const recheck = () => {
    if (!blocked) start.mutate('unresolved');
  };
  const rechecking = running && (s?.scope ?? start.variables) === 'unresolved';
  const jobId = s?.job_id;
  const onCancel = () => {
    if (jobId != null) cancel.mutate(jobId);
  };
  // The one executable per-finding fix: run the rule, then re-verify once the
  // run settles. Run-now answers 202 while the run still holds the lease, and
  // the verify endpoint 409s until that lease is released.
  const onRunNow = () =>
    runNow.mutate(ruleName, {
      onSuccess: () =>
        setPendingReverify({ baselineLastRunAt: ruleRow?.last_run_at ?? null, sawActive: false }),
    });

  const banners = (
    <>
      {runNow.error && (
        <PlainErrorAlert
          error={plainError(runNow.error, 'The proxy could not start the run. Try again.')}
          style={{ marginBottom: 12 }}
        />
      )}
      {start.error && (
        <PlainErrorAlert
          error={plainError(start.error, 'The proxy could not start the verification. Try again.')}
          style={{ marginBottom: 12 }}
        />
      )}
      {pendingReverify && (
        <Alert
          type="info"
          showIcon
          title="Run started — verification re-runs when it finishes."
          style={{ marginBottom: 12 }}
        />
      )}
    </>
  );

  // Body per state; the banners above it show in every state.
  const renderBody = () => {

    // ── first load (no server state yet) ───────────────────────────────────────
    if (status.isLoading) {
      return <LoadingBlock c={c} label="Loading verification status…" />;
    }

    // ── running with NO prior result → live progress + cancel ──────────────────
    if (running && !outcome) {
      // The server names the phase (listing a side, reading metadata,
      // comparing), and each phase counts objects against its own total.
      return (
        <LoadingBlock
          c={c}
          label={verifyPhaseLabel(phase, { cancelling, rechecking })}
          scanned={s?.progress_scanned}
          total={s?.progress_total}
          phase={phase}
          onCancel={cancelling ? undefined : onCancel}
        />
      );
    }

    // ── cancelled (and no prior result to show) ───────────────────────────────
    if (s?.status === 'cancelled' && !outcome) {
      return (
        <div style={{ padding: '8px 4px' }}>
          <Alert
            type="info"
            showIcon
            title="Verification cancelled"
            description="The parity audit was cancelled before it finished."
            style={{ marginBottom: 16 }}
          />
          <Button
            type="primary"
            icon={<SafetyCertificateOutlined />}
            onClick={run}
            loading={start.isPending}
            disabled={!!blocked}
            title={blocked ?? undefined}
          >
            Run verification
          </Button>
          <BlockedNote reason={blocked} c={c} />
        </div>
      );
    }

    // ── failed (and no prior result to show) ───────────────────────────────────
    if (s?.status === 'failed' && !outcome) {
      return (
        <div style={{ padding: '8px 4px' }}>
          <Alert
            type="error"
            showIcon
            title="Verification failed"
            description={s.error || 'The parity audit could not complete.'}
            style={{ marginBottom: 16 }}
          />
          <Button
            icon={<ReloadOutlined />}
            onClick={run}
            loading={start.isPending}
            disabled={!!blocked}
            title={blocked ?? undefined}
          >
            Retry
          </Button>
          <BlockedNote reason={blocked} c={c} />
        </div>
      );
    }

    // ── idle, never run ────────────────────────────────────────────────────────
    if (!outcome) {
      return (
        <div style={{ padding: '8px 4px' }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: 12, marginBottom: 8 }}>
            <SafetyCertificateOutlined style={{ fontSize: 18, color: c.ACCENT_BLUE }} />
            <Text strong style={{ fontSize: 16 }}>
              Audit replication parity
            </Text>
          </div>
          <Text style={{ display: 'block', color: c.TEXT_SECONDARY, lineHeight: 1.5, marginBottom: 4 }}>
            A fast <strong>metadata audit</strong>: it checks that every source object exists on the
            destination and that their recorded checksums and sizes agree.
          </Text>
          <Text type="secondary" style={{ display: 'block', fontSize: 13, marginBottom: 16 }}>
            No downloads — it does not re-read the destination's bytes. Runs in the background;
            the result is saved, so you can leave this page and come back.
          </Text>
          <Button
            type="primary"
            icon={<SafetyCertificateOutlined />}
            onClick={run}
            loading={start.isPending}
            disabled={!!blocked}
            title={blocked ?? undefined}
          >
            Run audit
          </Button>
          <BlockedNote reason={blocked} c={c} />
        </div>
      );
    }

    // ── result (cached verdict; may be re-verifying in the background) ─────────
    return (
      <ParityResult
        outcome={outcome}
        reverifying={running}
        reverifyScanned={running ? s?.progress_scanned : undefined}
        reverifyTotal={running ? s?.progress_total : undefined}
        reverifyPhase={running ? phase : undefined}
        reverifyLabel={running ? verifyPhaseLabel(phase, { cancelling, rechecking }) : undefined}
        lastAttempt={
          running
            ? undefined
            : s?.status === 'cancelled'
              ? { kind: 'cancelled' }
              : s?.status === 'failed'
                ? { kind: 'failed', error: s.error }
                : undefined
        }
        blockedReason={blocked}
        onReverify={run}
        onRecheck={recheck}
        onCancelReverify={cancelling ? undefined : onCancel}
        onRunNow={onRunNow}
        runNowPending={runNow.isPending || pendingReverify != null}
        c={c}
      />
    );
  };

  return (
    <>
      {banners}
      {renderBody()}
    </>
  );
}

/**
 * Wait screen for an in-flight verification (first run or loading). A framed
 * panel that mirrors the verdict's visual language: a pulsing blue halo around
 * the shield glyph, the live scanned count as the anchor, an indeterminate
 * progress bar, and a reassurance that it runs in the background.
 */
function LoadingBlock({
  c,
  label = 'Comparing source and destination…',
  scanned,
  total,
  phase,
  onCancel,
}: {
  c: ReturnType<typeof useColors>;
  label?: string;
  scanned?: number;
  total?: number;
  phase?: ParityPhase;
  /** When provided, shows a Cancel button (a running audit). */
  onCancel?: () => void;
}) {
  const rate = useObjRate(scanned);
  const prog = verifyProgress(scanned, total, phase);
  // Smooth count-up so the scanned count ticks into place rather than
  // snapping — LOAD-BEARING for PureMirror fast scans where the full
  // count arrives in a single update (no incremental HEAD phase).
  const animatedScanned = useTweenedCount(scanned ?? 0);
  return (
    <div style={{ padding: '4px 2px' }}>
      <div
        role="status"
        aria-live="polite"
        style={{
          background: c.BG_ELEVATED,
          border: `1px solid ${c.BORDER}`,
          borderRadius: 14,
          padding: '32px 24px 32px',
          textAlign: 'center',
          boxShadow: c.ELEV_SHADOW,
        }}
      >
        {/* Pulsing blue halo + shield — same motif as the verdict panel. */}
        <div
          className="dg-verify-halo"
          style={{
            width: 96,
            height: 96,
            margin: '0 auto 20px',
            borderRadius: '50%',
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'center',
            background: `radial-gradient(circle at center, ${tint(c.ACCENT_BLUE, 20)} 0%, transparent 70%)`,
          }}
        >
          <div
            style={{
              position: 'relative',
              width: 72,
              height: 72,
              borderRadius: '50%',
              display: 'flex',
              alignItems: 'center',
              justifyContent: 'center',
              background: tint(c.ACCENT_BLUE, 12),
              border: `1.5px solid ${tint(c.ACCENT_BLUE, 40)}`,
            }}
          >
            <span className="dg-verify-spinner dg-verify-ring" aria-hidden />
            <SafetyCertificateOutlined style={{ fontSize: 32, color: c.ACCENT_BLUE }} />
          </div>
        </div>

        <div style={{ fontSize: 20, fontWeight: 700, color: c.TEXT_PRIMARY, marginBottom: 8 }}>
          {label}
        </div>

        {/* Live scanned count + rate — the anchor while it runs. */}
        <div
          style={{
            fontSize: 13,
            color: c.TEXT_SECONDARY,
            fontVariantNumeric: 'tabular-nums',
            minHeight: 18,
          }}
        >
          {scanned != null && prog.text
            ? `${verifyProgress(Math.round(animatedScanned), total, phase).text} · ${rate}`
            : scanned != null
              ? ''
              : 'Starting scan…'}
        </div>

        {/* Progress bar: determinate once the server publishes the total, else
            an indeterminate marquee (during listing). */}
        <div
          style={{
            position: 'relative',
            height: 4,
            maxWidth: 280,
            margin: '18px auto 0',
            borderRadius: 999,
            background: c.BORDER,
            overflow: 'hidden',
          }}
        >
          {prog.determinate ? (
            <span
              style={{
                position: 'absolute',
                top: 0,
                left: 0,
                height: '100%',
                width: `${prog.percent}%`,
                borderRadius: 999,
                background: c.ACCENT_BLUE,
                transition: 'width 0.4s ease',
              }}
              aria-hidden
            />
          ) : (
            <span className="dg-verify-bar" style={{ background: c.ACCENT_BLUE }} aria-hidden />
          )}
        </div>

        <Text type="secondary" style={{ display: 'block', fontSize: 12, color: c.TEXT_MUTED, marginTop: 16 }}>
          Comparing recorded metadata — no downloads. Runs in the background, so you can
          leave this page and come back.
        </Text>

        {onCancel && (
          <Button size="small" onClick={onCancel} style={{ marginTop: 16 }}>
            Cancel
          </Button>
        )}
      </div>

      <style>{`
        .dg-verify-spinner {
          width: 28px; height: 28px; border-radius: 50%;
          border: 3px solid ${c.BORDER};
          border-top-color: ${c.ACCENT_BLUE};
          animation: dg-verify-spin 0.7s linear infinite;
        }
        .dg-verify-ring {
          position: absolute; inset: -7px; width: auto; height: auto;
          border-width: 2.5px; border-color: transparent;
          border-top-color: ${c.ACCENT_BLUE};
        }
        @keyframes dg-verify-spin { to { transform: rotate(360deg); } }
        .dg-verify-halo { animation: dg-verify-pulse 1.8s ease-in-out infinite; }
        @keyframes dg-verify-pulse { 0%,100% { opacity: 1; } 50% { opacity: 0.75; } }
        .dg-verify-bar {
          position: absolute; top: 0; left: 0; height: 100%; width: 40%;
          border-radius: 999px;
          animation: dg-verify-slide 1.3s ease-in-out infinite;
        }
        @keyframes dg-verify-slide {
          0% { transform: translateX(-110%); }
          100% { transform: translateX(360%); }
        }
        @media (prefers-reduced-motion: reduce) {
          .dg-verify-bar { animation: none; width: 100%; opacity: 0.5; }
          .dg-verify-halo { animation: none; }
        }
      `}</style>
    </div>
  );
}

// ── The verdict panel ─────────────────────────────────────────────────────────

export function ParityResult({
  outcome,
  reverifying,
  reverifyScanned,
  reverifyTotal,
  reverifyPhase,
  reverifyLabel,
  lastAttempt,
  blockedReason,
  onReverify,
  onRecheck,
  onCancelReverify,
  onRunNow,
  runNowPending,
  c,
}: {
  outcome: ParityOutcome;
  /** A background re-verify is running — show a subtle badge + spin the button. */
  reverifying?: boolean;
  /** Live objects-scanned of the in-flight re-verify (for the badge). */
  reverifyScanned?: number;
  /** Total of the current phase of the in-flight re-verify. */
  reverifyTotal?: number;
  reverifyPhase?: ParityPhase;
  /** Headline of the in-flight re-verify (its phase). */
  reverifyLabel?: string;
  /** The audit after this result did not finish: it was cancelled, or it
   *  failed (with the server's error). This result is the last complete one. */
  lastAttempt?: { kind: 'cancelled' } | { kind: 'failed'; error?: string };
  /** Why an audit may not start now (a run of the rule is in progress). */
  blockedReason?: string | null;
  onReverify: () => void;
  /** Re-read only the objects the audit could not read. Omitted = no button. */
  onRecheck?: () => void;
  /** Cancel the in-flight re-verify. Omitted (or while cancelling) = no button. */
  onCancelReverify?: () => void;
  /** Executes the rule's run-now (the only executable fix). Omitted = disabled CTA. */
  onRunNow?: () => void;
  runNowPending?: boolean;
  c: ReturnType<typeof useColors>;
}) {
  const tone = toneFor(outcome);
  const inSync = outcome.in_sync;
  // Same logical compare either way; 'pure_mirror' sourced it straight from
  // the listing (zero per-object reads) — surfaced in the provenance footnote.
  const pure = outcome.regime === 'pure_mirror';

  const haloColor =
    tone === 'green'
      ? c.ACCENT_GREEN
      : tone === 'red'
        ? c.ACCENT_RED
        : tone === 'blue'
          ? c.ACCENT_BLUE
          : c.ACCENT_AMBER;
  const glow =
    tone === 'green'
      ? c.GLOW_GREEN
      : tone === 'red'
        ? tint(c.ACCENT_RED, 30)
        : tone === 'blue'
          ? tint(c.ACCENT_BLUE, 28)
          : tint(c.ACCENT_AMBER, 30);

  const scannedDate = new Date(outcome.scanned_at * 1000);
  const scannedAbsolute = scannedDate.toLocaleString();
  const recheckedDate = outcome.rechecked_at ? new Date(outcome.rechecked_at * 1000) : null;
  const unresolved = outcome.unresolved ?? 0;

  return (
    <div style={{ padding: '4px 2px' }}>
      {/* While a re-verify runs, the prior verdict below is STALE. Show a live
          progress header so the old numbers aren't mistaken for current. */}
      {reverifying && (
        <ReverifyBanner
          c={c}
          label={reverifyLabel}
          scanned={reverifyScanned}
          total={reverifyTotal}
          phase={reverifyPhase}
          onCancel={onCancelReverify}
          since={scannedDate}
        />
      )}
      {!reverifying && lastAttempt && (
        <Alert
          type={lastAttempt.kind === 'failed' ? 'error' : 'info'}
          showIcon
          style={{ marginBottom: 12 }}
          title={
            lastAttempt.kind === 'failed'
              ? 'The last audit failed'
              : 'The last audit was cancelled before it finished'
          }
          description={
            <>
              {lastAttempt.kind === 'failed' && lastAttempt.error && (
                <div style={{ fontFamily: 'var(--font-mono)', fontSize: 12, wordBreak: 'break-word', marginBottom: 4 }}>
                  {lastAttempt.error}
                </div>
              )}
              The result below is from the last audit that finished, {relativeTime(scannedDate)}.
            </>
          }
        />
      )}
      {/* Framed verdict panel on elevated bg. Dimmed + non-interactive while a
          re-verify is in flight (it's the previous result, not live). */}
      <div
        aria-hidden={reverifying || undefined}
        style={{
          background: c.BG_ELEVATED,
          border: `1px solid ${c.BORDER}`,
          borderRadius: 14,
          padding: '32px 24px 24px',
          textAlign: 'center',
          boxShadow: c.ELEV_SHADOW,
          opacity: reverifying ? 0.45 : 1,
          filter: reverifying ? 'grayscale(0.4)' : 'none',
          pointerEvents: reverifying ? 'none' : 'auto',
          transition: 'opacity 0.2s ease, filter 0.2s ease',
        }}
      >
        {/* Halo + glyph */}
        <div
          style={{
            width: 96,
            height: 96,
            margin: '0 auto 18px',
            borderRadius: '50%',
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'center',
            background: `radial-gradient(circle at center, ${glow} 0%, transparent 70%)`,
          }}
        >
          <div
            style={{
              width: 72,
              height: 72,
              borderRadius: '50%',
              display: 'flex',
              alignItems: 'center',
              justifyContent: 'center',
              background: tint(haloColor, 12),
              border: `1.5px solid ${tint(haloColor, 40)}`,
            }}
          >
            {inSync ? (
              <CheckOutlined style={{ fontSize: 40, color: haloColor }} />
            ) : tone === 'blue' ? (
              <InfoCircleOutlined style={{ fontSize: 38, color: haloColor }} />
            ) : (
              <WarningOutlined style={{ fontSize: 38, color: haloColor }} />
            )}
          </div>
        </div>

        {/* Headline — one word from the authoritative verdict. */}
        <div style={{ fontSize: 20, fontWeight: 700, color: c.TEXT_PRIMARY, marginBottom: 8 }}>
          {headlineFor(outcome)}
        </div>

        {/* Body line — the server's plain-language summary, verbatim, so the
            halo and the sentence can never disagree. Falls back to a derived
            sentence for pre-field (legacy) outcomes. */}
        <div style={{ fontSize: 14, color: c.TEXT_SECONDARY, lineHeight: 1.55, maxWidth: 460, margin: '0 auto' }}>
          {outcome.verdict_summary || legacyBody(outcome)}
        </div>

        {/* Rule-context line — WHY the verdicts read as they do. */}
        <RuleContextLine outcome={outcome} c={c} />

        {/* Difference chips (only when not in sync) */}
        {!inSync && (
          <div
            style={{
              display: 'flex',
              flexWrap: 'wrap',
              gap: 8,
              justifyContent: 'center',
              marginTop: 16,
            }}
          >
            {outcome.missing_on_dest > 0 && (
              <Chip color={c.ACCENT_AMBER} text={`${outcome.missing_on_dest.toLocaleString()} missing on destination`} />
            )}
            {outcome.orphan_on_dest > 0 && (
              <Chip color={c.ACCENT_BLUE} text={`${outcome.orphan_on_dest.toLocaleString()} extra on destination`} />
            )}
            {outcome.checksum_mismatch > 0 && (
              <Chip color={c.ACCENT_RED} text={`${outcome.checksum_mismatch.toLocaleString()} checksum mismatch`} />
            )}
            {outcome.unverifiable > 0 && (
              <Chip color={c.TEXT_MUTED} text={`${outcome.unverifiable.toLocaleString()} matched on size only`} />
            )}
          </div>
        )}

        {/* Honest, sample-scoped actionable summary (only when not in sync). */}
        {!inSync && <ActionableLine outcome={outcome} c={c} />}

        {/* Provenance footnote — states the actual mechanism honestly. Both
            regimes are metadata-only (no downloads); they differ in HOW the
            metadata was sourced, which is the honest distinction to surface. */}
        <div
          style={{ fontSize: 12, color: c.TEXT_MUTED, marginTop: 16 }}
          title={`Scanned at ${scannedAbsolute}`}
        >
          Checked {relativeTime(scannedDate)} ·{' '}
          {recheckedDate && (
            <span title={`Re-checked at ${recheckedDate.toLocaleString()}`}>
              unread objects re-checked {relativeTime(recheckedDate)} ·{' '}
            </span>
          )}
          {pure
            ? 'compared sizes + checksums from the object listing — no downloads'
            : 'compared recorded checksums + sizes — no downloads'}
        </div>

        {/* Re-verify control lives here only when idle; while running, the
            ReverifyBanner above owns the progress + Cancel. */}
        {!reverifying && (
          <>
            <div style={{ marginTop: 16, display: 'flex', gap: 8, justifyContent: 'center', alignItems: 'center' }}>
              <Button
                icon={<ReloadOutlined />}
                onClick={onReverify}
                disabled={!!blockedReason}
                title={blockedReason ?? undefined}
              >
                {inSync ? 'Re-audit' : 'Audit again'}
              </Button>
            </div>
            <BlockedNote reason={blockedReason} c={c} />
          </>
        )}
      </div>

      {/* Earned next step: byte-level deep verify. Prominent after a clean
          audit; a metadata audit can't PROVE the stored bytes reconstruct, so
          this is the honest path to certainty. Disabled until the L2 capability
          ships — shown as "coming soon" so the ceiling of today's audit is
          explicit rather than implied. */}
      {!reverifying && tone === 'green' && <DeepVerifyAffordance c={c} />}

      {/* Everything below the verdict is also part of the STALE prior result —
          dim it together while a re-verify runs. */}
      <div
        aria-hidden={reverifying || undefined}
        style={{
          opacity: reverifying ? 0.45 : 1,
          filter: reverifying ? 'grayscale(0.4)' : 'none',
          pointerEvents: reverifying ? 'none' : 'auto',
          transition: 'opacity 0.2s ease, filter 0.2s ease',
        }}
      >
        {/* Partial-scan note — the CAUSE decides the remedy shown. cap_hit →
            raise the cap; unresolved reads → re-check only those objects
            (raising the cap would do nothing — the incident where 36 throttled
            HEADs rendered as "raise DGP_PARITY_MAX_OBJECTS"). Legacy rows
            (neither field) get the hedged both-causes wording. */}
        {outcome.truncated && (
          <Alert
            type="warning"
            showIcon
            style={{ marginTop: 12 }}
            title={
              outcome.cap_hit
                ? 'Only part of the mirror was checked'
                : unresolved > 0
                  ? `${unresolved.toLocaleString()} ${noun(unresolved, 'object')} couldn't be read`
                  : 'Only part of the mirror was checked'
            }
            description={
              outcome.cap_hit ? (
                <>
                  The audit stopped after the first{' '}
                  {(outcome.source_objects + outcome.dest_objects).toLocaleString()} {noun(outcome.source_objects + outcome.dest_objects, 'object')} — the
                  rest are <strong>unverified</strong>, not proven complete. Counts and findings
                  below cover only the scanned portion. Raise the cap with the{' '}
                  <code>DGP_PARITY_MAX_OBJECTS</code> environment variable to scan more.
                </>
              ) : unresolved > 0 ? (
                <UnreadObjectsNote
                  unresolved={unresolved}
                  keys={outcome.unresolved_keys}
                  rechecked={recheckedDate != null}
                  blockedReason={blockedReason}
                  onRecheck={onRecheck}
                />
              ) : (
                <>
                  The audit covered only part of the mirror — the rest is{' '}
                  <strong>unverified</strong>. Re-run the audit; if it keeps happening, check the
                  scan cap (<code>DGP_PARITY_MAX_OBJECTS</code>) and backend health.
                </>
              )
            }
          />
        )}

        {/* Unverifiable-only case: nothing is missing/extra/corrupt, but some
            objects could only be size-matched (no comparable checksum on both
            sides — see the description for the two common causes). */}
        {!inSync &&
          outcome.unverifiable > 0 &&
          outcome.missing_on_dest === 0 &&
          outcome.orphan_on_dest === 0 &&
          outcome.checksum_mismatch === 0 && (
            <Alert
              type="info"
              showIcon
              style={{ marginTop: 12 }}
              title={`${outcome.unverifiable.toLocaleString()} ${noun(outcome.unverifiable, 'object matches', 'objects match')} on size, not checksum`}
              description="Their sizes match on both sides, but there was no comparable checksum to prove the bytes are identical — usually because they were written to the backend directly (not through the proxy), or the two sides store them differently. This is not a mismatch; re-write them through the proxy if you want full checksum parity."
            />
          )}

        {/* Findings table — only when there are sampled differences to list
            (an audit that only could not read some objects has none). */}
        {!inSync &&
          outcome.missing_samples.length + outcome.orphan_samples.length + outcome.mismatch_samples.length > 0 && (
          <FindingsTable
            outcome={outcome}
            c={c}
            onRunNow={onRunNow}
            runNowPending={runNowPending}
          />
        )}
      </div>
    </div>
  );
}

/** How many unread objects the note lists by name. */
const UNREAD_LISTED = 10;

/**
 * The remedy for objects the audit could not read: re-check only those
 * objects (no listing, no reads of the rest of the mirror). "Audit again"
 * below the verdict stays the full option. The note lists the objects with
 * the error of their last read, and after a re-check that failed again it
 * names the remedy that fits that error: fewer parallel reads for a backend
 * that throttles, the backend itself for a timeout.
 */
function UnreadObjectsNote({
  unresolved,
  keys,
  rechecked,
  blockedReason,
  onRecheck,
}: {
  unresolved: number;
  keys?: UnresolvedKey[];
  rechecked: boolean;
  blockedReason?: string | null;
  onRecheck?: () => void;
}) {
  const recheckable = keys?.length ?? 0;
  const capped = recheckable < unresolved;
  const cause = unreadCause(keys);
  const errors = distinctErrors(keys);
  const listed = (keys ?? []).slice(0, UNREAD_LISTED);
  const them = unresolved === 1 ? 'this object' : 'these objects';
  return (
    <>
      <div>
        The whole mirror was listed, but the backend kept failing the reads of{' '}
        {unresolved.toLocaleString()} {noun(unresolved, 'object')}. {unresolved === 1 ? 'This object is' : 'These objects are'}{' '}
        <strong>unverified</strong>.{' '}
        {recheckable > 0 ? (
          <>
            A re-check reads only {recheckable === 1 ? 'this object' : 'these objects'} again,
            so it is much faster than a full audit.
            {capped && (
              <>
                {' '}The audit kept the names of {recheckable.toLocaleString()} of them, so the
                re-check reads those {recheckable.toLocaleString()}. A full audit reads the other{' '}
                {(unresolved - recheckable).toLocaleString()}.
              </>
            )}
          </>
        ) : (
          <>
            The audit did not keep their names, so only a full audit can read them again.
          </>
        )}
        {rechecked && (
          <>
            {' '}A re-check also failed to read {them}.{' '}
            {cause === 'throttled' ? (
              <>
                The backend throttled the reads. Lower <code>DGP_PARITY_HEAD_CONCURRENCY</code> to
                send fewer requests to it at the same time, then re-check again.
              </>
            ) : cause === 'timeout' ? (
              <>
                The backend did not answer in time. Sending fewer requests does not fix that:
                check the health of the backend, then re-check again.
              </>
            ) : (
              <>Read the errors below to find the cause, then re-check again.</>
            )}
          </>
        )}
      </div>
      {errors.length > 0 && (
        <div style={{ marginTop: 8 }}>
          <Text strong style={{ fontSize: 13 }}>
            {errors.length === 1 ? 'Error of the last read' : 'Errors of the last reads'}
          </Text>
          {errors.map((e) => (
            <div key={e} style={{ fontFamily: 'var(--font-mono)', fontSize: 12, wordBreak: 'break-word' }}>
              {e}
            </div>
          ))}
        </div>
      )}
      {listed.length > 0 && (
        <details style={{ marginTop: 8 }}>
          <summary style={{ cursor: 'pointer', fontSize: 13 }}>
            {recheckable === 1 ? 'The unread object' : `The unread objects (${recheckable.toLocaleString()})`}
          </summary>
          <ul aria-label="Unread objects" style={{ margin: '8px 0 0', paddingInlineStart: 16 }}>
            {listed.map((k) => (
              <li key={k.dest_key} style={{ fontFamily: 'var(--font-mono)', fontSize: 12, wordBreak: 'break-all' }}>
                {k.dest_key}
              </li>
            ))}
          </ul>
          {recheckable > listed.length && (
            <Text type="secondary" style={{ fontSize: 12 }}>
              and {(recheckable - listed.length).toLocaleString()} more
            </Text>
          )}
        </details>
      )}
      {recheckable > 0 && onRecheck && (
        <Button
          type="primary"
          size="small"
          icon={<ReloadOutlined />}
          onClick={onRecheck}
          disabled={!!blockedReason}
          title={blockedReason ?? undefined}
          style={{ marginTop: 12 }}
        >
          Re-check {recheckable === 1 ? 'this object' : `these ${recheckable.toLocaleString()} objects`}
        </Button>
      )}
    </>
  );
}

/** The reason the audit buttons are off, under them. */
function BlockedNote({ reason, c }: { reason?: string | null; c: ReturnType<typeof useColors> }) {
  if (!reason) return null;
  return (
    <Text type="secondary" role="note" style={{ display: 'block', fontSize: 13, marginTop: 8, color: c.TEXT_MUTED }}>
      {reason}
    </Text>
  );
}

/**
 * The earned next step after a clean metadata audit: byte-level deep verify
 * (reconstruct a sample of objects from their stored delta + reference and
 * re-hash them). Shown ONLY after a green verdict — a metadata audit proves the
 * two sides AGREE on recorded checksums, but not that the destination's stored
 * bytes actually reconstruct. Disabled ("coming soon") until the L2 capability
 * ships, so the ceiling of today's audit is explicit, not implied.
 */
function DeepVerifyAffordance({ c }: { c: ReturnType<typeof useColors> }) {
  return (
    <div
      style={{
        marginTop: 12,
        padding: '12px 16px',
        borderRadius: 12,
        background: c.BG_ELEVATED,
        border: `1px dashed ${c.BORDER}`,
        display: 'flex',
        alignItems: 'center',
        gap: 12,
      }}
    >
      <SafetyCertificateOutlined style={{ fontSize: 20, color: c.TEXT_MUTED, flexShrink: 0 }} />
      <div style={{ flex: 1, minWidth: 0 }}>
        <Text strong style={{ display: 'block', fontSize: 14, color: c.TEXT_PRIMARY }}>
          Want byte-level certainty?
        </Text>
        <Text type="secondary" style={{ fontSize: 13, color: c.TEXT_MUTED, lineHeight: 1.5 }}>
          This audit compares recorded metadata — it doesn't re-read the destination's bytes.
          Deep verify (coming soon) will reconstruct a sample of objects and re-hash them to prove
          they actually restore.
        </Text>
      </div>
      <Button size="small" disabled style={{ flexShrink: 0 }}>
        Coming soon
      </Button>
    </div>
  );
}

/**
 * Live progress header shown above the (dimmed) prior verdict while a re-verify
 * runs — so the stale numbers below can't be mistaken for the current result.
 */
function ReverifyBanner({
  c,
  label,
  scanned,
  total,
  phase,
  onCancel,
  since,
}: {
  c: ReturnType<typeof useColors>;
  label?: string;
  scanned?: number;
  total?: number;
  phase?: ParityPhase;
  onCancel?: () => void;
  since: Date;
}) {
  const rate = useObjRate(scanned);
  const animatedScanned = useTweenedCount(scanned ?? 0);
  const prog = verifyProgress(Math.round(animatedScanned), total, phase);
  return (
    <div
      role="status"
      aria-live="polite"
      style={{
        display: 'flex',
        alignItems: 'center',
        gap: 12,
        padding: '12px 16px',
        marginBottom: 12,
        borderRadius: 12,
        background: c.BG_ELEVATED,
        border: `1px solid ${tint(c.ACCENT_BLUE, 25)}`,
      }}
    >
      <span className="dg-verify-spinner dg-verify-spinner-sm" aria-hidden />
      <div style={{ flex: 1, minWidth: 0 }}>
        <Text strong style={{ display: 'block', fontSize: 14, color: c.TEXT_PRIMARY }}>
          {label ?? 'Re-verifying parity…'}
        </Text>
        <Text type="secondary" style={{ fontSize: 13, color: c.TEXT_MUTED }}>
          {scanned != null && prog.text ? `${prog.text} · ${rate} · ` : ''}
          the result below is from {relativeTime(since)} and is being refreshed.
        </Text>
      </div>
      {onCancel && (
        <Button size="small" onClick={onCancel} style={{ flexShrink: 0 }}>
          Cancel
        </Button>
      )}
      <style>{`
        .dg-verify-spinner-sm { width: 22px; height: 22px; border-width: 2.5px; flex-shrink: 0; }
        .dg-verify-spinner {
          width: 28px; height: 28px; border-radius: 50%;
          border: 3px solid ${c.BORDER};
          border-top-color: ${c.ACCENT_BLUE};
          animation: dg-verify-spin 0.7s linear infinite;
        }
        @keyframes dg-verify-spin { to { transform: rotate(360deg); } }
      `}</style>
    </div>
  );
}

/** "Conflict policy: <human> · Mirror delete: on/off" — sets up the verdicts. */
function RuleContextLine({
  outcome,
  c,
}: {
  outcome: ParityOutcome;
  c: ReturnType<typeof useColors>;
}) {
  return (
    <div style={{ fontSize: 13, color: c.TEXT_MUTED, marginTop: 12 }}>
      Conflict policy:{' '}
      <span style={{ color: c.TEXT_SECONDARY, fontWeight: 600 }}>
        {conflictPolicyLabel(outcome.conflict_policy)}
      </span>{' '}
      · Mirror delete:{' '}
      <span style={{ color: c.TEXT_SECONDARY, fontWeight: 600 }}>
        {outcome.replicate_deletes ? 'on' : 'off'}
      </span>
    </div>
  );
}

/**
 * Honest, sample-scoped one-liner derived from `outcome.actionable`:
 * "Re-run will fix N · M need attention · K failing". Each clause only renders
 * when its count is non-zero; the whole line is hidden when nothing is actionable.
 */
function ActionableLine({
  outcome,
  c,
}: {
  outcome: ParityOutcome;
  c: ReturnType<typeof useColors>;
}) {
  const a = outcome.actionable;
  const parts: string[] = [];
  if (a.rerun_fixes > 0) parts.push(`Re-run will fix ${a.rerun_fixes.toLocaleString()}`);
  if (a.rerun_conditional > 0)
    parts.push(`${a.rerun_conditional.toLocaleString()} depend on timestamps`);
  if (a.needs_manual > 0) parts.push(`${a.needs_manual.toLocaleString()} need attention`);
  if (a.copy_failing > 0) parts.push(`${a.copy_failing.toLocaleString()} failing`);
  if (parts.length === 0) return null;
  return (
    <div
      style={{ fontSize: 13, color: c.TEXT_SECONDARY, marginTop: 12, lineHeight: 1.5 }}
      title="Counts cover the sampled findings shown below, not the exact totals."
    >
      {parts.join(' · ')}
      <span style={{ color: c.TEXT_MUTED }}> (in the sampled findings)</span>
    </div>
  );
}

function Chip({ color, text }: { color: string; text: string }) {
  return (
    <span
      style={{
        display: 'inline-flex',
        alignItems: 'center',
        gap: 8,
        fontSize: 13,
        fontWeight: 600,
        padding: '4px 12px',
        borderRadius: 999,
        color,
        background: tint(color, 10),
        border: `1px solid ${tint(color, 25)}`,
      }}
    >
      <span style={{ width: 7, height: 7, borderRadius: '50%', background: color }} />
      {text}
    </span>
  );
}

function FindingsTable({
  outcome,
  c,
  onRunNow,
  runNowPending,
}: {
  outcome: ParityOutcome;
  c: ReturnType<typeof useColors>;
  onRunNow?: () => void;
  runNowPending?: boolean;
}) {
  // Concat the per-category samples (each capped at 100 server-side).
  const rows: ParityFinding[] = [
    ...outcome.missing_samples,
    ...outcome.orphan_samples,
    ...outcome.mismatch_samples,
  ];
  const shown = rows.length;
  const totalDiffsExclUnverifiable =
    outcome.missing_on_dest + outcome.orphan_on_dest + outcome.checksum_mismatch;
  const capped = shown < totalDiffsExclUnverifiable;
  // "Run now" runs the whole rule, which fixes every such row at once: one
  // button for the table, not one per row that all spin together.
  const fixedByRun = rows.filter(
    (f) => f.remediation && fixActionMeta(f.remediation.fix, f.remediation.fix_detail).runnable
  ).length;

  return (
    <div style={{ marginTop: 16 }}>
      <div style={{ display: 'flex', alignItems: 'center', gap: 12, marginBottom: 8, flexWrap: 'wrap' }}>
        <Text strong style={{ fontSize: 14 }}>
          Differences
        </Text>
        {fixedByRun > 0 && (
          <>
            <Text type="secondary" style={{ fontSize: 12, color: c.TEXT_MUTED, marginInlineStart: 'auto' }}>
              A run of the rule fixes {fixedByRun.toLocaleString()} of the {shown.toLocaleString()} shown
            </Text>
            <Button
              size="small"
              type="primary"
              icon={<CaretRightOutlined />}
              loading={runNowPending}
              disabled={!onRunNow}
              onClick={onRunNow}
              title={onRunNow ? 'Run the whole rule now, then verify again' : 'Run-now is unavailable here'}
            >
              Run now
            </Button>
          </>
        )}
      </div>
      <RecordList<ParityFinding>
        rows={rows}
        rowKey={(f) => `${f.kind}:${f.key}`}
        empty={<EmptyState compact title="No sampled differences" />}
        columns={[
          {
            key: 'object',
            label: 'Object',
            track: 'minmax(0,2fr)',
            render: (f) => (
              <span className="dg-fail-text" style={{ fontFamily: 'var(--font-mono)' }} title={f.key}>
                {f.key}
              </span>
            ),
          },
          {
            key: 'issue',
            label: 'Issue',
            track: 'max-content',
            render: (f) => {
              const meta = parityKindMeta(f.kind);
              return <Tag color={meta.color}>{meta.label}</Tag>;
            },
          },
          {
            key: 'why',
            label: 'Why',
            track: 'minmax(0,1.5fr)',
            render: (f) => <WhyCell finding={f} c={c} />,
          },
          {
            key: 'fix',
            label: 'Fix',
            track: 'minmax(0,1.5fr)',
            render: (f) => <FixCell finding={f} c={c} />,
          },
        ]}
      />
      {capped && (
        <Text type="secondary" style={{ display: 'block', fontSize: 12, marginTop: 8, color: c.TEXT_MUTED }}>
          Showing first {shown.toLocaleString()} of {totalDiffsExclUnverifiable.toLocaleString()} differences
        </Text>
      )}
      <Text type="secondary" style={{ display: 'block', fontSize: 12, marginTop: 8, color: c.TEXT_MUTED }}>
        After fixing, run verification again to confirm.
      </Text>
    </div>
  );
}

/** Why = verdict chip (re-run will/won't help) + the backend's reason_detail. */
function WhyCell({ finding, c }: { finding: ParityFinding; c: ReturnType<typeof useColors> }) {
  const rem = finding.remediation;
  // Defensive: un-annotated finding (shouldn't happen) → fall back to old detail.
  if (!rem) {
    const vl = verifierLabel(finding.verifier);
    return (
      <Text type="secondary" style={{ fontSize: 12 }}>
        {finding.detail}
        {vl && <span style={{ color: c.TEXT_MUTED }}> · {vl}</span>}
      </Text>
    );
  }
  const v = rerunVerdictMeta(rem.rerun_helps);
  // Show the verdict as ONE compact chip + a single cause line. Prefer the
  // structured `cause` (concise) over the backend's longer `reason_detail`, and
  // never render both — they say the same thing (that was the duplication).
  const cause = v.cause ?? rem.reason_detail;
  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 4, minWidth: 0 }}>
      <Tag color={v.color} style={{ marginInlineEnd: 0, alignSelf: 'flex-start', whiteSpace: 'nowrap' }}>
        {v.label}
      </Tag>
      {cause && (
        <Text type="secondary" style={{ fontSize: 12, lineHeight: 1.45 }}>
          {cause}
        </Text>
      )}
    </div>
  );
}

/**
 * Fix = how to fix this row: "Run the rule" when a run fixes it (the table's
 * one "Run now" does that for every such row), otherwise an instructional
 * label + muted one-line guidance (native `title` carries the long form).
 * Un-annotated findings render nothing here.
 */
function FixCell({ finding, c }: { finding: ParityFinding; c: ReturnType<typeof useColors> }) {
  const rem = finding.remediation;
  if (!rem) return <Text type="secondary" style={{ fontSize: 12, color: c.TEXT_MUTED }}>—</Text>;
  const meta = fixActionMeta(rem.fix, rem.fix_detail);

  if (meta.runnable) {
    return (
      <div style={{ display: 'flex', flexDirection: 'column', gap: 2, minWidth: 0 }} title={rem.fix_detail}>
        <Text strong style={{ fontSize: 13, color: c.TEXT_PRIMARY, lineHeight: 1.35 }}>
          Run the rule
        </Text>
        <Text type="secondary" style={{ fontSize: 12, color: c.TEXT_MUTED, lineHeight: 1.4 }}>
          {rem.fix_detail} (Run now, above)
        </Text>
      </div>
    );
  }

  // Guidance only — no write button. Render as a LABELLED INSTRUCTION (a strong
  // action verb + the how-to), NOT a chip that mimics a clickable button.
  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 2, minWidth: 0 }} title={rem.fix_detail}>
      <Text strong style={{ fontSize: 13, color: c.TEXT_PRIMARY, lineHeight: 1.35 }}>
        {meta.label}
      </Text>
      <Text type="secondary" style={{ fontSize: 12, color: c.TEXT_MUTED, lineHeight: 1.4 }}>
        {meta.how ?? rem.fix_detail}
      </Text>
    </div>
  );
}
