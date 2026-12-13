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

/** The Settings pages of the new interface: `storage/backends` (the list) and one backend. */
export type SettingsRoute = { page: 'backends' } | { page: 'backend'; name: string };

function safeDecode(segment: string): string {
  try {
    return decodeURIComponent(segment);
  } catch {
    return segment;
  }
}

/** The new-interface page of an admin sub-path (raw, as in the URL), or null when it has none. */
export function settingsRoute(subPath: string): SettingsRoute | null {
  const path = subPath.replace(/^\/+|\/+$/g, '');
  if (path === BACKENDS_PATH) return { page: 'backends' };
  if (!path.startsWith(`${BACKENDS_PATH}/`)) return null;
  const rest = path.slice(BACKENDS_PATH.length + 1);
  return rest && !rest.includes('/') ? { page: 'backend', name: safeDecode(rest) } : null;
}

/** The admin sub-path of a Settings page (the name is encoded). */
export function settingsPath(route: SettingsRoute): string {
  return route.page === 'backends' ? BACKENDS_PATH : `${BACKENDS_PATH}/${encodeURIComponent(route.name)}`;
}

/** The classic admin page of a sub-path: the classic UI has no page for one backend. */
export function classicAdminPath(subPath: string): string {
  return settingsRoute(subPath) ? BACKENDS_PATH : subPath;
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
