import MiniSearch from 'minisearch';
import type { DocEntry } from './docsBundle';
import { docSearchSnippet, docSearchText } from './docSearchText';

export interface DocHit {
  docId: string;
  title: string;
  group: string;
  snippet: string;
  score: number;
}

type DocIndex = MiniSearch<{ id: string; title: string; headings: string; body: string }>;

/** The h2 and h3 headings of a doc as search text. */
function headingText(md: string): string {
  return md.split('\n')
    .filter((l) => /^#{2,3}\s/.test(l))
    .map((l) => l.replace(/^#+\s+/, ''))
    .join(' ');
}

/** THE search index of the docs, for both interfaces: title, headings and body, in that weight. */
export function buildDocIndex(docs: readonly DocEntry[]): DocIndex {
  const index: DocIndex = new MiniSearch({
    fields: ['title', 'headings', 'body'],
    storeFields: ['title'],
    searchOptions: { boost: { title: 10, headings: 5, body: 1 }, fuzzy: 0.2, prefix: true },
  });
  index.addAll(docs.map((d) => ({ id: d.id, title: d.title, headings: headingText(d.content), body: docSearchText(d.content) })));
  return index;
}

/** The best docs for `query` (every word must match), with a snippet each. */
export function searchDocs(index: DocIndex, docs: readonly DocEntry[], query: string, limit = 8): DocHit[] {
  if (!query.trim()) return [];
  return index.search(query, { combineWith: 'AND' }).slice(0, limit).flatMap((r) => {
    const doc = docs.find((d) => d.id === r.id);
    return doc ? [{ docId: r.id, title: doc.title, group: doc.group, snippet: docSearchSnippet(docSearchText(doc.content), query), score: r.score }] : [];
  });
}
