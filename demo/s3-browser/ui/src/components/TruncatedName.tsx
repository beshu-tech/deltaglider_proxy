import { useLayoutEffect, useRef, useState, type CSSProperties } from 'react';
import { showText } from '../displayText';
import { splitForMiddleEllipsis } from '../nameTruncation';

/**
 * TruncatedName — THE way to show an object key, a bucket name or a rule
 * name in a space that can be too narrow.
 *
 * A name that does not fit is cut in the MIDDLE: the end stays visible, so
 * `…-linux-amd64.tar.gz` and `…-linux-arm64.tar.gz`, or `releases-prod` and
 * `releases-dr`, never render as the same line. A plain
 * `text-overflow: ellipsis` cuts the end, which is where names differ.
 *
 *   <TruncatedName text={bucket.name} />                    // hover = full name
 *   <TruncatedName text={key} title={false} />              // the row has a title already
 *   <TruncatedName text={rule.name} style={{ fontWeight: 600 }} />
 *
 * The component is one flex line. Give its parent `minWidth: 0` (a flex or
 * grid child) or a `maxWidth`, so it can shrink. `tailChars` sets the most
 * characters kept at the end (20 by default).
 *
 * The tail always holds the file extension. If the tail alone is wider than
 * the space, it is cut at its START (`direction: rtl`), so the end stays. Only the head shows an ellipsis (the tail is clipped), so a cut name has one.
 *
 * A name that fits stays ONE text node (so `getByText(name)` finds it); the
 * split into a cut head and a fixed tail happens only while the name
 * overflows, measured on layout and on every resize.
 */
// The split halves are hidden from assistive tech: a screen reader reads the name once, whole.
const HIDDEN: CSSProperties = { position: 'absolute', width: 1, height: 1, overflow: 'hidden', clip: 'rect(0 0 0 0)', whiteSpace: 'pre' };
// `pre` keeps the spaces at the cut: `nowrap` drops a space at the end of the head and at the start of the tail.
const KEEP_SPACES: CSSProperties = { whiteSpace: 'pre' };

export default function TruncatedName({
  text: raw,
  style,
  title,
  tailChars,
  className,
}: {
  text: string;
  style?: CSSProperties;
  /** The hover text: the full text by default; `false` when an ancestor has one. */
  title?: string | false;
  tailChars?: number;
  className?: string;
}) {
  const text = showText(raw);
  const { head, tail } = splitForMiddleEllipsis(text, tailChars);
  const rootRef = useRef<HTMLSpanElement>(null);
  const [split, setSplit] = useState(false);
  // Root widths where the joined name overflowed again: the two layouts can disagree.
  const flips = useRef<{ text: string; joinedAt: number | null; noFit: number }>({ text, joinedAt: null, noFit: 0 });

  useLayoutEffect(() => {
    const root = rootRef.current;
    if (!root || !tail) {
      setSplit(false);
      return;
    }
    const memo = flips.current.text === text ? flips.current : (flips.current = { text, joinedAt: null, noFit: 0 });
    const check = () => {
      const headEl = root.firstElementChild as HTMLElement | null;
      if (!headEl) return;
      if (!split) {
        if (headEl.scrollWidth > headEl.clientWidth + 1) {
          // The join at this root width overflowed: never join at it again.
          if (memo.joinedAt !== null) memo.noFit = Math.max(memo.noFit, memo.joinedAt);
          memo.joinedAt = null;
          setSplit(true);
        }
      } else {
        const tailEl = headEl.nextElementSibling as HTMLElement | null;
        const needed = headEl.scrollWidth + (tailEl?.scrollWidth ?? 0);
        if (needed <= root.clientWidth && root.clientWidth > memo.noFit) {
          memo.joinedAt = root.clientWidth;
          setSplit(false);
        }
      }
    };
    check();
    if (typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(check);
    observer.observe(root);
    return () => observer.disconnect();
  }, [split, text, tail]);

  const cut: CSSProperties = { ...KEEP_SPACES, overflow: 'hidden', textOverflow: 'ellipsis', minWidth: 0, flexShrink: 1 };
  // The head gives way first; a tail wider than 65% of the space loses its START, so the end stays.
  const headCut: CSSProperties = { ...cut, flexShrink: 1000 };
  const tailCut: CSSProperties = { ...KEEP_SPACES, flexShrink: 1, minWidth: '3ch', maxWidth: '65%', overflow: 'hidden', textOverflow: 'clip', direction: 'rtl', textAlign: 'left' };
  return (
    <span
      ref={rootRef}
      className={className}
      data-truncate=""
      title={title === false ? undefined : (title ?? text)}
      style={{ position: 'relative', display: 'flex', minWidth: 0, maxWidth: '100%', whiteSpace: 'nowrap', ...style }}
    >
      {split && tail ? (
        <>
          <span style={headCut} aria-hidden="true">{head}</span>
          <span style={tailCut} aria-hidden="true"><bdi style={{ direction: 'ltr' }}>{tail}</bdi></span>
          <span style={HIDDEN}>{text}</span>
        </>
      ) : (
        <span style={cut}>{text}</span>
      )}
    </span>
  );
}
