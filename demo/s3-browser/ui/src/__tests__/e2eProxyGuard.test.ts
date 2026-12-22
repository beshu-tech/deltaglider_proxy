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

// Only e2e/fixtures.ts stops route handlers before a context closes (a handler still running then fails the test).
describe('e2e specs take `test` from e2e/fixtures.ts', () => {
  const importsTestFromPlaywright = (text: string) => /import\s*\{[^}]*\btest\b[^}]*\}\s*from\s*'@playwright\/test'/.test(text);
  const specsUnder = (dir: URL): string[] =>
    readdirSync(dir, { withFileTypes: true }).flatMap((e) => (e.isDirectory() ? specsUnder(new URL(`${e.name}/`, dir)) : e.name.endsWith('.spec.ts') ? [new URL(e.name, dir).pathname] : []));

  test('the check names a spec that imports test from Playwright', () => {
    expect(importsTestFromPlaywright("import { test, expect, type Page } from '@playwright/test';")).toBe(true);
    expect(importsTestFromPlaywright("import { test, expect } from './fixtures';")).toBe(false);
    expect(importsTestFromPlaywright("import { request } from '@playwright/test';")).toBe(false);
  });

  test('no e2e spec imports test from @playwright/test', () => {
    const specs = specsUnder(E2E_DIR);
    expect(specs.length).toBeGreaterThan(0);
    expect(specs.filter((f) => importsTestFromPlaywright(readFileSync(f, 'utf8')))).toEqual([]);
  });

  test('fixtures.ts stops the routes of a context and of a page before it closes', () => {
    const text = readFileSync(new URL('fixtures.ts', E2E_DIR), 'utf8');
    expect(text).toContain("unrouteAll(IGNORE_ERRORS)");
    expect(text).toContain('browser.newContext = ');
  });
});
