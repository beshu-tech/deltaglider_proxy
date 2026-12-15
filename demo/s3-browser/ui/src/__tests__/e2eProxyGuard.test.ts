// A spec that reads PLAYWRIGHT_BASE_URL names ONE proxy, so with a proxy per worker (E2E_WORKERS above 1)
// it reaches the wrong one. A spec takes the proxy of its worker from `proxy` in e2e/fixtures.ts.
import { readdirSync, readFileSync } from 'node:fs';
import { describe, expect, test } from 'vitest';

const E2E_DIR = new URL('../../e2e/', import.meta.url);

/** The names of the specs whose text holds PLAYWRIGHT_BASE_URL (a comment counts: it teaches the same habit). */
const readers = (specs: Record<string, string>) => Object.keys(specs).filter((name) => specs[name].includes('PLAYWRIGHT_BASE_URL'));

describe('e2e specs reach the proxy of their worker', () => {
  test('the check names a spec that reads PLAYWRIGHT_BASE_URL', () => {
    expect(readers({ 'a.spec.ts': "const BASE = process.env.PLAYWRIGHT_BASE_URL ?? 'http://127.0.0.1:18600';", 'b.spec.ts': 'proxy.url' })).toEqual(['a.spec.ts']);
  });

  test('no e2e spec reads PLAYWRIGHT_BASE_URL', () => {
    const names = readdirSync(E2E_DIR).filter((f) => f.endsWith('.spec.ts'));
    expect(names.length).toBeGreaterThan(0);
    const specs = Object.fromEntries(names.map((f) => [f, readFileSync(new URL(f, E2E_DIR), 'utf8')]));
    expect(readers(specs)).toEqual([]);
  });
});
