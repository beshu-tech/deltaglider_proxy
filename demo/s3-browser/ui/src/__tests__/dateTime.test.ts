import { describe, expect, it } from 'vitest';
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { formatClock, formatDate, formatDateTime } from '../dateTime';

describe('dateTime', () => {
  const at = Date.UTC(2026, 11, 17, 0, 24, 5);
  it('shows the absolute date, the time and the zone', () => {
    expect(formatDateTime(at)).toMatch(/^Dec 1[67], 2026, \d{1,2}:24:05 [AP]M .+$/);
    expect(formatDateTime(new Date(at).toISOString())).toBe(formatDateTime(at));
  });
  it('shows a date alone and a clock with its zone', () => {
    expect(formatDate(at)).toMatch(/^Dec 1[67], 2026$/);
    expect(formatClock(at)).toMatch(/^\d{1,2}:24:05 [AP]M .+$/);
  });
  it('shows no value as a dash', () => {
    expect(formatDateTime(null)).toBe('—');
    expect(formatDateTime('not a date')).toBe('—');
  });
});

/** Every `.ts` and `.tsx` file of src/ that is not a test. */
function sources(dir: string): string[] {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) return name === '__tests__' || name === 'test' ? [] : sources(path);
    return /\.tsx?$/.test(name) && !/\.test\.tsx?$/.test(name) ? [path] : [];
  });
}

describe('one date format', () => {
  it('no file formats a date on its own', () => {
    const own = /toLocaleDateString|toLocaleTimeString|[Dd]ate\w*\)?\.toLocaleString|\bts\.toLocaleString|dateStyle:|timeStyle:|Intl\.DateTimeFormat|title=\{[^}]*toISOString/;
    const bad = sources(join(__dirname, '..')).filter((f) => !f.endsWith('dateTime.ts') && own.test(readFileSync(f, 'utf8')));
    expect(bad, 'use formatDateTime, formatDate or formatClock from src/dateTime.ts').toEqual([]);
  });
});
