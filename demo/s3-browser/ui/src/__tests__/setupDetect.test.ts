import assert from 'node:assert/strict';
import { test } from 'vitest';
import { describeExistingSetup, hasOwnSettings, type BackendSummary } from '../setupDetect';

const fs = (name: string, path: string, extra: Partial<BackendSummary> = {}): BackendSummary => ({
  name,
  backend_type: 'filesystem',
  path,
  endpoint: null,
  region: null,
  force_path_style: null,
  ...extra,
});
const s3 = (name: string, endpoint: string, region: string, extra: Partial<BackendSummary> = {}): BackendSummary => ({
  name,
  backend_type: 's3',
  path: null,
  endpoint,
  region,
  force_path_style: true,
  ...extra,
});

test('hasOwnSettings: a fresh install has none; env values and defaults do not count', () => {
  const fresh = { admission: {}, access: {}, storage: {}, advanced: {} };
  assert.equal(hasOwnSettings(fresh, []), false);
  assert.equal(hasOwnSettings({ ...fresh, advanced: { listen_addr: '0.0.0.0:9000' } }, ['advanced.listen_addr']), false);
  assert.equal(hasOwnSettings({ ...fresh, advanced: { listen_addr: '0.0.0.0:9000' } }, []), true);
  const s3Default = { name: 'default', type: 's3', endpoint: 'http://minio:9000', region: 'us-east-1' };
  const envPaths = ['type', 'endpoint', 'region'].map((f) => `storage.backends[default].${f}`);
  assert.equal(hasOwnSettings({ ...fresh, storage: { backends: [s3Default] } }, []), true);
  assert.equal(hasOwnSettings({ ...fresh, storage: { backends: [s3Default] } }, envPaths), false);
  assert.equal(hasOwnSettings({ ...fresh, storage: { backends: [{ ...s3Default, path_style: 1 }] } }, envPaths), true);
  assert.equal(hasOwnSettings({ ...fresh, access: { iam_mode: 'declarative' } }, []), true);
  assert.equal(hasOwnSettings({ admission: { blocks: [] }, access: {}, storage: { default_backend: null }, advanced: {} }, []), false);
});

test('describeExistingSetup: configured as given; seeding', () => {
  assert.equal(describeExistingSetup([fs('default', './data')], false, null).configured, false);
  assert.equal(describeExistingSetup([fs('default', './data')], true, null).configured, true);
});

test('describeExistingSetup: named backends, S3 default (issue #92 item 20)', () => {
  // The wizard preselected Filesystem on an S3-backed proxy.
  const h = describeExistingSetup(
    [s3('hetzner-fsn1', 'http://127.0.0.1:29000', 'fsn1'), fs('local-disk', '/data/local')],
    true,
    'hetzner-fsn1',
  );
  assert.equal(h.configured, true);
  assert.equal(h.kind, 's3');
  assert.equal(h.s3Endpoint, 'http://127.0.0.1:29000');
  assert.equal(h.s3Region, 'fsn1');
  assert.equal(h.fsPath, '');
});

test('describeExistingSetup: default names a filesystem backend, its path carries over', () => {
  const local = describeExistingSetup([s3('a', 'http://x', 'r'), fs('b', '/srv/b')], false, 'b');
  assert.equal(local.kind, 'filesystem');
  assert.equal(local.fsPath, '/srv/b');
});

test('describeExistingSetup: no backends at all', () => {
  const none = describeExistingSetup([], false, null);
  assert.equal(none.configured, false);
  assert.equal(none.kind, null);
});
