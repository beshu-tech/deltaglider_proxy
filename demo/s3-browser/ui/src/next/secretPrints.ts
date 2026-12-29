// The server's fingerprints of the secrets of one event destination: the only way to see that another admin changed a secret.
import type { SectionRead } from '../adminApi';
import { probeSection } from '../applySection';
import type { EventDeliveryWire, EventDestinationWire } from '../components/webhookDeliveryPayload';
import { destinationFormOf, destinationOf, MERGE_LABELS, type Destination, type DestinationForm } from './deliveryView';
import { fieldPath, type MergeOptions, type RowForm } from './settingWrite';

type AdvancedBody = { event_delivery?: EventDeliveryWire } | null;

/** A secret field of a destination: the URL, the bot token and each header value. */
export const isSecretField = (path: string) => path === 'url' || path === 'bot_token' || path.startsWith('headers\u0000');

/** How a destination merges after a refused save: its labels and its secret fields. */
export const DESTINATION_MERGE: MergeOptions = { labels: MERGE_LABELS, isSecret: (path) => isSecretField(path) };

/** The form of Add Destination and Edit Destination; `taken`: the names of the other destinations. */
export const destinationForm = (taken: readonly string[]): RowForm<Destination, DestinationForm> => ({
  formOf: (row) => destinationFormOf(row, taken),
  rowOf: (form) => destinationOf(form),
  merge: DESTINATION_MERGE,
});

/** The fingerprint of each secret of the destination `name`, by field path; null when the proxy gave none. */
export async function destinationPrints(read: SectionRead<unknown> | null, name: string): Promise<Map<string, string> | null> {
  if (!read) return null;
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
