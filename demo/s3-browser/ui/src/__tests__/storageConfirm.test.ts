// A config change that moves where stored objects are served: the texts, the header and the one confirm loop.
import { readdirSync, readFileSync } from 'node:fs';
import { join, relative } from 'node:path';
import { afterEach, describe, expect, test, vi } from 'vitest';
import { applyFullIamYaml, confirmHeaderMap, createBackend, createBucketOnBackend, deleteBackend, deleteUser, importBackup, validateFullIamYaml } from '../adminApi';
import { confirmLoop, registerStorageAsker, StorageAskCancelled, withStorageConfirm, type StorageAsk } from '../confirmBroker';
import { downgradeText, keepText } from '../encryptionDowngrade';
import { ConfirmableRefusal } from '../errorHandling';
import { coversText, encodeToken, storageChangeSentence, storageGroupCaption, storageGroupTitle, storageText, type StorageChange } from '../storageChange';

const row = (over: Partial<StorageChange>): StorageChange => ({
  class: 'bucket',
  subject: "bucket 'releases'",
  token: 'bucket:releases',
  covers: [],
  before: "backend 'hetzner-fsn1'",
  after: "backend 'local-disk'",
  confirmed: false,
  ...over,
});
const BUCKET = row({});
const REFUSAL = { applied: false, error: 'refused', storage_changes: [BUCKET], storage_confirm_all: 'all@d1' };

describe('the sentences', () => {
  test('each class says what moves and nothing names a header or a flag', () => {
    expect(storageChangeSentence(BUCKET)).toBe("Bucket 'releases' now maps to backend 'local-disk'. Before: backend 'hetzner-fsn1'. Objects it holds elsewhere are not served until it maps there again.");
    const removed = row({ class: 'backend', subject: "backend 'aws-dr'", token: 'backend:aws-dr', before: 'filesystem /d', after: 'is removed' });
    expect(storageChangeSentence(removed)).toMatch(/^Backend 'aws-dr' is removed\. Before: filesystem \/d\. Buckets that live there/);
    const added = row({ class: 'backend', subject: "backend 'aws-dr'", token: 'backend:aws-dr', before: 'not configured', after: 'is added (filesystem /d)', shadows: true });
    expect(storageChangeSentence(added)).toMatch(/The router asks it before the kept backends that sort after it/);
    const route = row({ class: 'default_route', subject: 'the default backend', token: 'route:default', before: "'a'", after: "'b'" });
    expect(storageChangeSentence(route)).toMatch(/^The default backend changes from 'a' to 'b'\./);
    expect(storageText([BUCKET, removed, added, route])).toMatch(/Nothing is deleted\.$/);
    expect(storageText([BUCKET, removed, added, route])).not.toMatch(/X-DGP|--confirm|header/i);
  });

  test('covers shows 20 items, then the count of the rest', () => {
    const many = row({ covers: Array.from({ length: 23 }, (_, i) => `b${i}`) });
    expect(coversText(many)).toBe(`${many.covers.slice(0, 20).join(', ')} and 3 more`);
  });
});

test('a downgrade that also moves is not called kept', () => {
  const d = { subject: 'releases', kind: 'bucket' as const, name: 'releases', before: 'aes256-gcm-proxy' };
  expect(downgradeText([d], [])).toMatch(/keep their encryption\.$/);
  expect(keepText([d, { ...d, served_elsewhere: true }], [BUCKET])).toBe('Objects that are stored now may not be readable after this change: see Stored Objects Not Served.');
  expect(downgradeText([{ ...d, served_elsewhere: true }], [BUCKET])).not.toMatch(/keep/);
});

describe('a row that loses the keys of stored objects', () => {
  test('a bucket at the same storage names the key and the legacy_key fix, not a migrate job', () => {
    const same = row({ unreadable_key_ids: ['k1'], same_storage: true });
    expect(storageChangeSentence(same)).toBe("Bucket 'releases' now maps to backend 'local-disk'. Before: backend 'hetzner-fsn1'. Its objects stay where they are, but the new mapping has no key for key id 'k1', so objects written under it are not readable until the bucket maps back. Nothing is deleted. To keep them readable, keep the old key as the bucket's legacy_key.");
    expect(storageChangeSentence(same)).not.toMatch(/elsewhere|migrate/);
  });

  test('a moved bucket adds the key ids', () => {
    expect(storageChangeSentence(row({ unreadable_key_ids: ['a', 'b'] }))).toMatch(/until it maps there again\. The new mapping has no key for key ids 'a', 'b'\.$/);
  });

  test('the group title and caption follow the rows: moved, key lost in place, or both', () => {
    const same = row({ unreadable_key_ids: ['k1'], same_storage: true });
    expect(storageGroupTitle([BUCKET])).toBe('Stored Objects Not Served');
    expect(storageGroupTitle([same])).toBe('Stored Objects Not Readable');
    expect(storageGroupTitle([BUCKET, same])).toBe('Stored Objects Not Served or Not Readable');
    expect(storageGroupCaption([same])).toBe('Tick every change to apply. Nothing is deleted: the objects stay where they are, but the new settings have no key to read them');
    expect(storageGroupCaption([BUCKET])).toMatch(/does not serve them from the new place$/);
    expect(storageText([same])).toMatch(/until the bucket maps back\. Nothing is deleted\. To keep them readable/);
    expect(storageText([same]).match(/Nothing is deleted/g)).toHaveLength(1);
    expect(keepText([{ subject: 'x', kind: 'bucket', name: 'x', before: 'aes', served_elsewhere: true }], [same])).toMatch(/see Stored Objects Not Readable\.$/);
  });

  test('a backend row says that the key leaves it', () => {
    const renamed = row({ class: 'backend', subject: "backend 'enc'", token: 'backend:enc', before: 'filesystem /p', after: "is renamed to 'plain'", unreadable_key_ids: ['k1'] });
    expect(storageChangeSentence(renamed)).toMatch(/Key id 'k1' leaves this backend: objects written under it are not readable until the key comes back\. Keep a copy of it, or keep it as the backend's legacy_key\.$/);
  });

  test('a default change to the same place names the key', () => {
    const route = { class: 'default_route' as const, subject: 'the default backend', token: 'route:default', before: "'enc'", after: "'plain'" };
    expect(storageChangeSentence(row({ ...route, unreadable_key_ids: ['k1'], same_storage: true }))).toMatch(/^The default backend changes from 'enc' to 'plain'\. Both point to the same place, but 'plain' has no key for key id 'k1'/);
    expect(storageChangeSentence(row({ ...route, unreadable_key_ids: ['k1'] }))).toMatch(/The new default has no key for key id 'k1'\.$/);
  });
});

describe('the header', () => {
  test('a token is percent-encoded outside the safe set, as the server encodes it', () => {
    expect(encodeToken('bucket:db-archive.v2_x')).toBe('bucket:db-archive.v2_x');
    expect(encodeToken('backend:a,b é')).toBe('backend:a%2Cb%20%C3%A9');
  });

  test('all@ wins over the surface tokens; tokens and downgrade subjects go encoded', () => {
    expect(confirmHeaderMap({ storageAll: 'all@d1', storageTokens: ['bucket:x'] })['X-DGP-Confirm-Storage-Change']).toBe('all@d1');
    expect(confirmHeaderMap({ storageTokens: ['bucket:x', 'backend:a,b'] })['X-DGP-Confirm-Storage-Change']).toBe('bucket:x,backend:a%2Cb');
    expect(confirmHeaderMap({ downgrades: ['a,b'], keyRemovals: ['k 1'] })).toEqual({
      'X-DGP-Confirm-Encryption-Downgrade': 'a%2Cb',
      'X-DGP-Confirm-Key-Removal': 'k%201',
    });
    expect(confirmHeaderMap({})).toEqual({});
  });
});

describe('the confirm loop', () => {
  let undo: (() => void) | null = null;
  afterEach(() => {
    undo?.();
    undo = null;
  });

  test('a returned refusal asks the host, then sends again with all@ and the base kept', async () => {
    const asks: StorageAsk[] = [];
    undo = registerStorageAsker(async (a) => {
      asks.push(a);
      return { storageAll: a.all, downgrades: [] };
    });
    const send = vi.fn(async (c: unknown) => (c && (c as { storageAll?: string }).storageAll ? { applied: true } : REFUSAL));
    const out = await confirmLoop(send, { downgrades: ['db-archive'] });
    expect(out.answer).toEqual({ applied: true });
    expect(asks).toHaveLength(1);
    expect(asks[0].rows).toEqual([BUCKET]);
    expect(send.mock.calls[1][0]).toEqual({ downgrades: ['db-archive'], storageAll: 'all@d1' });
    expect(out.confirm).toEqual({ downgrades: ['db-archive'], storageAll: 'all@d1' });
  });

  test('a thrown refusal is asked the same way', async () => {
    undo = registerStorageAsker(async (a) => ({ storageAll: a.all, downgrades: [] }));
    let n = 0;
    const answer = await withStorageConfirm(async () => {
      if (n++ === 0) throw new ConfirmableRefusal('refused', 409, REFUSAL);
      return 'done';
    });
    expect(answer).toBe('done');
  });

  test('no host or a cancel: the refusal is the answer, sent once', async () => {
    const send = vi.fn(async () => REFUSAL);
    expect(await withStorageConfirm(send)).toBe(REFUSAL);
    undo = registerStorageAsker(async () => null);
    expect(await withStorageConfirm(send)).toBe(REFUSAL);
    expect(send).toHaveBeenCalledTimes(2);
  });

  test('a refusal with downgrades only is asked too, with no all@ sent', async () => {
    const DOWN = { subject: 'releases', kind: 'bucket' as const, name: 'releases', before: 'aes256-gcm-proxy' };
    const asks: StorageAsk[] = [];
    undo = registerStorageAsker(async (a) => {
      asks.push(a);
      return { storageAll: a.all, downgrades: ['releases'] };
    });
    const send = vi.fn(async (c: unknown) => ((c as { downgrades?: string[] } | undefined)?.downgrades?.includes('releases') ? { applied: true } : { applied: false, encryption_downgrades: [DOWN] }));
    const out = await confirmLoop(send);
    expect(out).toEqual({ answer: { applied: true }, confirm: { downgrades: ['releases'] }, cancelled: false });
    expect(asks).toEqual([{ rows: [], all: undefined, downgrades: [DOWN], openAccess: null }]);
  });

  test('rows and downgrades in one refusal are one ask', async () => {
    const DOWN = { subject: 'releases', kind: 'bucket' as const, name: 'releases', before: 'aes256-gcm-proxy' };
    const asks: StorageAsk[] = [];
    undo = registerStorageAsker(async (a) => {
      asks.push(a);
      return { storageAll: a.all, downgrades: ['releases'] };
    });
    const send = vi.fn(async (c: unknown) => (c ? { applied: true } : { ...REFUSAL, encryption_downgrades: [DOWN] }));
    const out = await confirmLoop(send);
    expect(asks).toHaveLength(1);
    expect(out.confirm).toEqual({ storageAll: 'all@d1', downgrades: ['releases'] });
  });

  test('a cancel of a returned refusal answers cancelled; nothing lists: no ask', async () => {
    const ask = vi.fn(async () => null);
    undo = registerStorageAsker(ask);
    const send = vi.fn(async () => REFUSAL);
    expect(await confirmLoop(send)).toEqual({ answer: REFUSAL, confirm: undefined, cancelled: true });
    expect(send).toHaveBeenCalledTimes(1);
    const plain = { applied: false, error: 'other', storage_changes: [], encryption_downgrades: [] };
    expect(await confirmLoop(async () => plain)).toEqual({ answer: plain, confirm: undefined, cancelled: false });
    expect(ask).toHaveBeenCalledTimes(1);
  });

  test('a change that keeps moving stops asking after 3 rounds', async () => {
    const ask = vi.fn(async (a: StorageAsk) => ({ storageAll: a.all, downgrades: [] }));
    undo = registerStorageAsker(ask);
    expect(await withStorageConfirm(async () => REFUSAL)).toBe(REFUSAL);
    expect(ask).toHaveBeenCalledTimes(3);
  });
});

// Every write that can move where objects are served answers a refusal through the loop.
const SRC = join(__dirname, '..');
/** The text of `fn` in `file`: from its declaration to the first closing brace at the line start. */
function body(file: string, fn: string): string {
  const text = readFileSync(join(SRC, file), 'utf8');
  const start = text.search(new RegExp(`export (async )?function ${fn}\\b`));
  expect(start, `${fn} in ${file}`).toBeGreaterThanOrEqual(0);
  return text.slice(start, text.indexOf('\n}', start));
}
const WRITERS: Array<[string, string, RegExp]> = [
  ['applySection.ts', 'applySection', /withStorageConfirm\(\(c\) => putSection/],
  ['adminApi/backends.ts', 'createBucketOnBackend', /withStorageConfirm\(/],
  ['adminApi/backends.ts', 'createBackend', /withStorageConfirm\(/],
  ['adminApi/backends.ts', 'deleteBackend', /withStorageConfirm\(/],
  ['hooks/useSetupWizard.ts', 'useSetupWizard', /withStorageConfirm\(\(c\) => applySetup\(/],
  ['applySection.ts', 'dryRunSection', /confirmLoop\(\(c\) => validateSection</],
  ['next/settingWrite.ts', 'sectionListTarget', /return applySection\(qc, section, wrap\(value\), version\)/],
  ['hooks/useBackupImportExport.ts', 'useBackupImportExport', /withStorageConfirm\(\(c\) => importBackup\(file, mode, iam, node, c\)\)/],
  ['hooks/useBackupImportExport.ts', 'useBackupImportExport', /withStorageConfirm\(async \(c\) => importBackup\(await legacyBackupBody\(file\), 'iam-only', iam, 'keep', c\)\)/],
  ['next/SystemYamlDialogs.tsx', 'RestoreBackupDialog', /withStorageConfirm\(\(c\) => importBackup\(file, mode, iamPick, nodePick, c\)\)/],
  ['next/SystemYamlDialogs.tsx', 'RestoreBackupDialog', /withStorageConfirm\(async \(c\) => importBackup\(await legacyBackupBody\(file\), 'iam-only', iamPick, 'keep', c\)\)/],
  ['adminApi/users.ts', 'deleteUser', /withStorageConfirm\(\(c\) => adminRequest\(/],
  ['adminApi/core.ts', 'validateFullIamYaml', /confirmLoop\(\(c\) => adminJson/],
  ['adminApi/core.ts', 'applyFullIamYaml', /withStorageConfirm\(\(c\) => adminJson/],
];
test.each(WRITERS)('%s %s answers storage refusals through the confirm loop', (file, fn, pattern) => {
  expect(body(file, fn)).toMatch(pattern);
});

// Each request that a storage refusal can answer carries the confirmation headers.
const CLIENTS: Array<[string, string]> = [
  ['adminApi/core.ts', 'putSection'],
  ['adminApi/core.ts', 'validateSection'],
  ['adminApi/core.ts', 'applyConfigYaml'],
  ['adminApi/core.ts', 'validateConfigYaml'],
  ['adminApi/core.ts', 'applySetup'],
  ['adminApi/core.ts', 'validateSetup'],
  ['adminApi/core.ts', 'removeBootstrapCredentials'],
  ['adminApi/backends.ts', 'createBucketOnBackend'],
  ['adminApi/backends.ts', 'createBackend'],
  ['adminApi/backends.ts', 'deleteBackend'],
  ['adminApi/backup.ts', 'importBackup'],
  ['adminApi/core.ts', 'validateFullIamYaml'],
  ['adminApi/core.ts', 'applyFullIamYaml'],
];
test.each(CLIENTS)('%s %s takes the confirmation headers', (file, fn) => {
  expect(body(file, fn)).toMatch(/confirm\??: ConfirmHeaders/);
});

/** Every source file under src/, test files left out. */
function sources(dir = SRC): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((e) => {
    const p = join(dir, e.name);
    if (e.isDirectory()) return e.name === '__tests__' || e.name === 'test' ? [] : sources(p);
    return /\.tsx?$/.test(e.name) && !/\.test\.tsx?$/.test(e.name) ? [p] : [];
  });
}

test('only dryRunSection sends a section dry run, so every dry run answers storage rows through the host', () => {
  const callers = sources()
    .filter((f) => /\bvalidateSection\s*(<[^>]*>)?\(/.test(readFileSync(f, 'utf8').replace(/export async function validateSection/, '')))
    .map((f) => relative(SRC, f));
  expect(callers).toEqual(['applySection.ts']);
});

/** The code of `file` without comments. */
const code = (f: string) => readFileSync(f, 'utf8').replace(/\/\*[\s\S]*?\*\//g, '').replace(/^\s*\/\/.*$/gm, '');
/** Files (relative to src/) that call `fn(`, its own declaration left out. */
function callersOf(fn: string): string[] {
  return sources()
    .filter((f) => new RegExp(`\\b${fn}\\s*(<[^>]*>)?\\(`).test(code(f).replace(new RegExp(`export (async )?function ${fn}\\b`), '')))
    .map((f) => relative(SRC, f))
    .sort();
}

// A new caller of the broker joins these lists, so its cancel is checked by a reviewer and a test.
test.each([
  ['confirmLoop', ['adminApi/core.ts', 'applySection.ts', 'confirmBroker.ts']],
  ['dryRunSection', ['components/BackendsPanel.tsx', 'components/BucketEncryptionGroup.tsx', 'next/BackendsPage.tsx', 'next/reviewedWrite.ts', 'useSectionEditor.ts']],
  ['withStorageConfirm', ['adminApi/backends.ts', 'adminApi/core.ts', 'adminApi/users.ts', 'applySection.ts', 'components/CredentialsModePanel.tsx', 'hooks/useBackupImportExport.ts', 'hooks/useSetupWizard.ts', 'next/CredentialsPage.tsx', 'next/SystemYamlDialogs.tsx']],
])('the callers of %s are known', (fn, files) => {
  expect(callersOf(fn)).toEqual(files);
});

test('every reader of a dry run stops on a closed confirm host', () => {
  for (const file of callersOf('dryRunSection')) {
    expect(code(join(SRC, file)), file).toMatch(/\bcancelled\b/);
  }
});

describe('a cancel of a refused backend or bucket write', () => {
  const DOWN = { subject: 'releases', kind: 'bucket', name: 'releases', before: 'aes256-gcm-proxy' };
  afterEach(() => vi.unstubAllGlobals());
  test.each([
    ['createBackend', () => createBackend({ name: 'aws-dr', type: 'filesystem', path: '/d' } as never)],
    ['deleteBackend', () => deleteBackend('aws-dr')],
    ['createBucketOnBackend', () => createBucketOnBackend('releases', 'aws-dr')],
  ])('%s stops with StorageAskCancelled, the silent stop of its callers', async (_name, call) => {
    const refused = { success: false, error: 'refused', encryption_downgrades: [DOWN] };
    vi.stubGlobal('fetch', vi.fn(async () => new Response(JSON.stringify(refused), { status: 422, headers: { 'content-type': 'application/json' } })));
    const undo = registerStorageAsker(async () => null);
    const err = await call().then(() => 'resolved', (e: unknown) => e);
    undo();
    expect(err).toBeInstanceOf(StorageAskCancelled);
  });
});

describe('an IAM write that removes every user of an open server', () => {
  const OPENS = { error: 'refused', open_access: { token: 'open', level: 'open', before: 'open-without-users', after: 'open' } };
  afterEach(() => vi.unstubAllGlobals());
  const calls = [
    ['deleteUser', () => deleteUser({ id: 7, version: 'v1' }, { groups: [], identities: [] })],
    ['validateFullIamYaml', () => validateFullIamYaml('access: {}')],
    ['applyFullIamYaml', () => applyFullIamYaml('access: {}', 'v1')],
    ['importBackup iam-only', () => withStorageConfirm((c) => importBackup({ users: [] }, 'iam-only', 'replace', 'keep', c))],
  ] as const;
  /** A server that refuses until the open-access token comes back. */
  const server = () => vi.fn(async (_url: string, init?: RequestInit) => {
    const sent = new Headers(init?.headers).get('X-DGP-Confirm-Open-Access');
    return sent === 'open'
      ? new Response(JSON.stringify({ success: true, users_created: 0, users_updated: 0, users_deleted: 0 }), { status: 200, headers: { 'content-type': 'application/json' } })
      : new Response(JSON.stringify(OPENS), { status: 409, headers: { 'content-type': 'application/json' } });
  });
  test.each(calls)('%s asks the host and sends the open-access token after the tick', async (_name, call) => {
    const fetch = server();
    vi.stubGlobal('fetch', fetch);
    const asks: StorageAsk[] = [];
    const undo = registerStorageAsker(async (ask) => (asks.push(ask), { storageAll: undefined, downgrades: [], openAccess: ask.openAccess?.token }));
    await call();
    undo();
    expect(asks.map((a) => a.openAccess?.token)).toEqual(['open']);
    expect(fetch).toHaveBeenCalledTimes(2);
  });
  test.each(calls)('%s stops with StorageAskCancelled when the host is closed', async (_name, call) => {
    vi.stubGlobal('fetch', server());
    const undo = registerStorageAsker(async () => null);
    const err = await call().then(() => 'resolved', (e: unknown) => e);
    undo();
    expect(err).toBeInstanceOf(StorageAskCancelled);
  });
  test('the IAM import dry run hands its tick to the apply', async () => {
    const fetch = server();
    vi.stubGlobal('fetch', fetch);
    const undo = registerStorageAsker(async (ask) => ({ storageAll: undefined, downgrades: [], openAccess: ask.openAccess?.token }));
    const plan = await validateFullIamYaml('access: {}');
    undo();
    await applyFullIamYaml('access: {}', 'v1', plan.confirm);
    expect(fetch).toHaveBeenCalledTimes(3);
  });
});

// R26-2: the hint and the dialog read one source, so no kind of group can name a title that is not on screen.
test.each([
  ['served elsewhere', [BUCKET]],
  ['same storage', [{ ...BUCKET, same_storage: true }]],
  ['both', [BUCKET, { ...BUCKET, same_storage: true }]],
])('the hint of a group that is %s names the title of that group', (_kind, rows) => {
  const hint = keepText([{ subject: 'x', kind: 'bucket', name: 'x', before: 'aes', served_elsewhere: true }], rows);
  expect(hint).toBe(`Objects that are stored now may not be readable after this change: see ${storageGroupTitle(rows)}.`);
});
