import { describe, expect, it } from 'vitest';
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';

function sources(dir: string): string[] {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) return name === '__tests__' || name === 'test' ? [] : sources(path);
    return /\.tsx?$/.test(name) && !/\.test\.tsx?$/.test(name) ? [path] : [];
  });
}

const SRC = join(__dirname, '..');
const read = (f: string) => readFileSync(f, 'utf8');

describe('every relative time carries its absolute time', () => {
  // A screen file shows a relative time only through <RelativeTime> or agoWithDate (src/dateTime.ts), which add the absolute time.
  it('no screen file calls relativeTime or agoText on its own', () => {
    const own = /\b(relativeTime|agoText)\(/;
    const bad = sources(SRC).filter((f) => f.endsWith('.tsx') && !f.endsWith('RelativeTime.tsx') && own.test(read(f)));
    expect(bad, 'use <RelativeTime> or agoWithDate from src/dateTime.ts').toEqual([]);
  });
  it('no screen file builds "… ago" from a duration', () => {
    const bad = sources(SRC).filter((f) => f.endsWith('.tsx') && /formatDuration\([^)]*\)\}? ago/.test(read(f)));
    expect(bad, 'use <RelativeTime> or agoWithDate from src/dateTime.ts').toEqual([]);
  });
});

describe('relative times inside a sentence', () => {
  // These view models write a relative time into a sentence; each sentence is a caption, not a cell. A new file must use RelativeTime or agoWithDate.
  const SENTENCE_FILES = [
    'dateTime.ts', 'folderSize.ts', 'metricsFreshness.ts', 'next/dashboardView.ts', 'next/eventLogView.ts', 'next/jobRunsView.ts',
    'next/objectsView.ts', 'next/rulesView.ts', 'next/verifyPageView.ts', 'utils.ts',
  ];
  it('only the listed view models call relativeTime', () => {
    const found = sources(SRC)
      .filter((f) => f.endsWith('.ts') && /\brelativeTime\(/.test(read(f)))
      .map((f) => f.slice(SRC.length + 1))
      .sort();
    expect(found).toEqual([...SENTENCE_FILES].sort());
  });
});
