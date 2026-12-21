// UX r9 #15: a refusal (4xx) never offers Retry. Every Retry action of a toast asks mayRetry first.
import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import { test } from 'vitest';
import { ApiError } from '../errorHandling';
import { mayRetry, Refused } from '../next/retryOffer';

const api = (status: number, code?: string) => new ApiError('x', status, code);

test('a refusal offers no Retry; a failure that a repeat can clear does', () => {
  for (const s of [400, 401, 403, 404, 409, 412, 422]) assert.equal(mayRetry(api(s)), false, String(s));
  assert.equal(mayRetry(api(409, 'own_identity')), false);
  assert.equal(mayRetry(api(409, 'stale_version')), false);
  assert.equal(mayRetry(new Refused('refused')), false);
  for (const s of [0, 408, 425, 429, 500, 502, 503, 504]) assert.equal(mayRetry(api(s)), true, String(s));
  assert.equal(mayRetry(new Error('network')), true);
});

test('every Retry action of the next UI asks mayRetry in its file', () => {
  const dir = new URL('../next/', import.meta.url);
  const bad = readdirSync(dir)
    .filter((f) => /\.tsx?$/.test(f) && f !== 'retryOffer.ts')
    .filter((f) => {
      const text = readFileSync(new URL(f, dir), 'utf8');
      return /label: 'Retry'/.test(text) && !text.includes('mayRetry(');
    });
  assert.deepEqual(bad, []);
});
