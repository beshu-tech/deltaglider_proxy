// The pure logic of Settings › Compression Health on the new interface. No React.
import type { DeltaEfficiency, DeltaspaceEfficiencyReport, VerifyDeltaEfficiencyResponse } from '../adminApi';
import { formatDeltaToReference, verifiedFacts } from '../deltaEfficiencyView';
import type { StatusTone } from '../kit/Status';
import { formatBytes } from '../utils';
import { v } from '../validation';

const DEFAULT_MIN_DELTAS = 3;
const MIN_DELTAS_RANGE = { min: 1, max: 1000 } as const;

export const INTRO =
  'When the reference file of a folder compresses its neighbors poorly, a re-upload of the folder lets the proxy pick a better reference and recover most of the stored bytes. The scan only reads. You decide what to re-upload';

export const MIN_DELTAS_HELP = 'A folder with fewer compressed files gives too little signal for a verdict, so the report skips it';

/** The error of the typed minimum, or undefined. */
export const minDeltasError = (text: string): string | undefined => v.integer(MIN_DELTAS_RANGE)(text) ?? undefined;

/** The bucket and the minimum that the URL names. A bad minimum is the default. */
export function parseCompressionQuery(search: string): { bucket: string; min: number } {
  const p = new URLSearchParams(search);
  const n = Number(p.get('min'));
  return { bucket: p.get('bucket') ?? '', min: Number.isInteger(n) && n >= MIN_DELTAS_RANGE.min && n <= MIN_DELTAS_RANGE.max ? n : DEFAULT_MIN_DELTAS };
}

/** The tone of a verdict word. */
export const VERDICT_TONE: Record<DeltaEfficiency, StatusTone> = { excellent: 'ok', good: 'ok', fair: 'warn', poor: 'bad', no_reference: 'bad' };

/** A distribution row: the count, and its share of the folders in percent. */
export function distributionText(n: number, total: number): string {
  return total > 0 ? `${n.toLocaleString()} (${((n / total) * 100).toFixed(1)}%)` : `${n}`;
}

/** The lines under a folder row: its facts, then the server's explanation. */
export function folderLines(r: DeltaspaceEfficiencyReport): string[] {
  const ratio = r.ratio_median == null ? 'No reference to compare with' : `The median delta is ${formatDeltaToReference(r.ratio_median)} of the reference`;
  const reference = r.reference_bytes == null ? 'no reference' : `reference ${formatBytes(r.reference_bytes)}`;
  return [`${r.deltas.toLocaleString()} deltas. ${ratio}`, `Stored: ${formatBytes(r.total_delta_bytes)} in deltas, ${reference}`, r.explanation];
}

/** The lines that a verified folder adds: true bytes from the HEAD requests, and the two ratios. */
export function verifiedLines(v: VerifyDeltaEfficiencyResponse, proxyRatio: number | null): string[] {
  const f = verifiedFacts(v);
  const lines = [
    `Verified with ${v.deltas.toLocaleString()} HEAD requests. Originals: ${formatBytes(v.total_original_bytes)}. Stored: ${formatBytes(v.total_stored_bytes)}${f.pct ? ` (${f.pct})` : ''}`,
    f.summary,
  ];
  if (f.ratio != null && proxyRatio != null) {
    lines.push(`The deltas total ${(f.ratio * 100).toFixed(1)}% of the originals. The proxy metric (median delta ÷ reference) said ${formatDeltaToReference(proxyRatio)}. The two answer different questions: act on the verified one`);
  }
  return lines;
}

export const VERIFY_COST = (deltas: number): string => `Sends ${deltas.toLocaleString()} HEAD requests, about 1 second for a few hundred files`;

export const EXPLAINER = [
  'The ratio per folder is a fast proxy: the typical delta compared with the reference of the folder. It finds a wrong reference reliably. It cannot tell whether DeltaGlider saves bytes against the originals, because that needs one HEAD request per file, which the scan skips.',
  'Verify a folder to send those requests for it alone. You get the true saving, positive when DeltaGlider helps and negative when the originals would be smaller.',
];

export const SCALE_NOTE = 'A ratio up to 5% is a good fit. Near 100% the delta is as big as the reference. Above 100% the reference hurts compression';
