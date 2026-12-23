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

const DOCS_URL_RE = /^https:\/\/(?:www\.)?deltaglider\.com\/docs\/([A-Za-z0-9/_.-]+)(?:#([A-Za-z0-9_-]+))?$/;

/** deltaglider.com/docs/<path> → in-app docs route (`/_/docs/<id>`), using the
 *  one `pathToId` the docs bundle itself uses, so the two cannot disagree.
 *  @public — exercised by src/__tests__/linkify.test.ts. */
export function docsUrlToInAppHref(url: string): string | null {
  const m = url.match(DOCS_URL_RE);
  if (!m) return null;
  return `/_/docs/${pathToId(m[1])}${m[2] ? `#${m[2]}` : ''}`;
}

/** The link text of a docs page. It reads after "See" in a sentence, so it is a lower-case noun phrase. */
export const DOC_LABELS: Record<string, string> = {
  [CAPABILITY_DOC_URL]: 'the backend check guide',
  'https://deltaglider.com/docs/reference/configuration#s3-backend': 'the S3 backend docs',
  'https://deltaglider.com/docs/reference/s3-api-compatibility#reserved-and-normalised-keys': 'the reserved key rules',
  'https://deltaglider.com/docs/how-to/move-a-bucket-between-backends': 'the guide to move a bucket',
};

const DOCS_FALLBACK_LABEL = 'the docs';

/** Pure: the link text of a docs page; a page with no entry in DOC_LABELS gets "the docs". */
function docLabel(url: string): string {
  return DOC_LABELS[url.replace('://www.', '://')] ?? DOCS_FALLBACK_LABEL;
}

/** Pure: the link text of `url`: a label for a deltaglider.com docs page,
 *  else the URL itself. */
function linkLabel(url: string, inApp: string | null): string {
  return inApp ? docLabel(url) : url;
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
      out.push({ kind: 'link', text: docLabel(`https://deltaglider.com/docs/${path}${anchor ? `#${anchor}` : ''}`), href: `/_/docs/${pathToId(path)}${anchor ? `#${anchor}` : ''}` });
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
