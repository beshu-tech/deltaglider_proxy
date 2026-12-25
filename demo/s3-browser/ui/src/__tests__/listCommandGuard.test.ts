// r23 leftover: only s3client.ts builds a ListObjectsV2 command, and only listPage and listWithFacts do, so every list asks for url encoding.
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';

const SRC = join(__dirname, '..');
const sources = () => readdirSync(SRC, { recursive: true, encoding: 'utf8' }).filter((f) => /\.tsx?$/.test(f) && !f.includes('__tests__'));

test('no file but s3client.ts builds a ListObjectsV2 command', () => {
  const off = sources().filter((f) => f !== 's3client.ts' && /new ListObjects(?:V2)?Command\b/.test(readFileSync(join(SRC, f), 'utf8')));
  expect(off).toEqual([]);
});

test('s3client.ts builds it in two places, and the plain one adds the encoding type', () => {
  const text = readFileSync(join(SRC, 's3client.ts'), 'utf8');
  expect(text.match(/new ListObjectsV2Command\(/g)).toHaveLength(2);
  expect(text).toContain("EncodingType: 'url' as const");
});
