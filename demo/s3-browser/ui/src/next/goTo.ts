// Go To… of the new interface: what it can open and how a query picks it. Pure but the recents store.
import { ADMIN_IA } from '../components/adminNavigation';
import type { IconName } from '../kit/Icon';
import { recentsStore, scoreMatch } from '../paletteCommands';
import { SETTINGS_HOME, settingsGroups, settingsHref, switcherViews } from './settingsNav';

export interface GoToItem {
  id: string;
  /** Unique in the list (a recent item repeats an id). */
  key: string;
  label: string;
  /** The group of a settings page ("Access"). */
  detail?: string;
  href: string;
  /** A classic page: the note of its leave mark. */
  leaves?: string;
  icon: IconName;
}

export interface GoToSection {
  id: string;
  title: string;
  items: GoToItem[];
}

export interface GoToSources {
  buckets: readonly { name: string }[];
  canAdmin: boolean;
  /** Admin session only; undefined until loaded. */
  users?: readonly { name: string }[];
  backends?: readonly { name: string }[];
  /** The users or backends listing was refused (401 or 403): only a sign-in cures it. */
  adminSignIn?: boolean;
  objectsHref: (bucket: string, prefix: string) => string;
}

export const goToRecents = recentsStore('dgp.next.goto.recents');

const PER_SECTION = 8;

const item = (id: string, rest: Omit<GoToItem, 'id' | 'key'>): GoToItem => ({ id, key: id, ...rest });

/** Every destination of the sources, in section order. */
export function goToItems(src: GoToSources): GoToItem[] {
  const out = src.buckets.map((b) => item(`bucket:${b.name}`, { label: b.name, href: src.objectsHref(b.name, ''), icon: 'objects' }));
  if (!src.canAdmin) return out;
  const dashboard = switcherViews('', '').find((v) => v.id === 'dashboard');
  if (dashboard) out.push(item('settings:dashboard', { label: dashboard.label, detail: ADMIN_IA.find((g) => g.entries.some((e) => e.path === 'dashboard'))?.group, icon: 'dashboard', href: dashboard.href, leaves: dashboard.leaves }));
  for (const g of settingsGroups()) {
    for (const r of g.rows) out.push(item(`settings:${r.id}`, { label: r.label, detail: g.category, href: r.href ?? '', leaves: r.leaves, icon: 'settings' }));
  }
  for (const u of src.users ?? []) out.push(item(`user:${u.name}`, { label: u.name, href: settingsHref({ page: 'user', name: u.name }), icon: 'settings' }));
  for (const b of src.backends ?? []) out.push(item(`backend:${b.name}`, { label: b.name, href: settingsHref({ page: 'backend', name: b.name }), icon: 'server' }));
  if (src.adminSignIn) out.push(item('signin:settings', { label: 'Sign In to Settings', href: SETTINGS_HOME, icon: 'lock' }));
  return out;
}

const SECTIONS: Array<{ id: string; title: string; prefix: string }> = [
  { id: 'buckets', title: 'Buckets', prefix: 'bucket:' },
  { id: 'settings', title: 'Settings', prefix: 'settings:' },
  { id: 'users', title: 'Users', prefix: 'user:' },
  { id: 'backends', title: 'Backends', prefix: 'backend:' },
];

/** The sections a query shows: Recent and the pages with no query; else the best matches of each kind. */
export function goToSections(query: string, items: GoToItem[], recentIds: readonly string[]): GoToSection[] {
  const q = query.trim();
  const out: GoToSection[] = [];
  if (!q) {
    const byId = new Map(items.map((i) => [i.id, i]));
    const recent = recentIds.flatMap((id) => {
      const found = byId.get(id);
      return found ? [{ ...found, key: `recent:${id}` }] : [];
    });
    if (recent.length > 0) out.push({ id: 'recent', title: 'Recent', items: recent });
  }
  const matched: Array<{ section: GoToSection; best: number }> = [];
  for (const s of SECTIONS) {
    if (!q && (s.id === 'users' || s.id === 'backends')) continue;
    const mine = items.filter((i) => i.id.startsWith(s.prefix));
    const scored = !q
      ? mine.slice(0, s.id === 'buckets' ? PER_SECTION : undefined).map((i) => ({ i, score: 1 }))
      : mine
          .map((i) => ({ i, score: Math.max(scoreMatch(q, i.label), scoreMatch(q, `${i.detail ?? ''} ${i.label}`)) }))
          .filter((x) => x.score > 0)
          .sort((a, b) => b.score - a.score)
          .slice(0, PER_SECTION);
    if (scored.length > 0) matched.push({ section: { id: s.id, title: s.title, items: scored.map((x) => x.i) }, best: scored[0].score });
  }
  // With a query the section of the best match comes first, so Enter opens it.
  out.push(...matched.sort((a, b) => b.best - a.best).map((m) => m.section));
  // A refused listing says so under any query: an empty list would read as "no users".
  const signIn = items.filter((i) => i.id.startsWith('signin:'));
  if (signIn.length > 0) out.push({ id: 'signin', title: 'Users and Backends', items: signIn });
  return out;
}

/** The result count the live region reads. */
export function goToCount(sections: readonly GoToSection[]): string {
  const n = sections.reduce((sum, s) => sum + s.items.length, 0);
  return n === 0 ? 'No results' : n === 1 ? '1 result' : `${n} results`;
}
