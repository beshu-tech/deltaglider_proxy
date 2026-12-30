// The lists a delete dialog names, read only while `enabled` (the dialog is open).
import type { AuthProvider } from '../adminApi';
import { CASCADE_LISTS, cascadeOf, type Cascade, type CascadeKind } from '../next/deleteCascade';
import { useAuthProviders } from './authProviders';
import { useExternalIdentities } from './externalIdentities';
import { useGroups } from './groups';
import { useGroupMappingRules } from './mappingRules';

/** `of(id)`: the rows a delete of `kind` takes with it, as the cached lists show them (what the delete sends); null while a list loads. */
export function useCascade(kind: CascadeKind, enabled: boolean): { of: (id: number) => Cascade | null; providers: AuthProvider[] } {
  const needs = CASCADE_LISTS[kind];
  const rules = useGroupMappingRules({ enabled: enabled && needs.includes('rules') });
  const identities = useExternalIdentities({ enabled: enabled && needs.includes('identities') });
  const groups = useGroups({ enabled: enabled && needs.includes('groups') });
  const providers = useAuthProviders({ enabled });
  return {
    of: (id) => cascadeOf(kind, id, { rules: rules.data, identities: identities.data, groups: groups.data }),
    providers: providers.data ?? [],
  };
}
