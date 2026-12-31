import type { QueryClient } from '@tanstack/react-query';
import { isGoneEntity } from '../adminFailure';
import { qk } from '../queries/keys';

/** A classic dialog's answer to a backend that another admin removed: the list is read again and the dead pick is cleared; false for any other failure. */
export function dropGoneBackend(err: unknown, qc: QueryClient, clearPick: () => void): boolean {
  if (!isGoneEntity(err, 'backend')) return false;
  clearPick();
  void qc.invalidateQueries({ queryKey: qk.backends.list() });
  return true;
}
