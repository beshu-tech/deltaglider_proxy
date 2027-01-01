// Group C of the UX hunt (round 1): shared words, names and counts that both interfaces read.
import { describe, expect, test } from 'vitest';
import { derivedLimitRows, type DerivedLimits } from '../derivedLimits';
import { sessionPrincipal, userNamesOf } from '../components/sessionGroups';
import { ROWS_PER_PAGE, drawnRows, pagingNote } from '../next/objectsView';
import { CACHE_FIELDS } from '../next/systemView';
import { folderRowKey, objectRowKey, selectionNoun } from '../rowKey';
import { previewPlan } from '../next/preview';
import { identifierWords, operationWords } from '../words';

describe('identifiers in words (R1-71)', () => {
  test('an audit action reads as words, a suffix after a colon stays', () => {
    expect(identifierWords('browser_session_connect')).toBe('Browser session connect');
    expect(identifierWords('apply_config_section:admission')).toBe('Apply config section: admission');
  });
  test('an acronym of an audit action keeps its capitals, in any place of the name (R61-7)', () => {
    expect(identifierWords('iam_sync_mode_mismatch')).toBe('IAM sync mode mismatch');
    expect(identifierWords('iam_sync_held')).toBe('IAM sync held');
    expect(identifierWords('recover_db')).toBe('Recover DB');
    expect(identifierWords('s3_credentials_read')).toBe('S3 credentials read');
    expect(identifierWords('oidc_login_failed')).toBe('OIDC login failed');
    expect(identifierWords('rotate_oauth_secret')).toBe('Rotate OAuth secret');
    expect(identifierWords('config_apply:iam_users')).toBe('Config apply: iam_users');
    expect(identifierWords('user_create')).toBe('User create');
  });
  test('a request operation reads as what the user did', () => {
    expect(operationWords('put_object')).toBe('Upload object');
    expect(operationWords('get_object')).toBe('Download object');
    expect(operationWords('something_new')).toBe('Something new');
  });
});

describe('a session names the user (R1-72)', () => {
  const s = { id: 'a', ip: null, age_secs: 1, admin_gui: true, auth: 'iam', identity: 'AKDANA', current: false };
  test('the access key id becomes the user name; an unknown key stays as it is', () => {
    const names = userNamesOf([{ name: 'dana', access_key_id: 'AKDANA' }]);
    expect(sessionPrincipal(s, names).label).toBe('dana');
    expect(sessionPrincipal({ ...s, identity: 'AKOTHER' }, names).label).toBe('AKOTHER');
    expect(sessionPrincipal(s).label).toBe('AKDANA');
  });
});

describe('the words of a selection (R1-69)', () => {
  test('a folder is a folder, not an object', () => {
    expect(selectionNoun([folderRowKey('a/')])).toBe('1 folder');
    expect(selectionNoun([objectRowKey('a'), objectRowKey('b')])).toBe('2 objects');
    expect(selectionNoun([folderRowKey('a/'), objectRowKey('b')])).toBe('2 items');
    expect(selectionNoun([objectRowKey('b')])).toBe('1 object');
  });
});

describe('a long folder is drawn a page at a time (R1-75)', () => {
  test('1,350 rows draw one page; the cursor row is always drawn', () => {
    expect(drawnRows(1350, 1, -1)).toBe(ROWS_PER_PAGE);
    expect(drawnRows(1350, 2, -1)).toBe(2 * ROWS_PER_PAGE);
    expect(drawnRows(1350, 1, 500)).toBe(501);
    expect(drawnRows(30, 1, -1)).toBe(30);
  });
  test('the note counts what is drawn, and is absent when all is drawn', () => {
    expect(pagingNote(200, 1350)).toBe('Showing 200 of 1,350 entries');
    expect(pagingNote(30, 30)).toBeNull();
  });
});

describe('no two settings share a name (R1-65)', () => {
  test('the derived limits and the system fields differ even in letter case', () => {
    const limit = { bytes: 1, source: 'auto', detail: '' };
    const all = Object.fromEntries(['spool_budget', 'per_upload', 'total_multipart', 'max_object_size', 'delta_ceiling', 'delta_ceiling_encrypted', 'delta_ceiling_multipart', 'reference_cache'].map((k) => [k, limit]));
    const labels = [...derivedLimitRows(all as unknown as DerivedLimits).map((r) => r.label), ...CACHE_FIELDS.map((f) => f.label)].map((l) => l.toLowerCase());
    expect(new Set(labels).size).toBe(labels.length);
  });
});

describe('a file without a preview says why (R1-75)', () => {
  test('HTML, PDF, video and audio explain; a plain archive stays silent', () => {
    for (const key of ['a/index.html', 'a/b.pdf', 'a/c.mp4', 'a/d.mp3']) {
      const plan = previewPlan(key, 10);
      expect(plan.kind).toBe('none');
      expect(plan).toHaveProperty('text', expect.stringContaining('Download the file'));
    }
    expect(previewPlan('a/e.zip', 10)).toEqual({ kind: 'none' });
  });
});

describe('a meter does not repeat the status next to it (R1-68)', () => {
  const base = { scanned: 0, copied: 0, errors: 0, skipped: 0 } as const;
  test('a state with no counts is marked status-only; one with counts is not', async () => {
    const { deriveMeter } = await import('../jobsView');
    expect(deriveMeter({ ...base, status: 'cancelled' }).statusOnly).toBe(true);
    expect(deriveMeter({ ...base, status: 'queued' }).statusOnly).toBe(true);
    expect(deriveMeter({ ...base, status: 'failed' }).statusOnly).toBe(true);
    expect(deriveMeter({ ...base, status: 'cancelled', scanned: 40, copied: 12 }).statusOnly).toBe(false);
    expect(deriveMeter({ ...base, status: 'running', scanned: 5 }).statusOnly).toBeUndefined();
  });
});
