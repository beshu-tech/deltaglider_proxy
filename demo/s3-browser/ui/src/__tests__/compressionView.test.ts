import { describe, expect, test } from 'vitest';
import type { DeltaspaceEfficiencyReport, VerifyDeltaEfficiencyResponse } from '../adminApi';
import { efficiencyHeadline, formatDeltaToReference, folderUri, isActionable, noFolderHint, regressionsOf, scanningText, summarizeEfficiency, verifiedFacts } from '../deltaEfficiencyView';
import { distributionText, folderLines, minDeltasError, parseCompressionQuery, VERDICT_TONE, verifiedLines } from '../next/compressionView';

const rep = (efficiency: DeltaspaceEfficiencyReport['efficiency'], bytes = 1000, over: Partial<DeltaspaceEfficiencyReport> = {}): DeltaspaceEfficiencyReport => ({
  bucket: 'b', prefix: 'p/', deltas: 4, passthrough: 0, reference_bytes: 2000, total_delta_bytes: bytes, total_original_bytes: 0, median_delta_bytes: 1, max_delta_bytes: 1,
  savings_bytes: 0, efficiency, ratio_median: 0.5, original_size_estimated: true, explanation: 'why', ...over,
});

describe('summary', () => {
  const reports = [rep('poor', 100), rep('no_reference', 200), rep('fair', 400), rep('good'), rep('excellent')];
  test('counts every verdict; only Poor and No reference hold recoverable bytes', () => {
    const s = summarizeEfficiency(reports);
    expect(s.counts).toEqual({ poor: 1, no_reference: 1, fair: 1, good: 1, excellent: 1 });
    expect(s.recoverableBytes).toBe(300);
    expect(s.actionable).toBe(2);
  });
  test('the regression filter keeps Poor, Fair and No reference', () => {
    expect(regressionsOf(reports).map((r) => r.efficiency)).toEqual(['poor', 'no_reference', 'fair']);
  });
  test('only two verdicts are actionable', () => {
    expect(['excellent', 'good', 'fair', 'poor', 'no_reference'].filter((e) => isActionable(e as never))).toEqual(['poor', 'no_reference']);
  });
});

describe('headline', () => {
  test('healthy', () => {
    expect(efficiencyHeadline({ actionable: 0, reported: 3, recoverableBytes: 0, minDeltas: 3 })).toEqual({
      healthy: true,
      text: 'Every folder compresses well.',
      sub: 'Scanned 3 folders with 3 or more deltas. None compresses poorly.',
    });
  });
  test('one and many', () => {
    expect(efficiencyHeadline({ actionable: 1, reported: 1, recoverableBytes: 2048, minDeltas: 3 }).text).toBe('1 of 1 folder needs a new reference');
    expect(efficiencyHeadline({ actionable: 2, reported: 1200, recoverableBytes: 2048, minDeltas: 3 }).text).toBe('2 of 1,200 folders need a new reference');
  });
});

test('ratios: one decimal under 10%, none above, with a thousands separator', () => {
  expect(formatDeltaToReference(0.003)).toBe('0.3%');
  expect(formatDeltaToReference(0.34)).toBe('34%');
  expect(formatDeltaToReference(60)).toBe('6,000%');
});

describe('verified numbers', () => {
  const v = (over: Partial<VerifyDeltaEfficiencyResponse>): VerifyDeltaEfficiencyResponse => ({
    bucket: 'b', prefix: 'p/', reference_bytes: 1, deltas: 5, passthrough_count: 0, total_original_bytes: 10_000, total_stored_bytes: 4000, true_savings_bytes: 6000, compression_ratio: 0.6, per_delta: [], ...over,
  });
  test('a saving is a minus percent', () => {
    expect(verifiedFacts(v({})).pct).toBe('−60.0%');
    expect(verifiedFacts(v({})).positive).toBe(true);
    expect(verifiedFacts(v({})).ratio).toBeCloseTo(0.4);
  });
  test('a loss is a plus percent, in words that say the folder is bigger', () => {
    const f = verifiedFacts(v({ true_savings_bytes: -1000, compression_ratio: -0.25, total_stored_bytes: 12_500 }));
    expect(f.pct).toBe('+25.0%');
    expect(f.positive).toBe(false);
    expect(f.summary).toContain('costs');
    expect(f.summary).toContain('smaller without delta compression');
  });
  test('no original bytes gives no ratio', () => {
    expect(verifiedFacts(v({ total_original_bytes: 0 })).ratio).toBeNull();
  });
  test('the lines name the HEAD requests and both ratios', () => {
    const lines = verifiedLines(v({}), 0.8);
    expect(lines[0]).toContain('Verified with 5 HEAD requests');
    expect(lines.join(' ')).toContain('The deltas total 40.0% of the originals');
    expect(lines.join(' ')).toContain('said 80%');
  });
});

test('texts of the states', () => {
  expect(folderUri({ bucket: 'b', prefix: 'p' })).toBe('s3://b/p/');
  expect(scanningText(0)).toBe('Scan running on the server…');
  expect(scanningText(2000)).toBe('Scanning: 2,000 objects listed…');
  expect(noFolderHint({ bucket: 'b', min_deltas: 1 })).toBe('No folder in b has 1 or more delta. Lower the minimum or select a different bucket.');
  expect(distributionText(1, 4)).toBe('1 (25.0%)');
  expect(distributionText(3, 0)).toBe('3');
  expect(VERDICT_TONE.poor).toBe('bad');
});

test('a folder row says its facts, with and without a reference', () => {
  expect(folderLines(rep('poor', 4096))[1]).toBe('Stored: 4.0 KiB in deltas, reference 2.0 KiB');
  const none = folderLines(rep('no_reference', 10, { reference_bytes: null, ratio_median: null }));
  expect(none[0]).toContain('No reference to compare with');
  expect(none[1]).toContain('no reference');
});

describe('query and minimum', () => {
  test('the URL names a bucket and a minimum; a bad minimum is 3', () => {
    expect(parseCompressionQuery('?bucket=releases&min=10')).toEqual({ bucket: 'releases', min: 10 });
    expect(parseCompressionQuery('?min=0')).toEqual({ bucket: '', min: 3 });
    expect(parseCompressionQuery('?min=abc')).toEqual({ bucket: '', min: 3 });
    expect(parseCompressionQuery('?min=1001').min).toBe(3);
    expect(parseCompressionQuery('').min).toBe(3);
  });
  test('the minimum is a whole number from 1 to 1000', () => {
    expect(minDeltasError('1')).toBeUndefined();
    expect(minDeltasError('1000')).toBeUndefined();
    expect(minDeltasError('0')).toBeDefined();
    expect(minDeltasError('1001')).toBeDefined();
    expect(minDeltasError('2.5')).toBeDefined();
    expect(minDeltasError('')).toBeDefined();
  });
});
