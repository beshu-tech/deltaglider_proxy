// The Settings sidebar of the new interface, built from the admin IA (ADMIN_IA is the one source).
import { isUnknownAdminPath, nearestAdminPath, resolveAdminPath } from '../adminPathRemap';
import { ADMIN_IA, type SidebarEntry } from '../components/adminNavigation';
import type { SwitcherView } from '../kit/Shell';
import type { TreeGroup } from '../kit/SidebarTree';
import { settingsPath, settingsRoute, withClassicFlag, withNextFlag, withParams, type SettingsRoute } from '../nextUi';
import { buildViewUrl } from '../urlState';

/** The URL of a Settings page of the new interface. */
export function settingsHref(route: SettingsRoute): string {
  return withNextFlag(buildViewUrl('admin', settingsPath(route)));
}

/** The URL that opens one rule of the Replication or Lifecycle page. */
export function ruleHref(kind: 'replication' | 'lifecycle', name: string): string {
  return withParams(settingsHref({ page: kind }), { rule: name });
}

/** The URL of the Verify view of one replication rule. */
export function verifyHref(name: string): string {
  return withParams(settingsHref({ page: 'replication' }), { verify: name });
}

/** Where "Settings" goes from the new interface: its first migrated page. */
export const SETTINGS_HOME = settingsHref({ page: 'backends' });

/** The note of every link that leaves the new interface (with the kit's leave mark). */
export const CLASSIC_NOTE = 'opens the classic interface';

/**
 * THE way src/next links a classic admin page: its URL and the note its link shows. A migrated page
 * carries `ui=classic`, or a user who chose the new interface is sent back to it.
 */
export function classicPage(path: string, query?: Record<string, string>): { href: string; leaves: string } {
  const url = buildViewUrl('admin', path, query);
  return { href: settingsRoute(path) ? withClassicFlag(url) : url, leaves: CLASSIC_NOTE };
}

/** The views of the switcher (admins): one place per destination, so the Settings sidebar leaves them out. Pure. */
export function switcherViews(objectsHref: string, settings: string): SwitcherView[] {
  return [
    { id: 'objects', label: 'Objects', icon: 'objects', href: objectsHref },
    { id: 'dashboard', label: 'Dashboard', icon: 'dashboard', href: settingsHref({ page: 'dashboard' }) },
    { id: 'settings', label: 'Settings', icon: 'settings', href: settings },
  ];
}
const SWITCHER_PATHS = new Set(['dashboard']);

function leaves(entries: SidebarEntry[]): SidebarEntry[] {
  return entries.flatMap((e) => [e, ...leaves(e.children ?? [])]);
}

/** One category for each IA group, but the switcher's views. A migrated leaf opens its new page; any other leaf, its marked classic page. Pure. */
export function settingsGroups(ia: typeof ADMIN_IA = ADMIN_IA): TreeGroup[] {
  return ia
    .map((g) => ({
      parent: null,
      category: g.group,
      rows: leaves(g.entries)
        .filter((e) => !SWITCHER_PATHS.has(e.path))
        .map((e) => ({ id: e.path, label: e.label, ...(settingsRoute(e.path) ? { href: withNextFlag(buildViewUrl('admin', e.path)) } : classicPage(e.path)) })),
    }))
    .filter((g) => g.rows.length > 0);
}

/** The description of an IA leaf, as a caption: no final period. */
export function leafCaption(path: string, ia: typeof ADMIN_IA = ADMIN_IA): string | undefined {
  const entry = ia.flatMap((g) => leaves(g.entries)).find((e) => e.path === path);
  return entry?.description?.replace(/\.$/, '');
}

/** What an admin sub-path opens in the new interface: a Settings page, or the page that says there is none. */
export type AdminTarget =
  | { kind: 'page'; route: SettingsRoute; canonical: string | null }
  | { kind: 'missing'; path: string; nearest: { label: string; href: string } | null };

const ADMIN_LEAVES = ADMIN_IA.flatMap((g) => leaves(g.entries)).map((e) => e.path);

/** The target of an admin sub-path: a page, an old address (with its canonical URL), or a missing page. Pure. */
export function adminTarget(subPath: string): AdminTarget {
  const raw = subPath.replace(/^\/+|\/+$/g, '');
  const direct = settingsRoute(raw);
  if (direct) return { kind: 'page', route: direct, canonical: null };
  const isLeaf = (p: string) => ADMIN_LEAVES.includes(p);
  if (!isUnknownAdminPath(raw, isLeaf)) {
    const route = settingsRoute(resolveAdminPath(raw, isLeaf));
    if (route) return { kind: 'page', route, canonical: settingsHref(route) };
  }
  const leaf = nearestAdminPath(raw, ADMIN_LEAVES);
  const route = settingsRoute(leaf);
  const label = leaves(ADMIN_IA.flatMap((g) => g.entries)).find((e) => e.path === leaf)?.label;
  return { kind: 'missing', path: raw, nearest: route && label ? { label, href: settingsHref(route) } : null };
}

/** `url` with the query of `search` (its filters, `rule`, `step`) but not the interface flag, which `url` has. */
export function carryQuery(url: string, search: string): string {
  const carried: Record<string, string> = {};
  new URLSearchParams(search).forEach((value, name) => {
    if (name !== 'ui') carried[name] = value;
  });
  return withParams(url, carried);
}
