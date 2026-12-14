/**
 * A module-level cache that holds what one signed-in user saw must be empty
 * for the next user of the same tab: Sign Out does not reload the page. Every
 * credential change goes through `dropClient` (s3client.ts), which empties the
 * caches that register with `registerIdentityCache`.
 */
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join, relative } from 'node:path';
import { expect, test } from 'vitest';
import { disconnect } from '../s3client';
import { IDLE, recallSearch, rememberSearch, requestSearchStart, wantsSearchStart } from '../next/searchView';

test('a search of one user is gone for the next user of the tab', () => {
  rememberSearch('releases', 'v1/', 'linux', {
    ...IDLE,
    status: 'complete',
    matches: [{ key: 'v1/secret-linux.tar', size: 1, last_modified: '2026-01-01T00:00:00.000Z' }],
    scanned: 1,
  });
  requestSearchStart('releases', 'v1/', 'arm');
  expect(recallSearch('releases', 'v1/', 'linux')).not.toBeNull();
  disconnect();
  expect(recallSearch('releases', 'v1/', 'linux')).toBeNull();
  expect(wantsSearchStart('releases', 'v1/', 'arm')).toBe(false);
});

const SRC = join(__dirname, '..');

function sources(dir: string): string[] {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) return name === '__tests__' || name === 'test' ? [] : sources(path);
    return /\.tsx?$/.test(name) && !/\.test\.tsx?$/.test(name) ? [path] : [];
  });
}

/** Module-level collections that hold no data of a signed-in user, and why. */
const NOT_IDENTITY: Record<string, string> = {
  'useDirtySection.ts dirtyCounts': 'unsaved-edit counts of the open settings page',
  'useDirtySection.ts dirtyListeners': 'subscribers',
  'useDirtySection.ts applyHandlers': 'Apply callbacks of the mounted editors',
  'sectionVersionBus.ts listeners': 'subscribers',
  'hooks/useNow.ts listeners': 'subscribers',
  'ruleUid.ts untagged': 'ids of rule objects in memory, weakly held',
  'next/UsersPage.tsx NO_SELECTION': 'an empty read-only set',
};

test('every module-level cache is emptied on a change of identity, or says why it holds no user data', () => {
  const found: string[] = [];
  for (const path of sources(SRC)) {
    const text = readFileSync(path, 'utf8');
    // A mutable collection: constructed empty (a lookup table is built from a literal).
    for (const m of text.matchAll(/^(?:export )?(?:const|let) (\w+)(?::[^=]+)? = new (?:Map|Set|WeakMap|WeakSet)\b(?:<.*>)?\(\);?\s*$/gm)) {
      const name = `${relative(SRC, path)} ${m[1]}`;
      found.push(name);
      if (NOT_IDENTITY[name]) continue;
      expect(text, `${name} must be emptied on a change of identity`).toMatch(/registerIdentityCache\(/);
    }
  }
  expect(found).toEqual(expect.arrayContaining(Object.keys(NOT_IDENTITY)));
  expect(found.length).toBeGreaterThan(Object.keys(NOT_IDENTITY).length);
});

test('dropClient empties the registered caches', () => {
  const text = readFileSync(join(SRC, 's3client.ts'), 'utf8');
  expect(text).toMatch(/function dropClient\(\)[^}]*forgetIdentityCaches\(\)/s);
});
