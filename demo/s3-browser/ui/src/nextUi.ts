/**
 * The opt-in interface (src/next/) and the one remembered choice between it
 * and the classic one. A migrated screen keeps its classic URL and adds
 * `?ui=next`; a user who chose the new interface is sent there from the
 * classic URL of every migrated screen. Pure except the two storage helpers.
 */
import { readStorage, removeStorage, writeStorage } from './safeStorage';

const UI_PARAM = 'ui';
const UI_NEXT = 'next';
const UI_CLASSIC = 'classic';
const BACKENDS_PATH = 'storage/backends';

function params(search: string): URLSearchParams {
  return new URLSearchParams(search.startsWith('?') ? search.slice(1) : search);
}

/** `url` with each named parameter set ('' or null removes it); the others keep their order. */
export function withParams(url: string, values: Record<string, string | null>): string {
  // The fragment stays at the end: a link to a heading keeps its anchor.
  const h = url.indexOf('#');
  const hash = h < 0 ? '' : url.slice(h);
  const base = h < 0 ? url : url.slice(0, h);
  const q = base.indexOf('?');
  const path = q < 0 ? base : base.slice(0, q);
  const p = new URLSearchParams(q < 0 ? '' : base.slice(q + 1));
  for (const [name, value] of Object.entries(values)) {
    p.delete(name);
    if (value) p.set(name, value);
  }
  const qs = p.toString();
  return (qs ? `${path}?${qs}` : path) + hash;
}

/** True when the query string asks for the new interface. */
export function isNextSearch(search: string): boolean {
  return params(search).get(UI_PARAM) === UI_NEXT;
}

/** True when a link of the new interface asks for the classic one: the choice moves back to it. */
export function isClassicSearch(search: string): boolean {
  return params(search).get(UI_PARAM) === UI_CLASSIC;
}

/** `url` on the new interface. */
export function withNextFlag(url: string): string {
  return withParams(url, { [UI_PARAM]: UI_NEXT });
}

/** `url` on the classic interface. */
export function withoutNextFlag(url: string): string {
  return withParams(url, { [UI_PARAM]: null });
}

/** The list pages of the new interface, by their admin path. */
const LIST_PATHS = {
  backends: BACKENDS_PATH,
  buckets: 'storage/buckets',
  users: 'access/users',
  groups: 'access/groups',
  credentials: 'access/credentials',
  externalAuth: 'access/external-auth',
  admission: 'access/admission',
  replication: 'storage/replication',
  lifecycle: 'storage/lifecycle',
  sessions: 'access/sessions',
  audit: 'diagnostics/audit',
  trace: 'diagnostics/trace',
  logs: 'diagnostics/logs',
  events: 'integrations/event-outbox',
  delivery: 'integrations/event-delivery',
  jobs: 'jobs',
  dashboard: 'dashboard',
  system: 'system',
  compression: 'diagnostics/delta-efficiency',
  setup: 'setup',
} as const;
/** The item pages and their list page. */
const ITEM_LISTS = { backend: 'backends', bucket: 'buckets', user: 'users', group: 'groups' } as const;

type ListPage = keyof typeof LIST_PATHS;
type ItemPage = keyof typeof ITEM_LISTS;

/** The Settings pages of the new interface: a list, or one item of it. */
export type SettingsRoute = { page: ListPage } | { page: ItemPage; name: string };

function safeDecode(segment: string): string {
  try {
    return decodeURIComponent(segment);
  } catch {
    return segment;
  }
}

/** The decoded item name of `path` below the list path `base`, or null. */
function childName(path: string, base: string): string | null {
  if (!path.startsWith(`${base}/`)) return null;
  const rest = path.slice(base.length + 1);
  return rest && !rest.includes('/') ? safeDecode(rest) : null;
}

/** The new-interface page of an admin sub-path (raw, as in the URL), or null when it has none. */
export function settingsRoute(subPath: string): SettingsRoute | null {
  const path = subPath.replace(/^\/+|\/+$/g, '');
  for (const [page, base] of Object.entries(LIST_PATHS) as Array<[ListPage, string]>) if (path === base) return { page };
  for (const [page, list] of Object.entries(ITEM_LISTS) as Array<[ItemPage, ListPage]>) {
    const name = childName(path, LIST_PATHS[list]);
    if (name !== null) return { page, name };
  }
  return null;
}

/** The admin IA leaf of a Settings page (its sidebar row and its list page). */
export function settingsLeaf(route: SettingsRoute): string {
  return 'name' in route ? LIST_PATHS[ITEM_LISTS[route.page]] : LIST_PATHS[route.page];
}

/** The name of the one item a Settings page shows, or null on a list page. */
export function settingsItemName(route: SettingsRoute): string | null {
  return 'name' in route ? route.name : null;
}

/** The admin sub-path of a Settings page (the name is encoded). */
export function settingsPath(route: SettingsRoute): string {
  const name = settingsItemName(route);
  return name === null ? settingsLeaf(route) : `${settingsLeaf(route)}/${encodeURIComponent(name)}`;
}

/** The classic admin page of a sub-path: the classic UI has no page for one backend or one user. */
export function classicAdminPath(subPath: string): string {
  const route = settingsRoute(subPath);
  return route ? settingsLeaf(route) : subPath;
}

/** The storage name of the remembered interface choice. */
const UI_CHOICE_STORAGE = 'dg-ui';

/** True when the user last chose the new interface. The classic one stays the default. */
export function prefersNextUi(): boolean {
  return readStorage(UI_CHOICE_STORAGE, 'session') !== UI_CLASSIC && readStorage(UI_CHOICE_STORAGE) === UI_NEXT;
}

/** Remember the interface the user is on; it also ends a visit of the classic one. */
export function rememberInterface(choice: 'next' | 'classic'): void {
  writeStorage(UI_CHOICE_STORAGE, choice === 'next' ? UI_NEXT : 'classic');
  removeStorage(UI_CHOICE_STORAGE, 'session');
}

/** A link of the new interface opened a classic page: this tab stays classic, the remembered choice does not change. */
export function visitClassic(): void {
  writeStorage(UI_CHOICE_STORAGE, UI_CLASSIC, 'session');
}

/** A migrated screen opened with `search`: record the choice its URL makes; true: move this tab to the new interface. */
export function arriveOnMigratedScreen(search: string): boolean {
  if (isNextSearch(search)) rememberInterface('next');
  else if (isClassicSearch(search)) visitClassic();
  else return prefersNextUi();
  return false;
}
