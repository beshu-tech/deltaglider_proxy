import { Icon } from '../kit/Icon';

/** The busy line or the error of a form dialog: one place each, announced. */
export function DialogStatus({ busy, busyText, error }: { busy: boolean; busyText: string; error: string | null }) {
  if (busy) return <p role="status" className="next-dialog-note">{busyText}</p>;
  return error ? <p role="alert" className="next-dialog-note kit-dialog__error">{error}</p> : null;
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
