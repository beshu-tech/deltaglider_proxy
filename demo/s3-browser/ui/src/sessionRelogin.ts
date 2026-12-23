/**
 * Sign in again without leaving the page. When an admin request answers 401
 * mid-edit, a caller awaits `requestRelogin()`: the mounted ReloginModal asks
 * for the credentials and answers true once a new session exists, so the
 * caller retries the same request with the same edits. It answers 'other-user'
 * when somebody else signed in: a change that the first user started must not
 * run under the name of the second. With no modal mounted,
 * or when the admin cancels, it answers false and the caller fails as before.
 */
export type ReloginAnswer = boolean | 'other-user';
type Handler = () => Promise<ReloginAnswer>;

let handler: Handler | null = null;
let pending: Promise<ReloginAnswer> | null = null;
/** The admin cancelled the last prompt: background reads stop asking. */
let declined = false;

/** The modal registers itself; returns the unregister function. */
export function registerReloginHandler(fn: Handler): () => void {
  handler = fn;
  return () => {
    if (handler === fn) handler = null;
  };
}

/**
 * One prompt for any number of concurrent 401s. `background` requests (a GET:
 * polls, list reloads) do not ask again after the admin cancelled a prompt,
 * so a 5-second poll cannot reopen the dialog forever; an action the admin
 * starts (any other method) always asks. A successful sign-in re-arms both.
 */
export function requestRelogin(opts: { background?: boolean } = {}): Promise<ReloginAnswer> {
  if (!handler) return Promise.resolve(false);
  if (opts.background && declined && !pending) return Promise.resolve(false);
  if (!pending) {
    pending = handler()
      .then((ok) => {
        declined = !ok;
        return ok;
      })
      .finally(() => {
        pending = null;
      });
  }
  return pending;
}

let accountLost: (() => void) | null = null;

/** The app registers what happens when an admin request says the account is no longer an administrator. */
export function registerAccountLostHandler(fn: () => void): () => void {
  accountLost = fn;
  return () => {
    if (accountLost === fn) accountLost = null;
  };
}

/** Tells the app (once per call) that an admin request was refused for a lost role; the request still fails for its caller. */
export function noteAccountLost(): void {
  accountLost?.();
}
