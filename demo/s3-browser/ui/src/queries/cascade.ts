// THE rows a delete dialog of the next UI names: read while it is open, frozen at the first show; the press sends exactly them.
import { useState } from 'react';
import { useQueryClient } from '@tanstack/react-query';
import { CASCADE_LISTS, cascadeSentences, type CascadeKind } from '../next/deleteCascade';
import { useAuthProviders } from './authProviders';
import { useExternalIdentities } from './externalIdentities';
import { useGroups } from './groups';
import { useGroupMappingRules } from './mappingRules';
import { DeleteStale, nameCascade, NOT_SHOWN, unreadLine, type Confirmed } from './rowWrites';

const UNREAD: Confirmed = { shown: 'unread' };

/**
 * The rows a delete of `kind` row `id` (null: the dialog is closed) takes with it, as the dialog shows them: frozen when the lists first
 * give them, so a refetch never changes what the admin read; only a refusal replaces them, and its line names the change.
 * `lines`: their sentences (null while the lists load). `send`: runs the delete with exactly these rows.
 */
export function useDeleteCascade(kind: CascadeKind, id: number | null): { lines: string[] | null; send: <T>(run: (confirmed: Confirmed) => Promise<T>) => Promise<T> } {
  const qc = useQueryClient();
  const open = id !== null;
  const needs = CASCADE_LISTS[kind];
  const rules = useGroupMappingRules({ enabled: open && needs.includes('rules') });
  const identities = useExternalIdentities({ enabled: open && needs.includes('identities') });
  const groups = useGroups({ enabled: open && needs.includes('groups') });
  const providers = useAuthProviders({ enabled: open });
  const [frozen, setFrozen] = useState<{ id: number; confirmed: Confirmed } | null>(null);
  let confirmed = frozen !== null && frozen.id === id ? frozen.confirmed : null;
  if (id === null) {
    if (frozen !== null) setFrozen(null);
  } else if (confirmed === null) {
    confirmed = nameCascade(qc, kind, id, { rules: rules.data, identities: identities.data, groups: groups.data });
    if (confirmed) setFrozen({ id, confirmed });
    // A list that failed to load: the dialog says so, and a press refuses before a request.
    else if ([rules, identities, groups].some((q) => q.isError && !q.data)) confirmed = UNREAD;
  }
  const shown = confirmed;
  return {
    lines: shown?.shown === 'rows' ? cascadeSentences(kind, shown.named.cascade, providers.data ?? []) : shown?.shown === 'unread' ? [unreadLine(kind)] : null,
    send: async (run) => {
      try {
        return await run(shown ?? NOT_SHOWN);
      } catch (e) {
        if (e instanceof DeleteStale && id !== null) setFrozen({ id, confirmed: e.next });
        throw e;
      }
    },
  };
}
