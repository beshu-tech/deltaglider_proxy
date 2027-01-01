/** Whether the page asks for a sign-in after a reload: `session` is the answer of `GET /session`, or null when that request failed. */
export function needsSignIn(restored: boolean, session: { valid: boolean } | null): boolean {
  return session ? !session.valid : !restored;
}
