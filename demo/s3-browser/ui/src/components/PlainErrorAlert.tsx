import { useEffect, useRef, type CSSProperties } from 'react';
import { Alert } from './Alert';
import type { PlainError } from '../adminApi';
import { LinkifiedText } from './LinkifiedText';

/**
 * An error Alert for a `PlainError` (see `plainError` in adminApi/core):
 * the plain sentence as the title, and the raw server text folded away
 * under "Details" for a support request or a log search. It scrolls into view
 * when it shows: a form that scrolls would keep it above the viewport.
 */
export default function PlainErrorAlert({ error, style }: { error: PlainError; style?: CSSProperties }) {
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    ref.current?.scrollIntoView?.({ block: 'nearest' });
  }, []);
  return (
    <div ref={ref} style={style}>
    <Alert
      type="error"
      showIcon
      // A doc link in the sentence (a refusal names its how-to) is clickable.
      title={<LinkifiedText text={error.text} />}
      description={
        error.details ? (
          <details>
            <summary style={{ cursor: 'pointer', fontSize: 12 }}>Details</summary>
            <code style={{ display: 'block', marginTop: 4, fontSize: 11, overflowWrap: 'anywhere', whiteSpace: 'pre-wrap' }}>
              {error.details}
            </code>
          </details>
        ) : undefined
      }
    />
    </div>
  );
}
