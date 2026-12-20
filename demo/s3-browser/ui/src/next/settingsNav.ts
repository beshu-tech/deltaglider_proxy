// The Settings sidebar of the new interface, built from the admin IA (ADMIN_IA is the one source).
import { isUnknownAdminPath, nearestAdminPath, resolveAdminPath } from '../adminPathRemap';
import { ADMIN_IA, type SidebarEntry } from '../components/adminNavigation';
import type { SwitcherView } from '../kit/Shell';
import type { TreeGroup } from '../kit/SidebarTree';
import { classicAdminPath, settingsPath, settingsRoute, withNextFlag, withParams, type SettingsRoute } from '../nextUi';
import { buildViewUrl } from '../urlState';

/** The URL of a Settings page of the new interface. */
export function settingsHref(route: SettingsRoute): string {
  return withNextFlag(buildViewUrl('admin', settingsPath(route)));
}

/** The URL that opens one rule of the Replication or Lifecycle page. */
export function ruleHref(kind: 'replication' | 'lifecycle', name: string): string {
  return withParams(settingsHref({ page: kind }), { rule: name });
}

/** The query parameter that opens the New Bucket dialog on Settings › Buckets. */
const NEW_PARAM = 'new';

/** The link of the Objects sidebar's New Bucket…: Settings › Buckets with its dialog open. */
export function newBucketHref(): string {
  return withParams(settingsHref({ page: 'buckets' }), { [NEW_PARAM]: 'bucket' });
}

/** True when `search` asks for the New Bucket dialog. */
export function wantsNewBucket(search: string): boolean {
  return new URLSearchParams(search).get(NEW_PARAM) === 'bucket';
}

/** `url` without the request for the New Bucket dialog (the dialog closed). */
export function withoutNewBucket(url: string): string {
  return withParams(url, { [NEW_PARAM]: null });
}

/** The URL of the Verify view of one replication rule. */
export function verifyHref(name: string): string {
  return withParams(settingsHref({ page: 'replication' }), { verify: name });
}

/** Where "Settings" goes from the new interface: its first migrated page. */
export const SETTINGS_HOME = settingsHref({ page: 'backends' });

/** The classic admin page of a Settings place: the one link of src/next that leaves the new interface ("Classic Interface"). */
export function classicAdminHref(place: string): string {
  return buildViewUrl('admin', classicAdminPath(place));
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

const SMALL_WORDS = new Set(['a', 'an', 'and', 'for', 'in', 'of', 'on', 'the', 'to']);

/** The title of a page: the IA label in title case, as the new interface writes every title. Pure. */
export function titleCase(label: string): string {
  return label
    .split(' ')
    .map((w, i) => (i > 0 && SMALL_WORDS.has(w) ? w : w.charAt(0).toUpperCase() + w.slice(1)))
    .join(' ');
}

/** One category for each IA group, but the switcher's views. Every leaf opens its page of the new interface. Pure. */
export function settingsGroups(ia: typeof ADMIN_IA = ADMIN_IA): TreeGroup[] {
  return ia
    .map((g) => ({
      parent: null,
      category: g.group,
      rows: leaves(g.entries)
        .filter((e) => !SWITCHER_PATHS.has(e.path))
        .map((e) => ({ id: e.path, label: titleCase(e.label), href: withNextFlag(buildViewUrl('admin', e.path)) })),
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
