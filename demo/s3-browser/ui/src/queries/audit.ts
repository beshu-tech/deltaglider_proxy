/**
 * The in-memory audit ring (read-only). The panel's auto-refresh switch sets
 * the poll interval; no retry, so a failure shows at once.
 */
import { useQuery } from '@tanstack/react-query';
import { fetchAudit } from '../adminApi';
import { qk } from './keys';

/** Twice the ring ceiling (100000 each, tuning.rs): the server cuts it to both rings, so the panel reads all of them. */
const AUDIT_LIMIT = 200_000;

export function useAuditLog(refetchInterval: number | false) {
  return useQuery({
    queryKey: qk.audit(AUDIT_LIMIT),
    queryFn: () => fetchAudit(AUDIT_LIMIT),
    refetchInterval,
    retry: false,
  });
}
