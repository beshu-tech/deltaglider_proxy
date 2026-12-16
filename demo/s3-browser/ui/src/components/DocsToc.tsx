import type { CSSProperties } from 'react';
import { tocTitle, type TocItem } from '../docsToc';

/** A code token in a heading has no break point: wider than the column it
 *  was cut at the edge. It ends in an ellipsis instead; the link's title
 *  holds the full heading. Prose still wraps. */
const TOC_CODE_STYLE: CSSProperties = {
  display: 'inline-block',
  maxWidth: '100%',
  overflow: 'hidden',
  textOverflow: 'ellipsis',
  whiteSpace: 'nowrap',
  verticalAlign: 'bottom',
};

function TocLabel({ parts }: { parts: TocItem['parts'] }) {
  return <>{parts.map((p, i) => (p.code ? <code key={i} style={TOC_CODE_STYLE}>{p.text}</code> : <span key={i}>{p.text}</span>))}</>;
}

/** The links of "On this page", the current heading marked when `active` is given. */
export function TocLinks({ headings, active, onPick }: { headings: TocItem[]; active?: string; onPick: (id: string) => void }) {
  return (
    <>
      {headings.map((h) => (
        <a
          key={h.id}
          href={`#${h.id}`}
          className={[h.level === 3 ? 'toc-h3' : '', active === h.id ? 'active' : ''].filter(Boolean).join(' ') || undefined}
          title={tocTitle(h.parts)}
          aria-current={active === h.id ? 'location' : undefined}
          onClick={(e) => { e.preventDefault(); onPick(h.id); }}
        >
          <TocLabel parts={h.parts} />
        </a>
      ))}
    </>
  );
}

/** "On this page" folded in under the title (a phone). It has no current heading: that would re-render the whole article on every scroll step. */
export function InlineToc({ headings, onPick }: { headings: TocItem[]; onPick: (id: string) => void }) {
  return (
    <details className="docs-toc-inline">
      <summary>On this page</summary>
      <nav className="docs-toc" aria-label="On this page">
        <TocLinks headings={headings} onPick={onPick} />
      </nav>
    </details>
  );
}
