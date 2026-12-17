import { describe, expect, test } from 'vitest';
import { adminTarget } from '../next/settingsNav';
import { nextInterfaceUrl } from '../nextSwitch';
import { parseBrowserLocation } from '../urlState';

const browser = parseBrowserLocation('/_/browse/releases/nightly/', '');
const none = parseBrowserLocation('/_/browse', '');
const place = (p: Partial<Parameters<typeof nextInterfaceUrl>[0]>) => ({ view: 'browser' as const, browser, target: null, search: '', here: '/_/browse/releases/nightly/', ...p });

describe('nextInterfaceUrl', () => {
  test('the browser opens the Objects screen of the same place', () => {
    expect(nextInterfaceUrl(place({}))).toBe('/_/browse/releases/nightly/?ui=next');
  });

  test('an upload opens Objects in its bucket', () => {
    expect(nextInterfaceUrl(place({ view: 'upload' }))).toBe('/_/browse/releases/?ui=next');
  });

  test('the docs keep their path', () => {
    expect(nextInterfaceUrl(place({ view: 'docs', here: '/_/docs/configuration' }))).toBe('/_/docs/configuration?ui=next');
  });

  test('a settings page that the new interface has keeps its path and query', () => {
    const target = adminTarget('access/users/dana');
    expect(nextInterfaceUrl(place({ view: 'admin', target, search: '?q=x', here: '/_/admin/access/users/dana?q=x' }))).toBe('/_/admin/access/users/dana?q=x&ui=next');
  });

  test('an old admin address opens its canonical page', () => {
    const target = adminTarget('users');
    expect(target.kind === 'page' && target.canonical).toBeTruthy();
    expect(nextInterfaceUrl(place({ view: 'admin', target, here: '/_/admin/users' }))).toMatch(/^\/_\/admin\/access\/users\?ui=next$/);
  });

  test('an admin page with no new version opens the nearest page, else Objects', () => {
    const missing = adminTarget('storage/nothing-here');
    expect(missing.kind).toBe('missing');
    const url = nextInterfaceUrl(place({ view: 'admin', target: missing, here: '/_/admin/storage/nothing-here' }));
    expect(url).toMatch(/^\/_\/admin\/.+\?ui=next$/);
    expect(nextInterfaceUrl(place({ view: 'admin', browser: none, target: { kind: 'missing', path: 'x', nearest: null } }))).toBe('/_/browse?ui=next');
  });
});
