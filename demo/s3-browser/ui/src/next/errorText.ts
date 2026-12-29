import { isAdminFailureSentence } from '../adminFailure';
import { BulkActionFailed } from '../bulkBatches';
import type { ToastMessage } from '../kit/logic';
import { plainError } from '../plainError';
import { quantity } from '../utils';
import { fieldSentence } from './usersView';

const RETRY = 'Try again; if it fails again, the proxy log tells why';

/** The plain sentence of a failure; one with no known cause also says what to do next (`next`). Pure. */
export function failureText(err: unknown, fallback: string, next = RETRY): string {
  if (err instanceof BulkActionFailed) return `${failureText(err.cause, fallback, next).replace(/\.$/, '')}. ${bulkTail(err)}`;
  const { text } = plainError(err, fallback);
  const what = fallback.replace(/\.$/, '');
  return text.replace(/\.$/, '').toLowerCase() === what.toLowerCase() ? `${what}. ${next}` : text;
}

/**
 * A failure as one line of a page, a dialog or a toast: no final period for one sentence, as every field message.
 * A line of several sentences, and a whole sentence of the admin failures, keep theirs.
 */
export function failureSentence(err: unknown, fallback: string, next = RETRY): string {
  const text = failureText(err, fallback, next);
  return isAdminFailureSentence(text) || /[.!?]\s+\S/.test(text) ? text : fieldSentence(text);
}

const PAST = { delete: 'deleted', copy: 'copied', move: 'moved' } as const;

/** How far a stopped bulk run went: "No object was copied" or "1 of 3 objects were copied". */
function bulkTail({ action, done, total }: BulkActionFailed): string {
  if (done === 0 || total === 0) return `No object was ${PAST[action]}`;
  return `${done.toLocaleString('en-US')} of ${quantity(total, 'object')} ${done === 1 && total === 1 ? 'was' : 'were'} ${PAST[action]}`;
}

/** A failure text as a full sentence for a dialog or a toast: it ends with a full stop. */
export function sentenceText(text: string): string {
  return /[.!?]$/.test(text) ? text : `${text}.`;
}

/** THE toast of a failed request: it asks the reader to act, so it stays until closed (`ToastMessage.stay`). */
export const failureToast = (title: string, action?: ToastMessage['action']): ToastMessage => ({ title, action, stay: true });
