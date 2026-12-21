import { readFileSync } from 'node:fs';
import { expect, test } from 'vitest';

// R3-07: a request names its bucket as an argument; the module bucket only holds UI state.
test('no S3 request in s3client reads the module bucket', () => {
  const src = readFileSync(new URL('../s3client.ts', import.meta.url), 'utf8');
  expect(src.match(/Bucket: activeBucket|= activeBucket\b|\?\? activeBucket/g)).toBeNull();
});

// R9-3: one factory makes every S3Client, so a check cannot be built with the SDK's default retries by accident.
test('s3client.ts builds an S3Client in one place', () => {
  const src = readFileSync(new URL('../s3client.ts', import.meta.url), 'utf8');
  expect(src.match(/new S3Client\(/g)).toHaveLength(1);
});
