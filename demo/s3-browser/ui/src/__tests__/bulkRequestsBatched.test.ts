// Cockroach scan 2026-10-10: bulk copy and move sent the whole selection as
// ONE request (no progress, no cancel, a loop of hours inside one HTTP
// request). Bulk copy, move and delete now start server jobs, only from the
// bulk runner (browser/useBulkActions.ts), which follows a copy or move job
// to its end (useS3Browser.bulk*.test.tsx prove it). This guard keeps a new
// caller from starting a bulk job outside the runner.
import { readFile, readdir } from 'node:fs/promises';
import { join } from 'node:path';
import { expect, test } from 'vitest';

async function sources(dir: string): Promise<string[]> {
  const out: string[] = [];
  for (const e of await readdir(dir, { withFileTypes: true })) {
    if (e.name === '__tests__' || e.name === 'test') continue;
    const p = join(dir, e.name);
    if (e.isDirectory()) out.push(...(await sources(p)));
    else if (/\.tsx?$/.test(e.name)) out.push(p);
  }
  return out;
}

test('only the bulk runner in browser/useBulkActions.ts starts bulk copy, move and delete jobs', async () => {
  const root = new URL('../', import.meta.url).pathname;
  const BULK_REQUEST = /\b(startTransferJob|startDeleteJob)\b/;
  const ALLOWED = ['src/adminApi/bulkObjects.ts', 'src/browser/useBulkActions.ts', 'src/browser/transferJobs.ts'];
  const hits: string[] = [];
  for (const f of await sources(root)) {
    const rel = f.replace(root, 'src/');
    if (ALLOWED.includes(rel)) continue;
    (await readFile(f, 'utf8')).split('\n').forEach((l, i) => {
      const t = l.trim();
      if (t.startsWith('//') || t.startsWith('*')) return;
      if (BULK_REQUEST.test(l)) hits.push(`${rel}:${i + 1}`);
    });
  }
  expect(hits).toEqual([]);
  // In the hook, the jobs start only inside the senders of the runner.
  const hook = await readFile(join(root, 'browser/useBulkActions.ts'), 'utf8');
  expect(hook).toMatch(/runBulk<DeleteJobOutcome>\('delete'[\s\S]{0,1500}startDeleteJob\(/);
  expect(await readFile(join(root, 'browser/transferJobs.ts'), 'utf8')).toMatch(/start: startTransferJob/);
  expect(hook).toMatch(/runTransferJob\(\s*action,[\s\S]{0,200}transferJobs,/);
  expect(hook).toMatch(/runBulk<BulkTransferOutcome>\(action[\s\S]{0,2500}runTransferJob\(/);
});
