/** The bucket scan queue rules (review A10, C5). */
import assert from 'node:assert/strict';
import { test } from 'vitest';
import { initialScanQueue, scanQueueReducer, scanRunEnd, type ScanQueueState } from '../scanQueue';

const queued = (...queue: string[]): ScanQueueState => ({ queue, notice: null });

test('the end of the head with an error moves on and keeps the error as the notice', () => {
  const next = scanQueueReducer(queued('a', 'b'), { type: 'ended', bucket: 'a', error: 'injected EIO' });
  assert.deepEqual(next.queue, ['b']);
  assert.match(next.notice ?? '', /a.*injected EIO/);
});

test('a completed head moves on and keeps no notice', () => {
  const next = scanQueueReducer(queued('a', 'b'), { type: 'ended', bucket: 'a', error: null });
  assert.deepEqual(next, queued('b'));
});

test('the end or a lost status of a bucket that is not the head changes nothing', () => {
  const state = queued('b', 'c');
  assert.equal(scanQueueReducer(state, { type: 'ended', bucket: 'a', error: 'cancelled' }), state);
  assert.equal(scanQueueReducer(state, { type: 'statusLost', bucket: 'a' }), state);
});

test('a lost status stops the queue with a notice', () => {
  const next = scanQueueReducer(queued('a', 'b'), { type: 'statusLost', bucket: 'a' });
  assert.deepEqual(next.queue, []);
  assert.match(next.notice ?? '', /a/);
});

test('how a scan run ended', () => {
  for (const status of ['queued', 'running', 'cancelling']) {
    assert.equal(scanRunEnd({ job_id: 1, status }), undefined, status);
  }
  assert.equal(scanRunEnd({ job_id: 1, status: 'completed', note: '4 objects' }), null);
  assert.equal(scanRunEnd({ job_id: 1, status: 'cancelled' }), 'the scan was cancelled');
  assert.equal(scanRunEnd({ job_id: 1, status: 'failed', note: 'LIST: 500' }), 'LIST: 500');
  assert.equal(scanRunEnd({ job_id: 1, status: 'failed' }), 'the scan ended as failed');
});

test('a failed start moves on with a notice', () => {
  const next = scanQueueReducer(queued('a', 'b'), { type: 'startFailed', bucket: 'a', error: '403' });
  assert.deepEqual(next.queue, ['b']);
  assert.match(next.notice ?? '', /403/);
});

test('replace, append, seed, stop and stopOne', () => {
  let s = scanQueueReducer(initialScanQueue, { type: 'seed', buckets: ['a'] });
  assert.deepEqual(s.queue, ['a']);
  s = scanQueueReducer(s, { type: 'seed', buckets: ['x'] });
  assert.deepEqual(s.queue, ['a'], 'seed fills an empty queue only');
  s = scanQueueReducer(s, { type: 'append', bucket: 'b' });
  s = scanQueueReducer(s, { type: 'append', bucket: 'b' });
  assert.deepEqual(s.queue, ['a', 'b']);
  s = scanQueueReducer(s, { type: 'stopOne', bucket: 'a' });
  assert.deepEqual(s.queue, ['b']);
  s = scanQueueReducer({ ...s, notice: 'old' }, { type: 'replace', buckets: ['c', 'd'] });
  assert.deepEqual(s, queued('c', 'd'));
  assert.deepEqual(scanQueueReducer(s, { type: 'stop' }), queued());
});
