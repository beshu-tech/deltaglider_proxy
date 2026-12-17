/**
 * Browser review #11: a files-only session (access-key sign-in) may use the
 * bulk actions; the server authorizes each key with the user's permissions.
 */
import { describe, expect, test } from 'vitest';
import { deriveSessionCapabilities, hasSessionToEnd, showsFilesOnlyTip, showsSettingsEntry } from '../sessionCapabilities';

describe('deriveSessionCapabilities', () => {
  test('bulk actions for admin and files-only sessions, not signed-out', () => {
    expect(deriveSessionCapabilities({ valid: true, admin_gui: true }).canUseBulkActions).toBe(true);
    const filesOnly = deriveSessionCapabilities({ valid: true, admin_gui: false });
    expect(filesOnly.canUseBulkActions).toBe(true);
    expect(filesOnly.canFetchFullAdminConfig).toBe(false);
    expect(deriveSessionCapabilities({ valid: false, admin_gui: false }).canUseBulkActions).toBe(false);
  });
});

test('Sign Out is there only when a session can end: not in open access with no admin sign-in', () => {
  expect(hasSessionToEnd('open', false)).toBe(false);
  expect(hasSessionToEnd('open', true)).toBe(true);
  expect(hasSessionToEnd('iam', false)).toBe(true);
  expect(hasSessionToEnd('bootstrap', false)).toBe(true);
  expect(hasSessionToEnd(undefined, false)).toBe(true);
});

test('the files-only tip is for an access-key sign-in, not for open access', () => {
  const files = { signedInForFilesOnly: true };
  expect(showsFilesOnlyTip('iam', files, true)).toBe(true);
  expect(showsFilesOnlyTip('bootstrap', files, true)).toBe(true);
  expect(showsFilesOnlyTip('open', files, true)).toBe(false);
  expect(showsFilesOnlyTip('iam', { signedInForFilesOnly: false }, true)).toBe(false);
});

// R1-11: a user who is no administrator has nothing to sign in to: no tip that sends them to Settings.
test('the files-only tip is not shown to a user who is no administrator', () => {
  expect(showsFilesOnlyTip('iam', { signedInForFilesOnly: true }, false)).toBe(false);
});

// R1-10: Settings is an admin entry; a non-admin never sees it in the account menu.
test('the account menu offers Settings to an administrator only', () => {
  expect(showsSettingsEntry(true, 'browser', false)).toBe(true);
  expect(showsSettingsEntry(false, 'browser', false)).toBe(false);
  expect(showsSettingsEntry(false, 'docs', false)).toBe(false);
  expect(showsSettingsEntry(true, 'admin', false)).toBe(false);
  expect(showsSettingsEntry(true, 'browser', true)).toBe(false);
});
