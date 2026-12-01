// docDrawings.ts — which docs page gets which drawing, and where.
// The markdown in docs/product stays plain: the product viewer, GitHub and
// the .md endpoints read the same files and cannot render a drawing. The
// website puts each drawing at the end of a section, before the heading
// named here, or in place of a mermaid diagram that tells the same story.
// docDrawings.test.ts fails when a heading id or a diagram no longer exists.

export type DocDrawing =
  | 'write-path' | 'read-path' | 'key-custody'
  | 'backends' | 'versioning' | 'compute-tax' | 'migration-routes';

export type DocDrawingSlot =
  /** Before the heading with this id. */
  | { before: string; drawing: DocDrawing }
  /** In place of the n-th (from 1) mermaid diagram of the page. */
  | { mermaid: number; drawing: DocDrawing };

/** Indexed by the docs/product path of the page (no extension). */
export const DOC_DRAWINGS: Record<string, DocDrawingSlot[]> = {
  'explanation/delta-compression': [
    { before: 'the-get-path-and-why-you-can-trust-it', drawing: 'write-path' },
    { mermaid: 1, drawing: 'read-path' },
  ],
  'explanation/multi-backend-architecture': [{ mermaid: 1, drawing: 'backends' }],
  'explanation/versioning-vs-s3-versioning': [{ before: 'what-deltaglider-does-with-the-versioning-api', drawing: 'versioning' }],
  'explanation/the-compute-tax': [{ before: 'what-pays-no-tax-at-all', drawing: 'compute-tax' }],
  'explanation/how-migration-works': [{ before: 'what-rebuilds-each-object-on-write-means', drawing: 'migration-routes' }],
  'tutorials/first-delta-savings': [
    { before: 'what-you-built', drawing: 'read-path' },
  ],
  'explanation/encryption-at-rest': [
    { before: 'why-a-bucket-can-have-its-own-key', drawing: 'key-custody' },
  ],
};

export type DocPart = { html: string } | { drawing: DocDrawing };

/**
 * Cut rendered doc HTML for `slots`: at a heading (the drawing goes before
 * it) or around a mermaid diagram (the drawing replaces it). A slot whose
 * target is absent is skipped (the test refuses that state), so the page
 * still renders whole.
 */
export function splitForDrawings(html: string, slots: DocDrawingSlot[]): DocPart[] {
  const diagrams = [...html.matchAll(/<pre class="mermaid">[\s\S]*?<\/pre>/g)];
  const cuts = slots
    .map((s) => {
      if ('before' in s) {
        const at = html.search(new RegExp(`<h[2-6][^>]*\\bid="${s.before}"`));
        return { at, end: at, drawing: s.drawing };
      }
      const m = diagrams[s.mermaid - 1];
      return m ? { at: m.index!, end: m.index! + m[0].length, drawing: s.drawing } : { at: -1, end: -1, drawing: s.drawing };
    })
    .filter((c) => c.at >= 0)
    .sort((a, b) => a.at - b.at);
  const parts: DocPart[] = [];
  let from = 0;
  for (const c of cuts) {
    parts.push({ html: html.slice(from, c.at) }, { drawing: c.drawing });
    from = c.end;
  }
  parts.push({ html: html.slice(from) });
  return parts;
}
