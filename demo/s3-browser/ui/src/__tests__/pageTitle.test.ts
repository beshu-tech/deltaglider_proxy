/** src/pageTitle.ts (browser-tab titles). */
import assert from 'node:assert/strict';
import { test } from 'vitest';
import { adminTabLabel, pageHeading, pageTitle } from '../pageTitle';

test('page titles', () => {
  // A fresh load has no bucket yet: never a bare "— DeltaGlider Proxy".
  assert.equal(pageTitle('browser', ''), 'Browse — DeltaGlider Proxy');
  assert.equal(pageTitle('browser', 'releases'), 'releases — DeltaGlider Proxy');
  assert.equal(pageTitle('upload', 'releases'), 'Upload to releases — DeltaGlider Proxy');
  assert.equal(pageTitle('admin', '', 'Users'), 'Users · Settings — DeltaGlider Proxy');
  assert.equal(pageTitle('admin', 'releases'), 'Settings — DeltaGlider Proxy');
  for (const v of ['browser', 'upload', 'docs', 'admin'] as const) {
    assert.ok(!pageTitle(v, '').startsWith('—'), `${v}: title must not start with a dash`);
  }
});

test('titles and headings name the open folder and the open document', () => {
  assert.equal(pageTitle('browser', 'releases', undefined, { folder: 'builds/1.60.0/' }), 'builds/1.60.0 · releases — DeltaGlider Proxy');
  assert.equal(pageHeading('browser', 'releases', { folder: 'builds/1.60.0/' }), 'Objects in releases/builds/1.60.0');
  assert.equal(pageTitle('docs', '', undefined, { doc: 'Lifecycle rules' }), 'Lifecycle rules · Docs — DeltaGlider Proxy');
  assert.equal(pageHeading('docs', '', { doc: 'Lifecycle rules' }), 'Lifecycle rules');
  for (const v of ['browser', 'upload', 'docs', 'admin'] as const) {
    assert.ok(!pageHeading(v, 'releases').includes('DeltaGlider Proxy'), `${v}: the heading must not repeat the tab title`);
  }
});

test('the admin tab title names the subject, the item or the page, and the dead ends', () => {
  const page = (name: string) => ({ kind: 'page' as const, route: { page: name } });
  assert.equal(adminTabLabel({ kind: 'missing' }, 'Run 3', 'Users', 'Groups'), 'Page not found');
  assert.equal(adminTabLabel(page('setup'), undefined, null, 'Setup'), 'Setup wizard');
  assert.equal(adminTabLabel(page('jobs'), 'Run 3', 'Users', 'Jobs'), 'Run 3');
  assert.equal(adminTabLabel(page('users'), undefined, 'ci-uploader', 'Users'), 'ci-uploader');
  assert.equal(adminTabLabel(page('users'), undefined, null, 'Users'), 'Users');
});
