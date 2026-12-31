import { useQuery } from '@tanstack/react-query';
import { getSyncStatus } from '../adminApi';
import { qk } from './keys';

const SYNC_REFRESH_MS = 15_000;

/** The sync health of this instance; read only while a sync bucket runs. */
export function useSyncStatus(enabled: boolean) {
  return useQuery({ queryKey: qk.syncStatus(), queryFn: getSyncStatus, enabled, refetchInterval: SYNC_REFRESH_MS });
}
