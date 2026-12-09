// The server side of the browser's copy and move jobs for hook tests:
// `POST /jobs` starts job 4, each read of it waits for the test's answer.
import { json, type RecordedRequest } from './fetchMock';
import type { MaintenanceJobView } from '../maintenanceStatus';

type Http = {
  on: (method: string, path: string, reply: Response | ((req: RecordedRequest) => () => Promise<Response>)) => unknown;
  callsTo: (method: string, path: string) => RecordedRequest[];
};

export const JOBS_START = '/_/api/admin/jobs';
const JOB_READ = '/_/api/admin/objects/jobs/4';
const JOB_CANCEL = '/_/api/admin/objects/jobs/4/cancel';

type TransferItem = { source_key: string; relative: string; replace?: boolean };
type StartBody = {
  kind: string;
  params: { source_bucket: string; dest_bucket: string; dest_prefix: string; items: TransferItem[]; no_overwrite?: boolean };
};

/** A job view of `kind` with `over` on top. */
export function jobView(kind: string, over: Partial<MaintenanceJobView> = {}): MaintenanceJobView {
  return {
    id: 4,
    kind,
    bucket: 'releases',
    status: 'running',
    phase: 'copying',
    objects_total: null,
    objects_done: 0,
    objects_skipped: 0,
    objects_failed: 0,
    bytes_done: 0,
    percent: null,
    triggered_by: 'dana',
    created_at: 0,
    started_at: 1,
    finished_at: null,
    ...over,
  };
}

/**
 * Mock the job routes on `http`. `starts` holds each start request's body;
 * `reads` holds a function per pending read that answers it (a view, or a
 * Response for an error). A start answers `start` (202 by default).
 */
export function transferJobServer(http: Http, start?: () => Response) {
  const starts: StartBody[] = [];
  const reads: ((answer: MaintenanceJobView | Response, failures?: unknown[]) => void)[] = [];
  http.on('POST', JOBS_START, (req) => () => {
    starts.push(req.body as StartBody);
    return Promise.resolve(start ? start() : json({ job_id: 4, id: 'maintenance:4' }, 202));
  });
  http.on('POST', JOB_CANCEL, json({ status: 'cancelling' }));
  // A one-argument responder: `mockFetch` calls it per request.
  http.on('GET', JOB_READ, (_req) => () =>
    new Promise<Response>((resolve) => {
      reads.push((answer, failures = []) =>
        resolve(answer instanceof Response ? answer : json({ job: answer, failures })),
      );
    }),
  );
  return {
    starts,
    reads,
    /** Answer the newest pending read. */
    answer(view: MaintenanceJobView | Response, failures?: unknown[]) {
      reads[reads.length - 1](view, failures);
    },
    cancels: () => http.callsTo('POST', JOB_CANCEL).length,
  };
}
