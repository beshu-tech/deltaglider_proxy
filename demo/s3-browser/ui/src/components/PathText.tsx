import type { CSSProperties } from 'react';

const WRAPPED: CSSProperties = { display: 'block', minWidth: 0, whiteSpace: 'normal', overflowWrap: 'anywhere' };

/** THE way to show an object path (a key, `bucket/key`, a prefix) in a table cell or a list row: the whole path wraps, never cut in the middle. */
export default function PathText({ text, className, style }: { text: string; className?: string; style?: CSSProperties }) {
  return <span className={className} style={{ ...WRAPPED, ...style }}>{text}</span>;
}
