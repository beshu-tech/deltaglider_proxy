// Pure helpers for rendering doc links inside plain validation strings.
// Server-side enforcement messages (config refusals, 403s, check() warnings)
// embed a https://deltaglider.com/docs/... URL; the GUI renders it clickable
// and rewrites it to the in-app docs viewer so operators stay in the product.
// Pure module — unit-tested (src/__tests__/linkify.test.ts).

export interface LinkSegment {
  kind: 'text' | 'link';
  text: string;
  /** Present on links: in-app docs path for deltaglider.com/docs URLs, else the URL itself. */
  href?: string;
}

/** The one capability-boundary doc anchor (mirrors Rust CAPABILITY_DOC_URL). */
export const CAPABILITY_DOC_URL =
  'https://deltaglider.com/docs/how-to/backend-capability-validation';

import { pathToId } from './docsBundle';

const DOCS_URL_RE = /^https:\/\/(?:www\.)?deltaglider\.com\/docs\/([A-Za-z0-9/_.-]+)$/;

/** deltaglider.com/docs/<path> → in-app docs route (`/_/docs/<id>`), using the
 *  one `pathToId` the docs bundle itself uses, so the two cannot disagree.
 *  @public — exercised by src/__tests__/linkify.test.ts. */
export function docsUrlToInAppHref(url: string): string | null {
  const m = url.match(DOCS_URL_RE);
  if (!m) return null;
  return `/_/docs/${pathToId(m[1])}`;
}

/** The link text of a docs page (review finding 12: a person reads a
 *  label, never a raw URL). */
const DOC_LABELS: Record<string, string> = {
  [CAPABILITY_DOC_URL]: 'How to check a backend',
};

/** Pure: the link text of `url`: a label for a deltaglider.com docs page,
 *  else the URL itself. */
function linkLabel(url: string, inApp: string | null): string {
  if (!inApp) return url;
  return DOC_LABELS[url.replace('://www.', '://')] ?? 'Open the docs page';
}

/** Split a plain message into text/link segments. Trailing prose punctuation
 *  after a URL stays text so "see https://…/x." doesn't 404. A docs link's
 *  text is its label ("How to check a backend"), not the URL. */
export function splitLinkSegments(text: string): LinkSegment[] {
  const out: LinkSegment[] = [];
  // A deltaglider.com URL, any https URL, or a path of the in-app docs (`/_/docs/…`, as the proxy writes it in a refusal).
  const re = /https:\/\/[^\s)"'<>]+|\/_\/docs\/[A-Za-z0-9/_.#-]+/g;
  let last = 0;
  let m: RegExpExecArray | null;
  while ((m = re.exec(text)) !== null) {
    const trimmed = m[0].replace(/[.,;:!?]+$/, '');
    if (trimmed.length === 0) continue;
    if (m.index > last) out.push({ kind: 'text', text: text.slice(last, m.index) });
    if (trimmed.startsWith('/_/docs/')) {
      // The same route as the deltaglider.com form: one flat id, then the anchor.
      const [path, anchor] = trimmed.slice('/_/docs/'.length).split('#', 2);
      out.push({ kind: 'link', text: 'Open the docs page', href: `/_/docs/${pathToId(path)}${anchor ? `#${anchor}` : ''}` });
      last = m.index + trimmed.length;
      continue;
    }
    const inApp = docsUrlToInAppHref(trimmed);
    out.push({ kind: 'link', text: linkLabel(trimmed, inApp), href: inApp ?? trimmed });
    last = m.index + trimmed.length;
  }
  if (last < text.length) out.push({ kind: 'text', text: text.slice(last) });
  return out;
}
