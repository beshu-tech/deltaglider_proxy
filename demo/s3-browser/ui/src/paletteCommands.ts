// The pure parts of a Go To palette, shared by the classic command palette and the new interface.
import type { ReactNode } from 'react';
import { ADMIN_IA } from './components/adminNavigation';
import { readStorage, writeStorage } from './safeStorage';

/** One admin page as a palette command (no action: the caller adds it). */
export interface NavCommand {
  id: string;
  label: string;
  hint: string;
  /** Words beyond the label that the filter matches. */
  keywords: string;
  /** The admin sub-path ("access/users"). */
  path: string;
  icon: ReactNode;
}

/** Every admin page of `ia`, a child as "Parent → Child". Pure. */
export function buildNavCommands(ia: typeof ADMIN_IA = ADMIN_IA): NavCommand[] {
  const out: NavCommand[] = [];
  for (const group of ia) {
    for (const entry of group.entries) {
      out.push({
        id: `nav:${entry.path}`,
        label: entry.label,
        hint: `Go to ${group.group} → ${entry.label}`,
        keywords: `${group.group} ${entry.label} ${entry.path}`,
        path: entry.path,
        icon: entry.icon,
      });
      for (const child of entry.children ?? []) {
        out.push({
          id: `nav:${child.path}`,
          label: `${entry.label} → ${child.label}`,
          hint: `Go to ${group.group} → ${entry.label} → ${child.label}`,
          keywords: `${group.group} ${entry.label} ${child.label} ${child.path}`,
          path: child.path,
          icon: child.icon,
        });
      }
    }
  }
  return out;
}

/** 0 for no match; a substring beats a subsequence, a prefix beats both, a shorter text wins a tie. Pure. */
export function scoreMatch(needle: string, haystack: string): number {
  if (!needle) return 1;
  const n = needle.toLowerCase();
  const h = haystack.toLowerCase();
  if (h.includes(n)) return h.startsWith(n) ? 1000 : 500 + (100 - h.length);
  let i = 0;
  for (const ch of h) {
    if (ch === n[i]) i += 1;
    if (i === n.length) break;
  }
  return i === n.length ? 100 + (50 - h.length) : 0;
}

/** The most recent ids first, at most `max`, kept in local storage under `key`. */
export function recentsStore(key: string, max = 5) {
  const load = (): string[] => {
    const raw = readStorage(key);
    if (!raw) return [];
    try {
      const parsed: unknown = JSON.parse(raw);
      return Array.isArray(parsed) ? parsed.filter((x): x is string => typeof x === 'string').slice(0, max) : [];
    } catch {
      return [];
    }
  };
  const push = (id: string): string[] => {
    const next = [id, ...load().filter((x) => x !== id)].slice(0, max);
    writeStorage(key, JSON.stringify(next));
    return next;
  };
  return { load, push };
}
