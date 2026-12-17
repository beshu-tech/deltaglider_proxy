/** src/pageTitle.ts (browser-tab titles). */
import assert from 'node:assert/strict';
import { test } from 'vitest';
import { pageHeading, pageTitle } from '../pageTitle';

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
  assert.equal(pageHeading('browser', 'releases', undefined, { folder: 'builds/1.60.0/' }), 'Objects in releases/builds/1.60.0');
  assert.equal(pageTitle('docs', '', undefined, { doc: 'Lifecycle rules' }), 'Lifecycle rules · Docs — DeltaGlider Proxy');
  assert.equal(pageHeading('docs', '', undefined, { doc: 'Lifecycle rules' }), 'Lifecycle rules');
  for (const v of ['browser', 'upload', 'docs', 'admin'] as const) {
    assert.ok(!pageHeading(v, 'releases').includes('DeltaGlider Proxy'), `${v}: the heading must not repeat the tab title`);
  }
});
