/**
 * External-identity (logged-in SSO users) read query.
 *
 * Read-only: identities are auto-provisioned on OAuth login; the UI only lists
 * them.
 */
import { useQuery } from '@tanstack/react-query';
import { getExternalIdentities, type ExternalIdentity } from '../adminApi';
import { qk } from './keys';

export function useExternalIdentities(opts?: { enabled?: boolean }) {
  return useQuery<ExternalIdentity[]>({
    queryKey: qk.externalIdentities.list(),
    queryFn: getExternalIdentities,
    enabled: opts?.enabled ?? true,
  });
}
