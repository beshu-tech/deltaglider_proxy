// THE filter of Request rules and of Event Delivery destinations, for both UIs. Pure.
import type { AdmissionBlock } from './adminApi';
import { filterItems } from './masterDetailFilter';
import { actionKind } from './schemas/admissionSchema';

/** The rules whose name, action, bucket, path pattern, method or address holds `q`, in any case; every rule for an empty `q`. */
export function filterRequestRules(rules: AdmissionBlock[], q: string): AdmissionBlock[] {
  return filterItems(rules, q.trim(), (b) => [
    b.name,
    actionKind(b.action),
    typeof b.action === 'string' ? undefined : String(b.action.status),
    b.match.bucket,
    b.match.path_glob,
    ...(b.match.method ?? []),
    ...(b.match.source_ip_list ?? []),
  ]);
}

/** What the filter reads of a destination: the wire shape of the saved list, and the editor's row. */
interface FilterableDestination {
  name: string;
  /** The editor row: the name as loaded. */
  origName?: string;
  type: string;
  channel?: string;
  events?: readonly string[];
  select?: { bucket?: string; prefix?: string };
  bucket?: string;
  prefix?: string;
}

/**
 * The destinations whose name, kind, channel, bucket, prefix or event kind holds `q`, in any case. The URL and the
 * headers are never searched: they can hold a secret. An editor row matches by the name it was loaded with too, so a
 * rename does not hide the row under the cursor; a row that is not saved yet (no loaded name) always shows.
 */
export function filterDestinations<D extends FilterableDestination>(destinations: D[], q: string): D[] {
  const fields = (d: D) => [d.name, d.origName, d.type, d.channel, d.select?.bucket ?? d.bucket, d.select?.prefix ?? d.prefix, ...(d.events ?? [])];
  const matching = new Set(filterItems(destinations, q.trim(), fields));
  return destinations.filter((d) => matching.has(d) || d.origName === '');
}
