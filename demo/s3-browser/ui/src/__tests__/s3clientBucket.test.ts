import { readFileSync } from 'node:fs';
import { expect, test } from 'vitest';

// R3-07: a request names its bucket as an argument; the module bucket only holds UI state.
test('no S3 request in s3client reads the module bucket', () => {
  const src = readFileSync(new URL('../s3client.ts', import.meta.url), 'utf8');
  expect(src.match(/Bucket: activeBucket|= activeBucket\b|\?\? activeBucket/g)).toBeNull();
});
