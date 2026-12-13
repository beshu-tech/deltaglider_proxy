import { plainError } from '../plainError';

const RETRY = 'Try again; if it fails again, the proxy log tells why';

/** The plain sentence of a failure; one with no known cause also says what to do next (`next`). Pure. */
export function failureText(err: unknown, fallback: string, next = RETRY): string {
  const { text } = plainError(err, fallback);
  const what = fallback.replace(/\.$/, '');
  return text.replace(/\.$/, '').toLowerCase() === what.toLowerCase() ? `${what}. ${next}` : text;
}
