// The server's fingerprints of the secrets of one event destination: the only way to see that another admin changed a secret.
import { getSectionVersioned, type SectionRead } from '../adminApi';
import { probeSection } from '../applySection';
import type { EventDeliveryWire, EventDestinationWire } from '../components/webhookDeliveryPayload';
import { fieldPath } from './settingWrite';

type AdvancedBody = { event_delivery?: EventDeliveryWire } | null;

/** A secret field of a destination: the URL, the bot token and each header value. */
export const isSecretField = (path: string) => path === 'url' || path === 'bot_token' || path.startsWith('headers\u0000');

/** The fingerprint of each secret of the destination `name`, by field path; null when the proxy gave none. */
export async function destinationPrints(read: SectionRead<unknown>, name: string): Promise<Map<string, string> | null> {
  const list = (read.body as AdvancedBody)?.event_delivery?.destinations ?? [];
  const d = list.find((x) => x.name === name);
  if (!d) return null;
  // A dry run of any change shows the stored list with its secrets as fingerprints (the diff keeps a list whole); nothing is written.
  const probe = list.map((x): EventDestinationWire => (x === d ? { ...x, enabled: x.enabled === false } : x));
  try {
    const res = await probeSection('advanced', { event_delivery: { destinations: probe } }, read);
    const before = res?.diff?.advanced?.['event_delivery.destinations']?.before;
    const stored = Array.isArray(before) ? (before as EventDestinationWire[]).find((x) => x.name === name) : undefined;
    if (!stored) return null;
    const out = new Map<string, string>();
    if (stored.url) out.set('url', stored.url);
    if (stored.bot_token) out.set('bot_token', stored.bot_token);
    for (const [h, v] of Object.entries(stored.headers ?? {})) out.set(fieldPath('headers', h), v);
    return out;
  } catch {
    return null;
  }
}

/** The secret fields whose fingerprint differs between two reads. Null when one of them is not known. */
export function changedSecrets(before: Map<string, string> | null, after: Map<string, string> | null): ReadonlySet<string> | null {
  if (!before || !after) return null;
  return new Set([...new Set([...before.keys(), ...after.keys()])].filter((k) => before.get(k) !== after.get(k)));
}

/** The prints of the destination `name` as the proxy holds it now: one read, one dry run. */
export async function currentPrints(name: string): Promise<Map<string, string> | null> {
  try {
    return await destinationPrints(await getSectionVersioned<AdvancedBody>('advanced'), name);
  } catch {
    return null;
  }
}
