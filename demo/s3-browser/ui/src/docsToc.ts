/** The "On this page" list of a doc: read from its rendered headings. */

/** One "On this page" entry, read from the rendered heading. */
export interface TocItem {
  id: string;
  level: 2 | 3;
  /** Heading text in runs; `code` runs render mono, as in the heading. */
  parts: { text: string; code: boolean }[];
}

/**
 * The TOC comes from the rendered h2/h3 elements, so every entry carries the
 * id that rehype-slug really gave the heading (the old markdown-regex TOC
 * guessed ids and broke on `_`, `[`, `'` and "—"). A changelog version
 * heading shows its version and title, never the hover-only date.
 */
export function readHeadings(root: HTMLElement): TocItem[] {
  const items: TocItem[] = [];
  root.querySelectorAll<HTMLHeadingElement>('article h2[id], article h3[id]').forEach((h) => {
    const level = h.tagName === 'H2' ? 2 : 3;
    const ver = h.querySelector('.cl-ver');
    if (ver) {
      const title = h.querySelector('.cl-title')?.textContent;
      items.push({ id: h.id, level, parts: [{ text: [ver.textContent, title].filter(Boolean).join(' — '), code: false }] });
      return;
    }
    const parts: TocItem['parts'] = [];
    h.childNodes.forEach((n) => {
      const text = n.textContent ?? '';
      if (text) parts.push({ text, code: n.nodeName === 'CODE' });
    });
    if (parts.length) items.push({ id: h.id, level, parts });
  });
  return items;
}

/** The plain text of a heading's runs: the link's title. */
export const tocTitle = (parts: TocItem['parts']) => parts.map((p) => p.text).join('');
