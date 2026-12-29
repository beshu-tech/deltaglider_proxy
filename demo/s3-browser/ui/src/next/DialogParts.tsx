import { Fragment, useEffect, useRef, type ReactNode } from 'react';
import { Link } from 'react-aria-components';
import { BoxedGroup, CheckRow } from '../kit/BoxedList';
import { Button } from '../kit/Button';
import { Icon } from '../kit/Icon';
import { dialogBody } from '../kit/Breakable';
import { splitLinkSegments } from '../linkifyDocUrl';

/** A note under the fields of a dialog: a hyphenated name in it stays whole on a line. `error`: the note is an error. */
export function Note({ id, role, error, children }: { id?: string; role?: 'status' | 'alert'; error?: boolean; children: ReactNode }) {
  return (
    <p id={id} role={role} className={error ? 'next-dialog-note kit-dialog__error' : 'next-dialog-note'}>
      {dialogBody(children)}
    </p>
  );
}

/** A server sentence with its https links as links (a new tab, so the dialog keeps its state); the rest stays text. */
export function LinkedText({ text }: { text: string }) {
  return (
    <>
      {splitLinkSegments(text).map((seg, i) =>
        seg.kind === 'link' ? (
          <Link key={i} className="kit-link" href={seg.href} target="_blank" rel="noopener noreferrer">{seg.text}</Link>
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
  return <p ref={ref} role="alert" className="next-dialog-note kit-dialog__error">{dialogBody(children)}</p>;
}

/** The busy line, the error or a plain notice (a choice of the user is no error) of a form dialog: one place each, announced. */
export function DialogStatus({ busy, busyText, error, notice }: { busy: boolean; busyText: string; error: string | null; notice?: string | null }) {
  if (busy) return <Note role="status">{busyText}</Note>;
  if (error) return <DialogError><LinkedText text={error} /></DialogError>;
  return notice ? <Note role="status">{notice}</Note> : null;
}

/** A warning in a dialog: an icon and one or two sentences. */
export function Callout({ id, children }: { id?: string; children: string }) {
  return (
    <p id={id} className="next-callout">
      <Icon name="warning" />
      <span>{dialogBody(children)}</span>
    </p>
  );
}

/** The fields that you and another admin both changed: the save replaces the other admin's value only for the ticked ones. */
export function StaleTicks({ conflicts, ticked, onChange }: { conflicts: ReadonlyArray<{ path: string; label: string }>; ticked: readonly string[]; onChange: (ticked: string[]) => void }) {
  if (conflicts.length === 0) return null;
  return (
    <BoxedGroup title="Changed by You and by Another Admin" caption="Tick each field whose value of yours must replace the value that the other admin saved">
      {conflicts.map((c) => (
        <CheckRow
          key={c.path}
          title={`Replace ${c.label}`}
          isSelected={ticked.includes(c.path)}
          onChange={(on) => onChange(on ? [...ticked, c.path] : ticked.filter((p) => p !== c.path))}
        />
      ))}
    </BoxedGroup>
  );
}

/** The last read of the stored row failed, so Save waits: this reads it again and keeps the draft. */
export function ReadAgain({ onPress, isPending }: { onPress: () => void; isPending: boolean }) {
  return (
    <div className="next-dialog-note next-test-line">
      <Button onPress={onPress} isPending={isPending}>{isPending ? 'Reading…' : 'Read Again'}</Button>
    </div>
  );
}
