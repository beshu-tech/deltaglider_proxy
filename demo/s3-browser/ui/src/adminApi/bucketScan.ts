// ─── Bucket scan (job kind `scan`) ─────────────────────────────────────
//
// A scan counts a bucket or folder and keeps its totals in the census. It is
// a job: it starts at `POST /jobs`, runs on the server, and stops like any
// job. `GET /usage/{bucket}` answers its result, its progress and its run.
import { adminJson } from './core';
import { JOBS_START_PATH, startJobRequest } from './bulkObjects';
import type { JobStarted } from './bulkObjects';
import { runJobAction } from './jobs';

/** Start a scan of the bucket or of folder `prefix` (ends in `/`), or join
 *  its active one: the run's id. */
export async function startBucketScan(bucket: string, prefix = ''): Promise<JobStarted> {
  return adminJson(JOBS_START_PATH, {
    method: 'POST',
    body: startJobRequest('scan', prefix ? { bucket, prefix } : { bucket }),
    context: 'Bucket scan start',
  });
}

/** Cancel a scan run, like any one-off run. */
export async function stopBucketScan(jobId: number): Promise<unknown> {
  return runJobAction(`maintenance:${jobId}`, 'cancel');
}
