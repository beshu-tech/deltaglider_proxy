/**
 * The opt-in interface (src/next/) and the one remembered choice between it
 * and the classic one. A migrated screen keeps its classic URL and adds
 * `?ui=next`; a user who chose the new interface is sent there from the
 * classic URL of every migrated screen. Pure except the two storage helpers.
 */
import { readStorage, writeStorage } from './safeStorage';

const UI_PARAM = 'ui';
const UI_NEXT = 'next';
const BACKENDS_PATH = 'storage/backends';

function params(search: string): URLSearchParams {
  return new URLSearchParams(search.startsWith('?') ? search.slice(1) : search);
}

/** `url` with each named parameter set ('' or null removes it); the others keep their order. */
export function withParams(url: string, values: Record<string, string | null>): string {
  const q = url.indexOf('?');
  const path = q < 0 ? url : url.slice(0, q);
  const p = new URLSearchParams(q < 0 ? '' : url.slice(q + 1));
  for (const [name, value] of Object.entries(values)) {
    p.delete(name);
    if (value) p.set(name, value);
  }
  const qs = p.toString();
  return qs ? `${path}?${qs}` : path;
}

/** True when the query string asks for the new interface. */
export function isNextSearch(search: string): boolean {
  return params(search).get(UI_PARAM) === UI_NEXT;
}

/** `url` on the new interface. */
export function withNextFlag(url: string): string {
  return withParams(url, { [UI_PARAM]: UI_NEXT });
}

/** `url` on the classic interface. */
export function withoutNextFlag(url: string): string {
  return withParams(url, { [UI_PARAM]: null });
}

/** The Settings pages of the new interface: a list and one item, for Backends and for Users. */
export type SettingsRoute =
  | { page: 'backends' }
  | { page: 'backend'; name: string }
  | { page: 'users' }
  | { page: 'user'; name: string };

const USERS_PATH = 'access/users';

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
  if (path === BACKENDS_PATH) return { page: 'backends' };
  if (path === USERS_PATH) return { page: 'users' };
  const backend = childName(path, BACKENDS_PATH);
  if (backend !== null) return { page: 'backend', name: backend };
  const user = childName(path, USERS_PATH);
  return user !== null ? { page: 'user', name: user } : null;
}

/** The admin IA leaf of a Settings page (its sidebar row and its list page). */
export function settingsLeaf(route: SettingsRoute): string {
  return route.page === 'backends' || route.page === 'backend' ? BACKENDS_PATH : USERS_PATH;
}

/** The name of the one item a Settings page shows, or null on a list page. */
export function settingsItemName(route: SettingsRoute): string | null {
  return route.page === 'backend' || route.page === 'user' ? route.name : null;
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
  return readStorage(UI_CHOICE_STORAGE) === UI_NEXT;
}

/** Remember the interface the user is on. */
export function rememberInterface(choice: 'next' | 'classic'): void {
  writeStorage(UI_CHOICE_STORAGE, choice === 'next' ? UI_NEXT : 'classic');
}
