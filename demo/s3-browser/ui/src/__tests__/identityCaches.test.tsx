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

/** Module-level state that holds no data of a signed-in user, and why. */
const NOT_IDENTITY: Record<string, string> = {
  'adminApi/core.ts versionOf': 'the reader of the private version of a SectionRead, a function set once, no user data',
  'adminApi/core.ts makeRead': 'the private constructor of SectionRead, a function set once, no user data',
  's3client.ts busyWatchers': 'callbacks of the uploads that run now, removed when each upload ends, no user data',
  'kit/focus.ts pageControl': 'the last focused page control, a DOM node with no user data',
  'kit/focus.ts layerWatcher': 'the one MutationObserver of open dialogs, no user data',
  'kit/focus.ts anchors': 'a WeakMap of DOM nodes to their labels, no user data and no strong reference',
  'kit/focus.ts pressedButton': 'a flag for one task: a button press is running, no user data',
  'kit/focus.ts removed': 'the last control that left the page, a DOM node for 15 s, no user data',
  'useDirtySection.ts dirtyCounts': 'unsaved-edit counts of the open settings page',
  'useDirtySection.ts dirtyListeners': 'subscribers',
  'useDirtySection.ts applyHandlers': 'Apply callbacks of the mounted editors',
  'backendRecovery.ts epoch': 'a counter of the ends of outages, no data of a user',
  'next/heldRow.ts reads': 'a counter that numbers each held row of a confirm dialog, no user data',
  'next/heldRow.ts minter': 'the private constructor of Held, a function set once, no user data',
  'queries/rowWrites.ts makeNamed': 'the private constructor of Named, a function set once, no user data',
  'next/settingWrite.ts reads': 'a counter that numbers each read of a row dialog base, no user data',
  'backendRecovery.ts listeners': 'subscribers',
  'sessionSignal.ts listeners': 'subscribers',
  'hooks/useNow.ts listeners': 'subscribers',
  'hooks/useNow.ts timer': 'the timer of the subscribers',
  'ruleUid.ts untagged': 'ids of rule objects in memory, weakly held',
  'ruleUid.ts counter': 'a counter',
  'resourcePatternRows.ts rowIdCounter': 'a counter',
  'conditionPrefixRows.ts rowIdCounter': 'a counter',
  'components/permissionRows.ts permissionRowIdCounter': 'a counter',
  'components/bucketPolicyPayload.ts rowIdCounter': 'a counter',
  'kit/overlayStack.ts open': 'the close functions of the open dialogs and drawers, no user data',
  'useUrlRouter.ts askingDrop': 'the question in progress, no data of a user',
  'leaveGuard.ts dropGuards': 'the session-end guards of the mounted dialogs',
  'confirmBroker.ts asker': 'the answer callback of the mounted storage-confirm host, no user data',
  'leaveGuard.ts guards': 'the leave guards of the mounted pages',
  'sessionRelogin.ts handler': 'the mounted sign-in dialog',
  'sessionRelogin.ts pending': 'the prompt in progress',
  'sessionRelogin.ts declined': 'a flag, no data of a user',
  'sessionRelogin.ts accountLost': 'the app handler of a lost role, no data of a user',
  'components/admin/useAdminGate.ts handoff': 'a gate hands over to the next gate of one navigation, and clears itself',
  'components/admin/useAdminGate.ts signedInSide': 'a gate clears it when it unmounts, which a sign-out does',
  's3client.ts activeBucket': 'the signed-in identity: disconnect() empties it (identityQueryCache.test.tsx)',
  's3client.ts activeRegion': 'the signed-in identity: disconnect() keeps the proxy region, which is no user data',
  's3client.ts activeEndpoint': 'the signed-in identity: disconnect() empties it',
  's3client.ts activeAccessKeyId': 'the signed-in identity: disconnect() empties it',
  's3client.ts activeSecretAccessKey': 'the signed-in identity: disconnect() empties it',
  's3client.ts cachedClient': 'dropClient() resets it',
  's3client.ts cachedProbeClient': 'dropClient() resets it',
  's3client.ts signedAs': 'dropClient() sets it',
  's3client.ts listBucketsShared': 'dropClient() resets it',
  'components/Modal.tsx running': 'the open static dialogs that wait on their action, no user data',
  'chunkRecovery.ts reloading': 'a flag: a reload is under way, no data of a user',
  'proxyReach.ts down': 'a flag: the proxy answers or not, no data of a user',
  'proxyReach.ts failures': 'a counter of failed requests',
  'proxyReach.ts timer': 'the probe timer',
  'proxyReach.ts rawFetch': 'the unwrapped fetch function',
  'proxyReach.ts listening': 'a flag: the window events are bound',
  'proxyReach.ts listeners': 'subscribers',
};

/** The module-level state of a source: every `let`, and every lower-case collection (an UPPER_CASE one is a lookup table). */
export function stateOf(text: string): string[] {
  const out: string[] = [];
  for (const m of text.matchAll(/^(?:export )?let (\w+)\b/gm)) out.push(m[1]);
  for (const m of text.matchAll(/^(?:export )?const ([a-z]\w*)(?::[^=]+)? = (?:new (?:Map|Set|WeakMap|WeakSet|Array)\b|\[\s*\]|\{\s*\}|Object\.create\()/gm)) out.push(m[1]);
  return out;
}

/** True when a registerIdentityCache(...) call of the source names `name` in its body. */
export function emptiedOnChange(text: string, name: string): boolean {
  for (const m of text.matchAll(/registerIdentityCache\(/g)) {
    let depth = 0;
    for (let i = m.index! + m[0].length - 1; i < text.length; i++) {
      if (text[i] === '(') depth += 1;
      else if (text[i] === ')' && --depth === 0) {
        if (new RegExp(`\\b${name}\\b`).test(text.slice(m.index!, i))) return true;
        break;
      }
    }
  }
  return false;
}

test('the scan sees lets, arrays, objects and lower-case collections with arguments', () => {
  const text = ['let a = 0;', 'export let b: X | null = null;', 'const c = new Map<string, number>();', 'const d = new Set(["x"]);', 'const e: string[] = [];', 'const f = {};', 'const G = new Set(["x"]);', 'const h = { a: 1 };', '  let inner = 1;'].join('\n');
  expect(stateOf(text)).toEqual(['a', 'b', 'c', 'd', 'e', 'f']);
  const registered = 'const memory = new Map();\nlet pending = null;\nregisterIdentityCache(() => {\n  memory.clear();\n  helper(pending);\n});\nconst other = new Map();';
  expect([emptiedOnChange(registered, 'memory'), emptiedOnChange(registered, 'pending'), emptiedOnChange(registered, 'other')]).toEqual([true, true, false]);
});

test('every module-level cache is emptied on a change of identity, or says why it holds no user data', () => {
  const found: string[] = [];
  for (const path of sources(SRC)) {
    const text = readFileSync(path, 'utf8');
    for (const name of stateOf(text)) {
      const id = `${relative(SRC, path)} ${name}`;
      found.push(id);
      if (NOT_IDENTITY[id]) continue;
      expect(emptiedOnChange(text, name), `${id} must be emptied by a registerIdentityCache call, or named in NOT_IDENTITY with a reason`).toBe(true);
    }
  }
  expect(found, 'an entry of NOT_IDENTITY names state that is gone').toEqual(expect.arrayContaining(Object.keys(NOT_IDENTITY)));
  expect(found.length).toBeGreaterThan(Object.keys(NOT_IDENTITY).length);
});

test('dropClient empties the registered caches and, on a sign-out or another identity, the whole query cache', () => {
  const text = readFileSync(join(SRC, 's3client.ts'), 'utf8');
  expect(text).toMatch(/function dropClient\([^)]*\)[^}]*forgetIdentityCaches\(\)/s);
  expect(text).toMatch(/function dropClient\([^)]*\)[^}]*queryClient\.clear\(\)/s);
});

test('Sign Out and an expired session end in disconnect(), the one site that empties the query cache', () => {
  const app = readFileSync(join(SRC, 'App.tsx'), 'utf8');
  expect(app).toMatch(/const leaveSession = [^\n]*\n {4}disconnect\(\);/);
  expect(app).toMatch(/const endSession = async[\s\S]*?leaveSession\(after\);\n {4}return true;\n {2}\};/);
  expect(app).toMatch(/const handleLogout = \(\) => endSession\('sign-out'\)/);
  expect(app).toMatch(/const handleSessionExpired = async \(\) => \{[\s\S]*?void endSession\('sign-out', true\)/);
});

test('every function that changes the credentials goes through dropClient', () => {
  const text = readFileSync(join(SRC, 's3client.ts'), 'utf8');
  for (const fn of ['initFromSession', 'holdCredentials', 'disconnect']) {
    const body = new RegExp(`function ${fn}\\([^)]*\\)[^{]*\\{([\\s\\S]*?)\\n\\}`).exec(text)?.[1] ?? '';
    expect(body, fn).toMatch(/dropClient\(/);
  }
  // setCredentials switches the keys only through holdCredentials.
  expect(/function setCredentials\([^)]*\)[^{]*\{([\s\S]*?)\n\}/.exec(text)?.[1] ?? '').toMatch(/holdCredentials\(/);
  // disconnect() says a sign-out: it empties the cache whoever was signed in.
  expect(text).toMatch(/function disconnect\(\)[\s\S]*?dropClient\(true\)/);
});
