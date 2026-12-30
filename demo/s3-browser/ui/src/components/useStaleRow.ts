import { useQueryClient } from '@tanstack/react-query';
import { useState } from 'react';
import type { AuthProvider, IamGroup, IamUser } from '../adminApi';
import { staleChange } from '../queries/rowWrites';

/** A classic form's refused save: the stored row read again, and what changed since the row of the form's version (`saved` moves it). */
export function useStaleRow<T extends IamUser | AuthProvider | IamGroup>(kind: 'user' | 'provider' | 'group', row: T | null) {
  const qc = useQueryClient();
  const [read, saved] = useState<T | null>(row);
  const [stale, setStale] = useState<{ changed: string | null } | null>(null);
  const refuse = () => {
    setStale({ changed: null });
    if (read) void staleChange(qc, kind, read).then((changed) => setStale((s) => s && { changed }));
  };
  return { stale, refuse, saved };
}
