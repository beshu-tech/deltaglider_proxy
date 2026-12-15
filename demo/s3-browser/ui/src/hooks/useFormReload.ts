import { useCallback, useState } from 'react';
import { useQueryClient } from '@tanstack/react-query';

/** A key part that remounts a form, and the reload that reads the list again first. */
export function useFormReload(queryKey: readonly unknown[]) {
  const qc = useQueryClient();
  const [round, setRound] = useState(0);
  const reload = useCallback(async () => {
    await qc.refetchQueries({ queryKey });
    setRound((n) => n + 1);
  }, [qc, queryKey]);
  return { round, reload };
}
