import { useQuery } from '@tanstack/react-query';
import { getUsage } from '../adminApi';
import { bucketPolicyFor } from '../bucketPolicyLookup';
import type { UploadLimits } from '../uploadPrecheck';
import { useAdminConfig } from './config';
import { counterOf } from '../usageCounter';
import { qk } from './keys';
import { useStorageStatus } from './storageStatus';

/**
 * The server's write limits for uploads into `bucket`: the largest file (every
 * session reads it from the storage status), the bucket quota and its used
 * bytes (admin sessions only: those reads are admin API; `enabled: false`
 * leaves them unknown). The server still enforces. A paused upload is never
 * a limit here: only a real refusal says so. `statusEnabled: false`: no read at all.
 */
export function useUploadLimits(bucket: string, enabled: boolean, statusEnabled = true): UploadLimits {
  const { data: config } = useAdminConfig({ enabled });
  const { data: status } = useStorageStatus(statusEnabled);
  const quota = enabled ? bucketPolicyFor(config, bucket)?.quota_bytes ?? null : null;
  const { data: usage } = useQuery({
    queryKey: qk.bucketUsage(bucket),
    queryFn: () => getUsage(bucket),
    enabled: enabled && quota != null && !!bucket,
    staleTime: 15_000,
  });
  return {
    maxObjectSize: status?.largest_file ?? null,
    quotaBytes: quota,
    usedBytes: usage ? (counterOf({ object_count: usage.object_count ?? 0, logical_bytes: usage.logical_bytes ?? 0, stored_bytes: usage.stored_bytes ?? 0, never_scanned: usage.never_scanned ?? true, scan: usage.scan })?.stored_bytes ?? null) : null,
  };
}
