// #212: the savings words and the one banner slot of the Objects screen. Pure.
import { describe, expect, test } from 'vitest';
import type { DeltaSummary } from '../deltaSummary';
import { isGating } from '../next/backendsView';
import { bucketSavingsText, objectsBanner, savingsCaption, type BannerInputs } from '../next/objectsView';

const NOW = Date.parse('2026-12-13T12:00:00Z');
const summary = (over: Partial<DeltaSummary> = {}): DeltaSummary => ({
  deltaCount: 3,
  referenceCount: 1,
  totalCount: 4,
  originalBytes: 10 * 1024 * 1024,
  storedBytes: 2 * 1024 * 1024,
  referenceBytes: 1024 * 1024,
  savingsPct: 80,
  scannedAt: '2026-12-13T09:00:00Z',
  estimated: false,
  loading: false,
  ...over,
});

describe('savings caption of a folder', () => {
  test('a snapshot shows the original size, the size on disk and the saving, each as an estimate, and the age of the scan', () => {
    expect(savingsCaption(summary(), 'app/', true, NOW)).toBe('With subfolders: ≈ 10.0 MiB · ≈ 2.0 MiB on disk · ≈ 80% saved · scanned 3h ago');
    // A snapshot that no write could change is not told apart from one a write changed: both say so.
    expect(savingsCaption(summary({ estimated: true }), 'app/', true, NOW)).toBe(savingsCaption(summary(), 'app/', true, NOW));
  });
  test('the bucket root has no snapshot line: its sizes come from the running counter', () => {
    expect(savingsCaption(summary(), '', true, NOW)).toBeNull();
  });
  // R7-5: the listing line above already gives the size of a folder that holds no subfolder.
  test('a folder with no subfolders never says "With subfolders", and keeps only a saving', () => {
    expect(savingsCaption(summary(), 'app/', false, NOW)).toBe('≈ 2.0 MiB on disk · ≈ 80% saved · scanned 3h ago');
    expect(savingsCaption(summary({ originalBytes: 1000, storedBytes: 1000 }), 'app/', false, NOW)).toBeNull();
  });
  test('no snapshot, or an empty one: no caption', () => {
    expect(savingsCaption(null, 'app/', true, NOW)).toBeNull();
    expect(savingsCaption(summary({ originalBytes: 0, storedBytes: 0 }), 'app/', true, NOW)).toBeNull();
  });
  // The cases of savings.ts: never 100, never negative.
  test.each([
    [1000, 1, '99% saved'],
    [1000, 0, '100% saved'],
    [1000, 1500, '0% saved'],
    [1000, 1000, '0% saved'],
    [1000, 995, '0% saved'],
  ])('original %i, stored %i: %s', (original, stored, words) => {
    const text = savingsCaption(summary({ originalBytes: original, storedBytes: stored }), 'app/', true, NOW)!;
    expect(text).toContain(`≈ ${words} · scanned`);
    if (stored > 0) expect(text).not.toMatch(/100%|-\d/);
  });
});

describe('savings of a bucket in the sidebar', () => {
  test('from the counter; nothing when nothing is saved or nothing is counted', () => {
    const counter = (logical_bytes: number, stored_bytes: number, approximate = false) => ({ logical_bytes, stored_bytes, object_count: 1, approximate });
    expect(bucketSavingsText(counter(1000, 200))).toBe('80% saved');
    expect(bucketSavingsText(counter(1000, 1))).toBe('99% saved');
    expect(bucketSavingsText(counter(1000, 1200))).toBeNull();
    expect(bucketSavingsText(counter(0, 0))).toBeNull();
    expect(bucketSavingsText(undefined)).toBeNull();
    expect(bucketSavingsText(null)).toBeNull();
    // A counter that no scan reconciled can be short: its saving is an estimate.
    expect(bucketSavingsText(counter(1000, 200, true))).toBe('≈ 80% saved');
  });
});

describe('the gating verdict (the server: HealthVerdict::is_gating)', () => {
  test('only unreachable and rejected credentials gate; erroring and no probe do not', () => {
    expect(isGating({ status: 'unreachable', detail: 'x', probed_at: 1 })).toBe(true);
    expect(isGating({ status: 'auth-rejected', detail: 'x', probed_at: 1 })).toBe(true);
    expect(isGating({ status: 'erroring', detail: 'x', probed_at: 1 })).toBe(false);
    expect(isGating({ status: 'healthy', probed_at: 1 })).toBe(false);
    expect(isGating(undefined)).toBe(false);
  });
});

describe('one banner slot, fixed precedence', () => {
  const none: BannerInputs = { backendDown: null, storage: null, writesBlocked: false, runningJobs: 0 };
  const down = { backend: 'hetzner-fsn1', status: 'unreachable' as const };
  const paused = { text: 'Uploads are paused: the disk is full.', paused: true };
  const filling = { text: 'The disk is filling up. Uploads will pause when it is full.', paused: false };

  test('nothing wrong: no banner', () => {
    expect(objectsBanner(none)).toBeNull();
  });
  test('backend down > storage paused > writes wait for a job > disk filling up > bulk job', () => {
    const all = { backendDown: down, storage: paused, writesBlocked: true, runningJobs: 2 };
    expect(objectsBanner(all)?.kind).toBe('backend-down');
    expect(objectsBanner({ ...all, backendDown: null })?.kind).toBe('storage');
    expect(objectsBanner({ ...all, backendDown: null, storage: filling })?.kind).toBe('writes-blocked');
    expect(objectsBanner({ ...none, storage: filling, runningJobs: 1 })?.kind).toBe('storage');
    expect(objectsBanner({ ...none, runningJobs: 1 })?.kind).toBe('bulk-job');
  });
  test('words: the backend by name and what fails; every banner ends with a full stop', () => {
    expect(objectsBanner({ ...none, backendDown: down })).toMatchObject({ text: 'The backend of this bucket, “hetzner-fsn1”, cannot be reached.', action: 'backends' });
    expect(objectsBanner({ ...none, backendDown: { backend: 'aws-dr', status: 'auth-rejected' } })?.text).toBe('The backend of this bucket, “aws-dr”, refuses the proxy’s credentials.');
    expect(objectsBanner({ ...none, storage: paused })).toMatchObject({ text: paused.text, action: 'storage' });
    expect(objectsBanner({ ...none, storage: filling })?.text).toBe(filling.text);
    expect(objectsBanner({ ...none, writesBlocked: true })?.text).toBe('Uploads and deletes in this bucket wait until its job ends.');
    expect(objectsBanner({ ...none, runningJobs: 1 })?.text).toBe('A bulk job is changing this bucket.');
  });
  test('the disk warning can be dismissed like the one in Settings; a pause cannot (R2-31)', () => {
    expect(objectsBanner({ ...none, storage: filling })?.dismissible).toBe(true);
    expect(objectsBanner({ ...none, storage: paused })?.dismissible).toBe(false);
  });
});
