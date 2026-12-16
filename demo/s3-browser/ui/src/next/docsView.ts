import type { DocEntry } from '../docsBundle';
import type { DocHit } from '../docSearchIndex';
import type { PaletteSection } from '../kit/Palette';
import type { TreeGroup } from '../kit/SidebarTree';
import { withNextFlag } from '../nextUi';
import { buildViewUrl } from '../urlState';

/** The URL of a doc (or, with no id, the docs index) on the new interface. */
export const docHref = (id = ''): string => withNextFlag(buildViewUrl('docs', id));

/** The sidebar of the docs viewer: one category for each doc group. Pure. */
export function docsTreeGroups(grouped: Map<string, DocEntry[]>): TreeGroup[] {
  return Array.from(grouped.entries())
    .filter(([, docs]) => docs.length > 0)
    .map(([group, docs]) => ({ parent: null, category: group, rows: docs.map((d) => ({ id: d.id, label: d.title, href: docHref(d.id) })) }));
}

/** The search results of the docs as the palette's one section. Pure. */
export function docsPaletteSections(hits: readonly DocHit[]): PaletteSection[] {
  if (hits.length === 0) return [];
  return [{ id: 'docs', title: 'Documentation', items: hits.map((h) => ({ key: h.docId, label: h.title, detail: h.group, href: docHref(h.docId), icon: 'file' as const })) }];
}
