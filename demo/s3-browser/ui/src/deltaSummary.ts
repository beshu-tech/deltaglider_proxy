import type { UsageScan } from './adminApi';

/**
 * Shape consumed by the DeltaSavingsChip: a flattened view of the folder's
 * newest scan in the census (its `SavingsTotals`, the one source of truth in
 * `src/deltaglider/savings.rs`). The math is reference-aware and lives once,
 * server-side.
 *
 * Lives in its own file (not next to the component) so React Fast
 * Refresh stays happy with the component file exporting only React
 * components.
 */
export interface DeltaSummary {
  /** Number of delta-compressed objects under the current prefix. */
  deltaCount: number;
  /** Number of reference baselines under the current prefix. */
  referenceCount: number;
  /** Number of user-visible objects (deltas + passthroughs). */
  totalCount: number;
  /** Sum of logical/original bytes (what users see). */
  originalBytes: number;
  /**
   * Sum of actual on-disk bytes (deltas + references + passthroughs).
   * INCLUDES reference bytes — this is what "really sits on disk".
   */
  storedBytes: number;
  /** Reference bytes only (subset of storedBytes), for tooltip detail. */
  referenceBytes: number;
  /** Savings ratio 0..=99.99 from the server; null when nothing to measure. */
  savingsPct: number | null;
  /** ISO time of the scan that measured the folder. */
  scannedAt: string;
  /** Some original sizes are not known: the original bytes and the savings are approximate. */
  estimated: boolean;
  /** Network/fetch in progress so the chip can show a muted state. */
  loading: boolean;
}

/** Adapter from a census scan to the chip's local shape. */
export function summaryFromScan(scan: UsageScan): DeltaSummary {
  const t = scan.totals;
  return {
    deltaCount: t.delta_count,
    referenceCount: t.reference_count,
    totalCount: t.delta_count + t.passthrough_count,
    originalBytes: t.original_bytes,
    storedBytes: t.stored_bytes,
    referenceBytes: t.reference_bytes,
    savingsPct: scan.savings_percentage,
    scannedAt: scan.scanned_at,
    estimated: Boolean(scan.estimated),
    loading: false,
  };
}

/**
 * The headline of the inspector's storage card for one object.
 *
 * The folder's baseline is stored whole: it is the reference that the other
 * versions are deltas against. A "0.0% saved" in success green and a
 * "Delta" chip told three contradicting things about it; it gets a neutral
 * "Stored whole" headline instead. Its chip stays the list's word, "Delta".
 */
export type ObjectStorageHeadline =
  | { kind: 'baseline'; title: string; detail: string; chip: string }
  | { kind: 'savings'; title: string; detail: string; chip: string };

export function objectStorageHeadline(o: {
  storageType: string | undefined;
  isBaseline: boolean;
  savingsPct: number;
  savedBytesText: string;
}): ObjectStorageHeadline {
  if (o.storageType === 'delta' && o.isBaseline) {
    return {
      kind: 'baseline',
      title: 'Stored whole',
      detail: "Reference for this folder's deltas",
      chip: storageChip('delta').label,
    };
  }
  return {
    kind: 'savings',
    title: `${o.savingsPct.toFixed(1)}%`,
    detail: `${o.savedBytesText} saved`,
    chip: storageChip(o.storageType || 'passthrough').label,
  };
}

/**
 * THE storage chip of one object, for the object table and the inspector: the storage form only
 * ("Delta", "Original", "Reference", or "—" when not known). A LIST of an S3-backed bucket cannot tell
 * the folder's baseline from another delta (its facts hold no hashes), so no surface names it here;
 * the inspector says it in a sentence.
 */
export function storageChip(storageType: string | undefined): {
  label: string;
  /** `neutral` = not a storage-type colour (unknown). */
  tone: 'neutral' | 'type';
  title?: string;
} {
  if (!storageType) return { label: '—', tone: 'neutral', title: 'Storage type not known' };
  if (storageType === 'passthrough') return { label: 'Original', tone: 'type' };
  return { label: storageType.charAt(0).toUpperCase() + storageType.slice(1), tone: 'type' };
}
