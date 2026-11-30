/**
 * The compressed formats that the file browser warns about are exactly the
 * "Compressed archive" and "Compressed package" rows of the docs table.
 */
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, test } from 'vitest';
import { COMPRESSED_EXTENSIONS, compressedExtension, summarizeCompressed } from '../fileFormats';
import { rowMatchesFilter } from '../docsMarkdown';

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
    for (const r of compressed) expect(r.fit, r.exts.join(', ')).toBe('Poor');
    expect([...COMPRESSED_EXTENSIONS].sort()).toEqual(compressed.flatMap((r) => r.exts).sort());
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

test('summarizeCompressed counts the files and names the extensions, most frequent first', () => {
  expect(summarizeCompressed(['a.tar.gz', 'b.tgz', 'c.gz', 'd.zip', 'e.xz', 'f.TAR.GZ'])).toEqual({
    count: 5,
    extensions: ['gz', 'tgz', 'xz'],
  });
  expect(summarizeCompressed(['a.zip', 'b.iso'])).toEqual({ count: 0, extensions: [] });
});
