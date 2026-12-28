import { useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import ReactMarkdown, { type Components } from 'react-markdown';
import mermaid from 'mermaid';
import { CheckOutlined, CopyOutlined } from '@ant-design/icons';
import type { DocEntry } from '../docsBundle';
import { DOC_REHYPE_PLUGINS, DOC_REMARK_PLUGINS, classifyDocHref, splitMermaid, themedShotSrc } from '../docsMarkdown';
import DocTable from './DocTable';
import Lightbox from './Lightbox';
import ScrollBox from './ScrollBox';
import { useScrollFocus } from '../hooks/useScrollFocus';
import { useCopyToClipboard } from '../useCopyToClipboard';
import { useColors, useTheme } from '../ThemeContext';
import { mermaidConfig, mermaidDisplayWidth } from '../mermaidTheme';
import '../docs.css';

mermaid.initialize({
  startOnLoad: false,
  securityLevel: 'strict',
  flowchart: { useMaxWidth: false },
  sequence: { useMaxWidth: false },
});

/** Self-contained Mermaid diagram React component.
 * After render, measures the actual content bbox and rewrites the viewBox
 * to fit tightly — Mermaid's default viewBox is often 2-3x larger than the content. */
function Mermaid({ chart, caption }: { chart: string; caption?: string }) {
  const ref = useRef<HTMLDivElement>(null);
  const [svg, setSvg] = useState('');
  const { isDark } = useTheme();
  const colors = useColors();
  useScrollFocus(ref, 'Diagram', svg);

  useEffect(() => {
    let cancelled = false;
    const id = `mermaid-${Math.random().toString(36).slice(2, 8)}`;
    // Re-apply theme-aware variables before each render so diagrams track light/dark theme instead of a frozen palette.
    // the active light/dark theme, in the brand palette (D48).
    mermaid.initialize(mermaidConfig(colors, isDark));
    mermaid.render(id, chart).then(({ svg: rendered }) => {
      if (!cancelled) setSvg(rendered);
    }).catch(console.warn);
    return () => { cancelled = true; };
  }, [chart, isDark, colors]);

  // After SVG is in the DOM, try to tighten the viewBox to fit the
  // drawn content — Mermaid's default is often 2-3× too tall, which
  // wastes vertical space.
  //
  // CAVEAT (fixed 2026-04-22): `getBBox()` on a Mermaid subgraph
  // root element returns a bounding box tens-of-thousands of pixels
  // wide — an internal Mermaid quirk where each subgraph's `<g>`
  // has invisible label-layout elements far outside its visible
  // extent. Rewriting the SVG's `viewBox` + `width` with that number
  // produced ~17,000-px wide SVGs that rendered as two tiny squares
  // at opposite edges of the container.
  //
  // The safe path: trust Mermaid's initial values. They're derived
  // from the actual layout and set `style="max-width: 100%"`, which
  // already handles responsive sizing. We only rewrite when the
  // measured bbox is strictly smaller than the initial viewBox
  // (the tightening case we wanted) AND stays within a sane ratio.
  useEffect(() => {
    if (!svg || !ref.current) return;
    const svgEl = ref.current.querySelector('svg');
    if (!svgEl) return;

    // Preserve the initial viewBox as the authoritative size from
    // Mermaid. We compare against this to detect getBBox-blowout.
    const initialViewBox = svgEl.getAttribute('viewBox');
    if (!initialViewBox) return;
    const parts = initialViewBox.split(/\s+/).map(Number);
    if (parts.length !== 4 || parts.some((n) => !Number.isFinite(n))) return;
    const [, , initW, initH] = parts;
    // Draw at a width that fits, but never so small that the text drops
    // under 12 px: the box scrolls sideways instead (D48).
    const size = (naturalW: number) => {
      const containerW = ref.current?.clientWidth ?? 0;
      if (containerW <= 0) return;
      svgEl.style.width = `${mermaidDisplayWidth(naturalW, containerW)}px`;
      svgEl.style.maxWidth = 'none';
      svgEl.style.height = 'auto';
    };
    size(initW);

    try {
      const bb = svgEl.getBBox();
      // Guard against the subgraph-bbox blowout. If either dimension
      // is >1.5× the initial viewBox, the bbox is bogus — leave the
      // initial values in place.
      if (
        !Number.isFinite(bb.width) ||
        !Number.isFinite(bb.height) ||
        bb.width <= 0 ||
        bb.height <= 0 ||
        bb.width > initW * 1.5 ||
        bb.height > initH * 1.5
      ) {
        return;
      }
      const pad = 16;
      const w = Math.ceil(bb.width + pad * 2);
      const h = Math.ceil(bb.height + pad * 2);
      svgEl.setAttribute('viewBox', `${bb.x - pad} ${bb.y - pad} ${w} ${h}`);
      svgEl.setAttribute('width', String(w));
      svgEl.setAttribute('height', String(h));
      size(w);
    } catch {
      // getBBox can fail if SVG is not visible — fine, keep Mermaid's defaults.
    }
  }, [svg]);
  return (
    <Lightbox caption={caption}>
      <div ref={ref} className="mermaid-diagram" dangerouslySetInnerHTML={{ __html: svg }} />
    </Lightbox>
  );
}


/**
 * A changelog version heading: `v<X.Y.Z[suffix]>` then an optional
 * ` — <YYYY-MM-DD>` date then an optional ` — <title>`. Capture groups:
 * [1] version, [2] date, [3] title. Matches all three real shapes
 * (version only / version+date / version+date+title) and skips ordinary
 * headings — even "Fixed — CI" (no `v` prefix). Mirrors VERSION_HEADING_RE
 * in marketing/src/lib/renderDoc.ts; verified against the full CHANGELOG corpus.
 */
const VERSION_HEADING_RE = /^(v\d+\.\d+\.\d+\S*)(?:\s*[—-]\s*(\d{4}-\d{2}-\d{2}))?(?:\s*[—-]\s*(.+))?$/;

/**
 * Split a changelog version heading into version / hover-date / title.
 * Returns null for any non-version heading so the caller renders it
 * untouched. Tolerates ReactMarkdown passing children as a string or array.
 */
function splitVersionHeading(children: ReactNode): { version: string; date?: string; title?: string } | null {
  const m = nodeToText(children).trim().match(VERSION_HEADING_RE);
  if (!m) return null;
  return { version: m[1], date: m[2], title: m[3] };
}

/** Flatten ReactMarkdown heading children to plain text. */
function nodeToText(node: ReactNode): string {
  if (typeof node === 'string' || typeof node === 'number') return String(node);
  if (Array.isArray(node)) return node.map(nodeToText).join('');
  return '';
}

/** A fenced code block with a copy button (the website has the same). */
function CodeBlock({ children, copyCode, ...props }: React.HTMLAttributes<HTMLPreElement> & { copyCode: (text: string) => Promise<boolean> }) {
  const ref = useRef<HTMLPreElement>(null);
  useScrollFocus(ref, 'Code');
  const [copied, setCopied] = useState(false);
  useEffect(() => {
    if (!copied) return;
    const t = setTimeout(() => setCopied(false), 1800);
    return () => clearTimeout(t);
  }, [copied]);
  return (
    <div className="docs-pre-wrap">
      <pre ref={ref} {...props}>{children}</pre>
      <button
        type="button"
        className={`docs-copy-btn${copied ? ' is-copied' : ''}`}
        aria-label="Copy the code to the clipboard"
        title="Copy the code"
        onClick={() => { void copyCode(ref.current?.innerText ?? '').then((ok) => ok && setCopied(true)); }}
      >
        {copied ? <CheckOutlined aria-hidden="true" /> : <CopyOutlined aria-hidden="true" />}
        <span>{copied ? 'Copied' : 'Copy'}</span>
      </button>
    </div>
  );
}

interface ArticleProps {
  doc: DocEntry;
  /** A link to another doc (at a heading): true when it names a doc. */
  onDocLink: (file: string, anchor: string) => boolean;
  /** The real address of a link to another doc, so a new tab and Copy link work. */
  docLinkHref?: (file: string, anchor: string) => string | undefined;
  /** A link to a heading of this doc. */
  onAnchor: (id: string) => void;
  /** Folds in under the title (a phone's "On this page"). */
  inlineToc: ReactNode;
  /** Copies a code block and says so; the interface's own toast. Default: the classic one. */
  copyCode?: (text: string) => Promise<boolean>;
  /** Above the text, at the end of the line (Copy page). */
  actions?: ReactNode;
}

/** One doc as an article: the markdown, its diagrams, tables, shots and links. Both interfaces render it. */
export default function DocsArticle({ doc, onDocLink, docLinkHref, onAnchor, inlineToc, copyCode, actions }: ArticleProps) {
  const { isDark } = useTheme();
  const { copy: classicCopy } = useCopyToClipboard();
  const copy = useMemo(() => copyCode ?? ((text: string) => classicCopy(text, { successMessage: 'Code copied' })), [copyCode, classicCopy]);
  const markdownComponents = useMemo<Components>(() => ({
    a: ({ href, children, node: _node, ...props }) => {
      const target = href ? classifyDocHref(href) : null;
      if (target?.kind === 'doc') {
        return (
          <a
            {...props}
            href={docLinkHref?.(target.file, target.anchor) ?? '#'}
            onClick={(e) => {
              // A modified click (new tab, window) keeps the browser's own link behaviour.
              if (e.ctrlKey || e.metaKey || e.shiftKey || e.altKey || e.button !== 0) return;
              e.preventDefault();
              onDocLink(target.file, target.anchor);
            }}
          >
            {children}
          </a>
        );
      }
      if (target?.kind === 'anchor') {
        return (
          <a {...props} href={href} onClick={(e) => { e.preventDefault(); onAnchor(target.anchor); }}>
            {children}
          </a>
        );
      }
      if (href && (href.startsWith('http://') || href.startsWith('https://'))) {
        return <a {...props} href={href} target="_blank" rel="noopener noreferrer">{children}</a>;
      }
      return <a {...props} href={href}>{children}</a>;
    },
    pre: ({ node: _node, ...props }) => <CodeBlock {...props} copyCode={copy} />,
    // Tables scroll inside their own box, so a wide one never widens the page.
    // A long table gets a filter box.
    table: ({ node: _node, ...props }) => (
      props.className?.split(' ').includes('docs-table-filterable')
        ? <DocTable {...props} />
        : <ScrollBox label="Table" className="docs-table-wrap"><table {...props} /></ScrollBox>
    ),
    // On a phone, "On this page" folds in right under the title.
    h1: ({ children, node: _node, ...props }) => (
      <>
        <h1 {...props} tabIndex={-1}>{children}</h1>
        {inlineToc}
      </>
    ),
    // Wrap images in Lightbox — alt text becomes the caption, and the caption names the figure: the image itself has no second alt (axe image-redundant-alt). A pipeline
    // screenshot shows its light or dark variant (themedShotSrc).
    img: ({ alt, src, node: _node, ...props }) => (
      <Lightbox caption={alt}>
        <img {...props} alt="" src={themedShotSrc(typeof src === 'string' ? src : undefined, isDark)} loading="lazy" style={{ width: '100%', display: 'block' }} />
      </Lightbox>
    ),
    // Changelog version headings ("vX.Y.Z — DATE"): show the
    // version, tuck the release date behind a hover reveal.
    // Non-version h2s pass through unchanged. The rehypeSlug
    // `id` is preserved so anchors + the ToC still work.
    h2: ({ children, node: _node, ...props }) => {
      const split = splitVersionHeading(children);
      if (!split) return <h2 {...props}>{children}</h2>;
      return (
        <h2 {...props} className="cl-version">
          <span className="cl-ver">{split.version}</span>
          {split.title && <span className="cl-title">{split.title}</span>}
          {split.date && <span className="cl-date">{split.date}</span>}
        </h2>
      );
    },
    // "Last updated: …" line → a small top-right badge.
    p: ({ children, node: _node, ...props }) => {
      const text = nodeToText(children).trim();
      if (/^last updated:/i.test(text)) {
        return <p {...props} className="cl-updated">{children}</p>;
      }
      return <p {...props}>{children}</p>;
    },
  }), [onDocLink, docLinkHref, onAnchor, inlineToc, isDark, copy]);

  return (
    <article className="docs-content" style={{ flex: 1, minWidth: 0 }}>
      {actions && <div className="docs-page-actions">{actions}</div>}
      {splitMermaid(doc.content).map((segment) =>
        segment.type === 'mermaid' ? (
          // Key by diagram content so reordering blocks doesn't reuse stale SVG state
          <Mermaid key={`mermaid-${segment.content}`} chart={segment.content} caption={segment.caption} />
        ) : (
          <ReactMarkdown
            key={`text-${segment.content}`}
            remarkPlugins={DOC_REMARK_PLUGINS}
            rehypePlugins={DOC_REHYPE_PLUGINS}
            components={markdownComponents}
          >
            {segment.content}
          </ReactMarkdown>
        )
      )}
    </article>
  );
}
