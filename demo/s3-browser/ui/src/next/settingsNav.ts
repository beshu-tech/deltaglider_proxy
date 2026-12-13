// The Settings sidebar of the new interface, built from the admin IA (ADMIN_IA is the one source).
import { ADMIN_IA, type SidebarEntry } from '../components/adminNavigation';
import type { TreeGroup } from '../kit/SidebarTree';
import { settingsPath, settingsRoute, withNextFlag, type SettingsRoute } from '../nextUi';
import { buildViewUrl } from '../urlState';

/** The URL of a Settings page of the new interface. */
export function settingsHref(route: SettingsRoute): string {
  return withNextFlag(buildViewUrl('admin', settingsPath(route)));
}

/** Where "Settings" goes from the new interface: its first migrated page. */
export const SETTINGS_HOME = settingsHref({ page: 'backends' });

function leaves(entries: SidebarEntry[]): SidebarEntry[] {
  return entries.flatMap((e) => [e, ...leaves(e.children ?? [])]);
}

/** One category for each IA group. A migrated leaf opens its new page; any other leaf, its classic page. Pure. */
export function settingsGroups(ia: typeof ADMIN_IA = ADMIN_IA): TreeGroup[] {
  return ia.map((g) => ({
    parent: null,
    category: g.group,
    rows: leaves(g.entries).map((e) => ({
      id: e.path,
      label: e.label,
      href: settingsRoute(e.path) ? withNextFlag(buildViewUrl('admin', e.path)) : buildViewUrl('admin', e.path),
    })),
  }));
}

/** The description of an IA leaf, as a caption: no final period. */
export function leafCaption(path: string, ia: typeof ADMIN_IA = ADMIN_IA): string | undefined {
  const entry = ia.flatMap((g) => leaves(g.entries)).find((e) => e.path === path);
  return entry?.description?.replace(/\.$/, '');
}
