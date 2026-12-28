import { useQueryClient } from '@tanstack/react-query';
import { isGone } from '../adminFailure';
import { StorageAskCancelled } from '../confirmBroker';
import { isSessionExpired } from '../errorHandling';
import { useToast } from '../kit/toastContext';
import { failureSentence } from './errorText';

/**
 * THE answer of a dialog to a failed request, for a page without `usePageWrites`: null when nothing stays in the dialog
 * (a closed tick dialog; a session end signs in again; an item that is gone closes the dialog through `close`, reads the lists again, and a
 * toast says "This <item> no longer exists."), else the sentence the dialog shows.
 */
export function useDialogFailure(onSessionExpired: () => void) {
  const toast = useToast();
  const qc = useQueryClient();
  return (e: unknown, fallback: string, close: (e: unknown) => void): string | null => {
    // A closed tick dialog: the dialog stays, with no error.
    if (e instanceof StorageAskCancelled) return null;
    if (isSessionExpired(e)) {
      onSessionExpired();
      return null;
    }
    if (isGone(e)) {
      void qc.invalidateQueries();
      close(e);
      toast({ title: failureSentence(e, fallback) });
      return null;
    }
    return failureSentence(e, fallback);
  };
}
