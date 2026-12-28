// THE notice that a sign-in request opened an administrator session: App's session state is the one reader that follows it.
type Listener = () => void;

const listeners = new Set<Listener>();

/** App listens here; the returned function stops it. */
export function onAdminSignIn(fn: Listener): () => void {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

/** Said by the sign-in requests themselves (`adminLogin`, `signInRequest`), so no screen can sign in and skip it. */
export function announceAdminSignIn(): void {
  for (const fn of [...listeners]) fn();
}
