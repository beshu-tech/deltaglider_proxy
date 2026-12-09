import { cancelBulkJob, getBulkJob, startTransferJob } from '../adminApi';
import type { TransferJobApi } from '../bulkTransfer';

/** Pause between two reads of a running copy or move job. */
export const TRANSFER_POLL_MS = 1000;

/** The job API of the browser's copy and move (a test mocks this module to skip the pause). */
export const transferJobs: TransferJobApi = {
  start: startTransferJob,
  get: getBulkJob,
  cancel: cancelBulkJob,
  wait: (ms) => new Promise((resolve) => setTimeout(resolve, ms)),
};
