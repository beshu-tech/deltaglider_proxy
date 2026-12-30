import { useQueryClient } from '@tanstack/react-query';
import { isGone } from '../adminFailure';
import { StorageAskCancelled } from '../confirmBroker';
import { isSessionExpired } from '../errorHandling';
import { useToast } from '../kit/toastContext';
import { failureToast, failureSentence } from './errorText';
import { RowRemoved } from './settingWrite';

/**
 * THE answer of a dialog to a failed request, for a page without `usePageWrites`: null when nothing stays in the dialog
 * (a closed tick dialog; a session end signs in again; an item that is gone closes the dialog through `close`, reads the lists again, and a
 * toast says "This <item> no longer exists."; a row that another admin removed (`RowRemoved`) does the same with its own sentence), else the sentence the dialog shows.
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
    if (isGone(e) || e instanceof RowRemoved) {
      void qc.invalidateQueries();
      close(e);
      toast(failureToast(e instanceof RowRemoved ? e.message : failureSentence(e, fallback)));
      return null;
    }
    return failureSentence(e, fallback);
  };
}

/** `useDialogFailure` for a dialog that closes itself: `(e, fallback)` answers the sentence to show, or null (nothing stays, or the dialog closed). */
export function useDialogError(onSessionExpired: () => void, onClose: () => void) {
  const failed = useDialogFailure(onSessionExpired);
  return (e: unknown, fallback: string): string | null => failed(e, fallback, onClose);
}
