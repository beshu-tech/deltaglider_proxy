import { Fragment, useEffect, useRef, type ReactNode } from 'react';
import { Link } from 'react-aria-components';
import { Icon } from '../kit/Icon';
import { splitLinkSegments } from '../linkifyDocUrl';

/** A server sentence with its https links as links (a new tab, so the dialog keeps its state); the rest stays text. */
export function LinkedText({ text }: { text: string }) {
  return (
    <>
      {splitLinkSegments(text).map((seg, i) =>
        seg.kind === 'link' ? (
          <Link key={i} href={seg.href} target="_blank" rel="noopener noreferrer">{seg.text}</Link>
        ) : (
          <Fragment key={i}>{seg.text}</Fragment>
        ),
      )}
    </>
  );
}

/** An error of a form dialog: announced, in the alert colour, and brought into view when the form scrolls. */
export function DialogError({ children }: { children: ReactNode }) {
  const ref = useRef<HTMLParagraphElement>(null);
  useEffect(() => {
    ref.current?.scrollIntoView?.({ block: 'nearest' });
  }, []);
  return <p ref={ref} role="alert" className="next-dialog-note kit-dialog__error">{children}</p>;
}

/** The busy line or the error of a form dialog: one place each, announced. */
export function DialogStatus({ busy, busyText, error }: { busy: boolean; busyText: string; error: string | null }) {
  if (busy) return <p role="status" className="next-dialog-note">{busyText}</p>;
  return error ? <DialogError><LinkedText text={error} /></DialogError> : null;
}

/** A warning in a dialog: an icon and one or two sentences. */
export function Callout({ id, children }: { id?: string; children: string }) {
  return (
    <p id={id} className="next-callout">
      <Icon name="warning" />
      <span>{children}</span>
    </p>
  );
}
