import type { DocEntry } from './docsBundle';
import type { DocHit } from './docSearchIndex';

/** The texts of the docs viewer that both interfaces show. */
export const DOCS_TEXT = {
  hero: 'An S3-compatible proxy that transparently delta-compresses versioned binaries, routes buckets across multiple storage backends, and handles authentication with SigV4 or OAuth.',
  faqLink: 'What problem does this solve?',
  footer: 'Built with Rust + React. Embedded in the binary.',
  loading: 'Loading the documentation',
  noPageHint: (id: string) => `There is no document at /_/docs/${id}. The link can be old or mistyped. Search the docs or open the index.`,
} as const;

/** The docs of a group in reading order; the landing page is itself the README, so no group offers it as a start. Pure. */
export function groupStart(docs: readonly DocEntry[]): DocEntry | undefined {
  return docs.find((d) => d.id !== 'readme');
}

/** "3 results": the live region of the docs search reads it. */
export function hitsStatus(hits: readonly DocHit[]): string {
  return hits.length === 1 ? '1 result' : `${hits.length.toLocaleString('en-US')} results`;
}
