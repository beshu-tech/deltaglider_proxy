// The pure logic of the Compression health page, shared by both interfaces. No React.
import type { DeltaEfficiency, DeltaEfficiencyResponse, DeltaspaceEfficiencyReport, VerifyDeltaEfficiencyResponse } from './adminApi';
import { formatBytes, noun } from './utils';

/** The verdicts, worst first: the order of the distribution. */
export const VERDICT_ORDER: DeltaEfficiency[] = ['no_reference', 'poor', 'fair', 'good', 'excellent'];

export function efficiencyLabel(e: DeltaEfficiency): string {
  switch (e) {
    case 'excellent': return 'Excellent';
    case 'good': return 'Good';
    case 'fair': return 'Fair';
    case 'poor': return 'Poor';
    case 'no_reference': return 'No reference';
  }
}

/** A folder whose reference does not help: its stored bytes can come back by a re-upload. */
export const isActionable = (e: DeltaEfficiency): boolean => e === 'poor' || e === 'no_reference';

export interface EfficiencySummary {
  counts: Record<DeltaEfficiency, number>;
  /** Bytes that the deltas of the actionable folders occupy. */
  recoverableBytes: number;
  actionable: number;
}

export function summarizeEfficiency(reports: DeltaspaceEfficiencyReport[]): EfficiencySummary {
  const counts: Record<DeltaEfficiency, number> = { excellent: 0, good: 0, fair: 0, poor: 0, no_reference: 0 };
  let recoverableBytes = 0;
  for (const r of reports) {
    counts[r.efficiency] += 1;
    if (isActionable(r.efficiency)) recoverableBytes += r.total_delta_bytes;
  }
  return { counts, recoverableBytes, actionable: counts.poor + counts.no_reference };
}

/** The folders of the "regressions only" filter: Poor, Fair and No reference. */
export function regressionsOf(reports: DeltaspaceEfficiencyReport[]): DeltaspaceEfficiencyReport[] {
  return reports.filter((r) => r.efficiency === 'poor' || r.efficiency === 'no_reference' || r.efficiency === 'fair');
}

/** The one sentence that matters, and the line under it. */
export function efficiencyHeadline(s: { actionable: number; reported: number; recoverableBytes: number; minDeltas: number }): { healthy: boolean; text: string; sub: string } {
  const folders = `${s.reported.toLocaleString()} ${noun(s.reported, 'folder')}`;
  if (s.actionable === 0) {
    return { healthy: true, text: 'Every folder compresses well.', sub: `Scanned ${folders} with ${s.minDeltas} or more deltas. None compresses poorly.` };
  }
  return {
    healthy: false,
    text: `${s.actionable} of ${folders} ${s.actionable === 1 ? 'needs' : 'need'} a new reference`,
    sub: `About ${formatBytes(s.recoverableBytes)} is stored as bad-reference deltas. Re-upload the listed folders to recover them.`,
  };
}

/** `median(delta) ÷ reference` as a percent: one decimal under 10%, none above. */
export function formatDeltaToReference(ratio: number): string {
  const pct = ratio * 100;
  if (pct < 10) return `${pct.toFixed(1)}%`;
  return `${Math.round(pct).toLocaleString()}%`;
}

/** What the verified numbers of a folder say: stored against original bytes. */
export function verifiedFacts(v: VerifyDeltaEfficiencyResponse): { positive: boolean; pct: string; summary: string; ratio: number | null } {
  const positive = v.true_savings_bytes >= 0;
  const saved = v.compression_ratio == null ? null : v.compression_ratio * 100;
  // Saved bytes shrink the folder: a minus sign. A loss grows it: a plus sign.
  const pct = saved == null ? '' : saved >= 0 ? `−${saved.toFixed(1)}%` : `+${Math.abs(saved).toFixed(1)}%`;
  const summary = positive
    ? `DeltaGlider saves ${formatBytes(v.true_savings_bytes)} in this folder.`
    : `DeltaGlider costs ${formatBytes(-v.true_savings_bytes)} extra in this folder: it would be smaller without delta compression.`;
  return { positive, pct, summary, ratio: v.total_original_bytes > 0 ? v.total_stored_bytes / v.total_original_bytes : null };
}

/** The `s3://` URI of a folder, as the re-upload names it. */
export const folderUri = (r: { bucket: string; prefix: string }): string => `s3://${r.bucket}/${r.prefix}/`;

/** The scan line of the page while a scan runs. */
export function scanningText(listedKeys: number): string {
  return listedKeys > 0 ? `Scanning: ${listedKeys.toLocaleString()} objects listed…` : 'Scan running on the server…';
}

/** The text under "No folder to report". */
export function noFolderHint(r: Pick<DeltaEfficiencyResponse, 'bucket' | 'min_deltas'>): string {
  return `No folder in ${r.bucket} has ${r.min_deltas} or more ${noun(r.min_deltas, 'delta')}. Lower the minimum or select a different bucket.`;
}
