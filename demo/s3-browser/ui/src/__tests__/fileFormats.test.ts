/**
 * The compressed formats that the file browser warns about are exactly the
 * "Compressed archive" and "Compressed package" rows of the docs table.
 */
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, test } from 'vitest';
import { COMPRESSED_EXTENSIONS, DELTA_TRIED_COMPRESSED, compressedExtension, summarizeCompressed } from '../fileFormats';
import { rowMatchesFilter } from '../docTables';
import { DELTA_FIT_FENCE, parseDeltaFit } from '../docFigures';

const DOC = join(__dirname, '..', '..', '..', '..', '..', 'docs', 'product', 'reference', 'file-formats.md');

interface Row {
  exts: string[];
  kind: string;
  industries: string[];
  fit: string;
}

const cellsOf = (line: string) => line.replace(/^\||\|$/g, '').split('|').map((c) => c.trim());

function formatRows(): Row[] {
  const rows: Row[] = [];
  let header: string[] | null = null;
  for (const line of readFileSync(DOC, 'utf8').split('\n')) {
    if (line.startsWith('| Extension |')) {
      header = cellsOf(line);
      continue;
    }
    if (!header || line.startsWith('|---')) continue;
    if (!line.startsWith('|')) break;
    const cells = cellsOf(line);
    const cell = (name: string) => cells[header!.indexOf(name)];
    const exts = cell('Extension').split('`').filter((t) => t.startsWith('.')).map((t) => t.slice(1).toLowerCase());
    rows.push({ exts, kind: cell('Kind'), industries: cell('Industry').split(',').map((i) => i.trim()), fit: cell('Delta fit') });
  }
  return rows;
}

// The Industry filter offers these; a new one is a deliberate edit here.
const INDUSTRIES = [
  'General', 'Software', 'Mobile', 'Games', '3D and VFX', 'Architecture and CAD', 'Geospatial', 'AI and ML',
  'Science and health', 'Media', 'Embedded and IoT', 'Data', 'Office', 'Security',
];

describe('the compressed formats list', () => {
  test('matches the compressed rows of the docs table', () => {
    const rows = formatRows();
    expect(rows.length).toBeGreaterThan(100);
    const compressed = rows.filter((r) => r.kind === 'Compressed archive' || r.kind === 'Compressed package');
    for (const r of compressed) expect(['Poor', 'Depends'], r.exts.join(', ')).toContain(r.fit);
    expect([...COMPRESSED_EXTENSIONS].sort()).toEqual(compressed.flatMap((r) => r.exts).sort());
    // The compressed types tried by default are the one-part Depends rows.
    const tried = compressed.filter((r) => r.fit === 'Depends').flatMap((r) => r.exts).filter((e) => !e.includes('.'));
    expect([...DELTA_TRIED_COMPRESSED].sort()).toEqual(tried.sort());
  });

  test('every row names known industries', () => {
    for (const r of formatRows()) {
      for (const i of r.industries) expect(INDUSTRIES, r.exts.join(', ')).toContain(i);
    }
  });

  test('every multi-part extension ends in a listed one', () => {
    for (const ext of COMPRESSED_EXTENSIONS.filter((e) => e.includes('.'))) {
      expect(COMPRESSED_EXTENSIONS).toContain(ext.slice(ext.lastIndexOf('.') + 1));
    }
  });

  test('a filter finds a row by extension or by name', () => {
    const lines = readFileSync(DOC, 'utf8').split('\n').filter((l) => l.startsWith('| `'));
    expect(lines.filter((l) => rowMatchesFilter(l, 'tgz'))).toHaveLength(1);
    expect(lines.filter((l) => rowMatchesFilter(l, 'debian')).length).toBeGreaterThan(0);
    expect(lines.filter((l) => rowMatchesFilter(l, 'docx word'))).toHaveLength(1);
  });
});

describe('compressedExtension', () => {
  test.each([
    ['releases/v1/app.tar.gz', 'gz'],
    ['A.TGZ', 'tgz'],
    ['pkg/foo_1.0_amd64.deb', 'deb'],
    ['x/backup.tar.zst', 'zst'],
    ['snapshot.7z', '7z'],
    ['app.zip', null],
    ['app.tar', null],
    ['image.jpg', null],
    ['.gz', null],
    ['gz', null],
    ['folder.gz/readme', null],
  ])('%s → %s', (key, ext) => {
    expect(compressedExtension(key)).toBe(ext);
  });
});

const whole = (key: string) => ({ key, storageType: 'passthrough' });

test('summarizeCompressed counts the compressed files stored whole, most frequent first', () => {
  expect(
    summarizeCompressed([whole('a.tar.gz'), whole('b.tgz'), whole('c.gz'), whole('d.zip'), whole('e.xz'), whole('f.TAR.GZ')]),
  ).toEqual({ count: 5, extensions: ['gz', 'tgz', 'xz'] });
  expect(summarizeCompressed([whole('a.zip'), whole('b.iso')])).toEqual({ count: 0, extensions: [] });
});

test('a gzip file stored as a delta (rsyncable, or the baseline) does not count', () => {
  const objects = [{ key: 'a.tar.gz', storageType: 'delta' }, { key: 'b.tar.gz', storageType: 'delta' }, whole('c.tar.gz')];
  expect(summarizeCompressed(objects)).toEqual({ count: 1, extensions: ['gz'] });
});

test('with no listed facts, only types the proxy never tries count', () => {
  expect(summarizeCompressed([{ key: 'a.gz' }, { key: 'b.tgz' }, { key: 'c.xz' }, { key: 'd.deb' }])).toEqual({
    count: 2,
    extensions: ['deb', 'xz'],
  });
});

test('the best-vs-worst figure shows only Good formats as best and Poor formats as worst', () => {
  const doc = readFileSync(DOC, 'utf8');
  const fence = new RegExp('```' + DELTA_FIT_FENCE + '\\n([\\s\\S]*?)```').exec(doc);
  expect(fence, 'the page has a delta-fit figure').not.toBeNull();
  const fig = parseDeltaFit(fence![1]);
  const fitOf = new Map(formatRows().flatMap((r) => r.exts.map((e) => [e, r.fit] as const)));
  for (const [side, fit] of [['good', 'Good'], ['poor', 'Poor']] as const) {
    for (const ext of fig.groups[side].flatMap((g) => g.exts)) {
      expect(fitOf.get(ext.replace(/^\./, '')), `${ext} on the ${side} side`).toBe(fit);
    }
  }
});
