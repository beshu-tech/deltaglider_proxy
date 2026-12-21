import type { CSSProperties } from 'react';
import { useIsNarrow } from '../useIsNarrow';
import { BREAKPOINT } from './shared-styles';
import TruncatedName from './TruncatedName';

const WRAPPED: CSSProperties = { display: 'block', minWidth: 0, whiteSpace: 'normal', overflowWrap: 'anywhere' };

/**
 * THE way to show an object path (a key, `bucket/key`, a prefix) in a table cell or a list row:
 * a phone has no room to cut the middle, so the whole path wraps; a wider screen cuts the middle (<TruncatedName>).
 * `wrap` forces the wrapped form for a stacked layout that is wider than a phone.
 */
export default function PathText({ text, className, style, wrap }: { text: string; className?: string; style?: CSSProperties; wrap?: boolean }) {
  const phone = useIsNarrow(BREAKPOINT.phone);
  if (wrap ?? phone) return <span className={className} style={{ ...WRAPPED, ...style }}>{text}</span>;
  return <TruncatedName text={text} className={className} style={style} />;
}
