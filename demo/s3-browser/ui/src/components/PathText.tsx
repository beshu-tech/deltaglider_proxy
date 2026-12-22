import { Fragment, type CSSProperties } from 'react';

const WRAPPED: CSSProperties = { display: 'block', minWidth: 0, whiteSpace: 'normal', overflowWrap: 'anywhere' };

/**
 * THE way to show an object path (a key, `bucket/key`, a prefix) in a table cell or a list row: the whole path wraps.
 * A line breaks after a slash first; only a name longer than the cell is cut inside the name.
 */
export default function PathText({ text, className, style }: { text: string; className?: string; style?: CSSProperties }) {
  const parts = text.match(/[^/]*\/|[^/]+/g) ?? [text];
  return (
    <span className={className} style={{ ...WRAPPED, ...style }}>
      {parts.map((part, i) => (
        <Fragment key={i}>
          {i > 0 && <wbr />}
          {part}
        </Fragment>
      ))}
    </span>
  );
}
