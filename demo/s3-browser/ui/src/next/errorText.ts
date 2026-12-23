import { adminFailureKind, goneText } from '../adminFailure';
import { BulkActionFailed } from '../bulkBatches';
import { ApiError } from '../errorHandling';
import { plainError } from '../plainError';
import { quantity } from '../utils';

const RETRY = 'Try again; if it fails again, the proxy log tells why';

/** The plain sentence of a failure; one with no known cause also says what to do next (`next`). Pure. */
export function failureText(err: unknown, fallback: string, next = RETRY, subject?: string): string {
  if (err instanceof BulkActionFailed) return `${failureText(err.cause, fallback, next, subject).replace(/\.$/, '')}. ${bulkTail(err)}`;
  // A missing target the page can name: "This user no longer exists."
  if (subject && err instanceof ApiError && adminFailureKind(err) === 'gone') return goneText(subject);
  const { text } = plainError(err, fallback);
  const what = fallback.replace(/\.$/, '');
  return text.replace(/\.$/, '').toLowerCase() === what.toLowerCase() ? `${what}. ${next}` : text;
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
