/**
 * Share links (presigned GET URLs): the lifetimes the row menu and the
 * details pane offer, the custom-lifetime rule and the words of the expiry.
 * React-free (shareLinks.test.ts).
 */

/** The longest lifetime a presigned URL can have (SigV4 and the server: `api/auth.rs`, 1..=604800). */
export const MAX_SHARE_SECONDS = 604_800;

export type ShareLifetime = '1h' | '24h' | '7d' | 'custom';

/** The one list of lifetimes (sentence capitalization: radio labels). */
export const SHARE_LIFETIMES: ReadonlyArray<{ value: ShareLifetime; label: string; seconds?: number }> = [
  { value: '1h', label: '1 hour', seconds: 3600 },
  { value: '24h', label: '24 hours', seconds: 86_400 },
  { value: '7d', label: '7 days', seconds: MAX_SHARE_SECONDS },
  { value: 'custom', label: 'Custom' },
];

export type ShareUnit = 'seconds' | 'minutes' | 'hours' | 'days';

const UNIT_SECONDS: Record<ShareUnit, number> = { seconds: 1, minutes: 60, hours: 3600, days: 86_400 };

export const SHARE_UNITS: ReadonlyArray<{ value: ShareUnit; label: string }> = [
  { value: 'seconds', label: 'Seconds' },
  { value: 'minutes', label: 'Minutes' },
  { value: 'hours', label: 'Hours' },
  { value: 'days', label: 'Days' },
];

/** The seconds of a custom lifetime, or why it cannot be one: a whole number from 1 s to 7 days. Pure. */
export function customShareSeconds(amount: string, unit: ShareUnit): { seconds: number } | { error: string } {
  const text = amount.trim();
  if (text === '') return { error: 'Type how long the link works' };
  if (!/^\d+$/.test(text) || Number(text) < 1) return { error: 'Type a whole number of 1 or more' };
  const seconds = Number(text) * UNIT_SECONDS[unit];
  if (seconds > MAX_SHARE_SECONDS) return { error: 'A link works for 7 days at most' };
  return { seconds };
}

/** The seconds of the chosen lifetime, or why the custom one is not valid. Pure. */
export function shareSeconds(lifetime: ShareLifetime, amount: string, unit: ShareUnit): { seconds: number } | { error: string } {
  if (lifetime === 'custom') return customShareSeconds(amount, unit);
  return { seconds: SHARE_LIFETIMES.find((l) => l.value === lifetime)!.seconds! };
}

/** The exact time a link made at `now` stops working, in the user's locale, to the second. Pure. */
export function shareExpiry(now: Date, seconds: number, locale?: string): string {
  return new Date(now.getTime() + seconds * 1000).toLocaleString(locale, { dateStyle: 'medium', timeStyle: 'medium' });
}
