import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { findDocByFilename, type DocEntry } from '../docsBundle';
import { readHeadings, type TocItem } from '../docsToc';
import { useDocs } from '../queries/docs';
import { setOpenDocTitle } from '../pageTitle';
import { focusWhenPresent } from '../kit/focus';

const EMPTY_DOCS: DocEntry[] = [];
const EMPTY_GROUPS: readonly string[] = [];

/**
 * The state of the documentation viewer, for both interfaces: the bundle, the open doc, the
 * headings of its page and the scroll to them. `onOpenDoc` puts a doc in the URL (each interface keeps its own flag).
 */
export function useDocsViewer({ docId, onOpenDoc, hrefOf }: { docId?: string; onOpenDoc: (id: string) => void; hrefOf: (id: string) => string }) {
  // Docs arrive at runtime from the session-gated /_/api/docs (see docsBundle.ts); until then the list is empty.
  const { data: bundle, error: docsError, refetch } = useDocs();
  const docs = bundle?.docs ?? EMPTY_DOCS;
  const docGroups = bundle?.groups ?? EMPTY_GROUPS;

  const resolvedId = (docId && docs.some((d) => d.id === docId)) ? docId : docs[0]?.id || '';
  const [selectedId, setSelectedIdState] = useState(resolvedId);
  // The URL leads (back and forward); with no doc in it, the default shows.
  useEffect(() => {
    if (docId && docs.some((d) => d.id === docId)) setSelectedIdState(docId);
    else if (!docId) setSelectedIdState(docs[0]?.id || '');
  }, [docId, docs]);

  // A heading to scroll to once the next doc has rendered: from a "page.md#section" link, or the URL hash.
  const pendingAnchor = useRef(typeof window !== 'undefined' ? decodeURIComponent(window.location.hash.slice(1)) : '');
  const contentRef = useRef<HTMLDivElement>(null);
  // Opening a doc moves focus to its title (a result or a link that left the page must not drop it on <body>).
  const selectDoc = useCallback((id: string) => {
    setSelectedIdState(id);
    onOpenDoc(id);
    const title = () => contentRef.current?.querySelector<HTMLElement>('article h1') ?? null;
    const before = title();
    // The new doc's title, not the one that is about to leave.
    focusWhenPresent(() => {
      const now = title();
      return now !== before ? now : null;
    });
  }, [onOpenDoc]);

  const [activeHeading, setActiveHeading] = useState('');
  const [headings, setHeadings] = useState<TocItem[]>([]);

  const selectedDoc = useMemo(() => docs.find((d) => d.id === selectedId), [selectedId, docs]);
  // An address that names no doc (an old or mistyped link): say so instead of the landing page.
  const unknownDocId = !!bundle && !!docId && !docs.some((d) => d.id === docId);
  const showLanding = !!bundle && !unknownDocId && (selectedId === 'readme' || !selectedDoc);
  const openTitle = showLanding || unknownDocId ? undefined : selectedDoc?.title;
  useEffect(() => {
    setOpenDocTitle(openTitle);
    return () => setOpenDocTitle(undefined);
  }, [openTitle]);

  // Scroll only the content pane: scrollIntoView would also scroll every ancestor and push the header away.
  const scrollToHeading = useCallback((id: string, smooth = true) => {
    const pane = contentRef.current;
    const el = id && pane ? pane.querySelector(`#${CSS.escape(id)}`) : null;
    if (!pane || !el) return false;
    const top = pane.scrollTop + el.getBoundingClientRect().top - pane.getBoundingClientRect().top - 16;
    pane.scrollTo({ top, behavior: smooth ? 'smooth' : 'auto' });
    setActiveHeading(id);
    return true;
  }, []);

  // New doc: scroll to top, read its headings, then honour a pending anchor.
  useEffect(() => {
    const root = contentRef.current;
    root?.scrollTo(0, 0);
    setActiveHeading('');
    setHeadings(root && selectedDoc && !showLanding ? readHeadings(root) : []);
    const anchor = pendingAnchor.current;
    if (anchor && selectedDoc) {
      pendingAnchor.current = '';
      // After layout, so the offset is measured on the new doc.
      const frame = requestAnimationFrame(() => { scrollToHeading(anchor, false); });
      return () => cancelAnimationFrame(frame);
    }
  }, [selectedDoc, showLanding, scrollToHeading]);

  // Active heading = the last one scrolled past the top band of the pane. A scroll listener: an
  // IntersectionObserver only reports headings that cross the band, so a long section kept a stale one.
  useEffect(() => {
    const el = contentRef.current;
    if (!el || headings.length === 0) return;
    let frame = 0;
    const update = () => {
      frame = 0;
      const top = el.getBoundingClientRect().top + 96;
      let current = '';
      for (const h of headings) {
        const node = el.querySelector(`#${CSS.escape(h.id)}`);
        if (node && node.getBoundingClientRect().top <= top) current = h.id;
        else if (node) break;
      }
      setActiveHeading(current);
    };
    const onScroll = () => { if (!frame) frame = requestAnimationFrame(update); };
    update();
    el.addEventListener('scroll', onScroll, { passive: true });
    return () => {
      el.removeEventListener('scroll', onScroll);
      if (frame) cancelAnimationFrame(frame);
    };
  }, [headings]);

  // A link inside a doc: another doc (optionally at a heading) or a heading on this page.
  const handleDocLink = useCallback((file: string, anchor: string) => {
    const doc = findDocByFilename(docs, file, selectedDoc?.filename);
    if (!doc) return false;
    if (doc.id === selectedId) {
      scrollToHeading(anchor);
    } else {
      pendingAnchor.current = anchor;
      selectDoc(doc.id);
    }
    return true;
  }, [docs, selectedDoc, selectedId, selectDoc, scrollToHeading]);

  // The deep-link URL of a link to another doc; none when no doc matches.
  const docLinkHref = useCallback((file: string, anchor: string) => {
    const doc = findDocByFilename(docs, file, selectedDoc?.filename);
    return doc ? hrefOf(doc.id) + (anchor ? `#${encodeURIComponent(anchor)}` : '') : undefined;
  }, [docs, selectedDoc, hrefOf]);

  // Docs by group, in each group sorted by `order` (stable across title edits).
  const grouped = useMemo(() => {
    const map = new Map<string, DocEntry[]>();
    for (const g of docGroups) map.set(g, []);
    for (const d of docs) map.get(d.group)?.push(d);
    for (const [, list] of map) list.sort((a, b) => a.order - b.order);
    return map;
  }, [docs, docGroups]);

  return {
    bundle, docsError, refetch, docs, grouped, selectedId, selectedDoc, unknownDocId, showLanding,
    headings, activeHeading, contentRef, selectDoc, scrollToHeading, handleDocLink, docLinkHref,
  };
}
