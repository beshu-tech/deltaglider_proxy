// The System page's notice that saved settings are not live yet, one text for both interfaces.

/** One sentence for the restart-only settings that are saved but not bound by the running process; null when none. */
export function restartPendingText(fields: readonly string[] | undefined): string | null {
  if (!fields || fields.length === 0) return null;
  const names = fields.length === 1 ? fields[0] : `${fields.slice(0, -1).join(', ')} and ${fields[fields.length - 1]}`;
  return `A restart is pending. The proxy still runs with the old value of ${names}. The saved value is live after a restart`;
}
