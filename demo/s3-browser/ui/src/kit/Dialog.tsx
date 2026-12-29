import { useEffect, useState, type ReactNode } from 'react';
import { Dialog as RacDialog, Heading, Modal, ModalOverlay } from 'react-aria-components';
import { showText } from '../displayText';
import { Button } from './Button';
import { ReturnFocus } from './focus';
import { dialogBody } from './Breakable';
import { useBackClosesOverlay } from './overlayStack';

/** What a dialog acts on ("Backend", "hetzner-fsn1"): its body starts with it, so the name is read where the title is cut or scrolled away. */
export interface DialogTarget {
  kind: string;
  name: string;
}

interface DialogBase {
  isOpen: boolean;
  /** Called with false on Esc, Cancel and a backdrop press (when nothing is typed). */
  onCancel: () => void;
  title: string;
  children?: ReactNode;
  /** A specific verb ("Delete 2 Objects"), never OK or Yes. None: a message with one Close button. */
  actionLabel?: string;
  /**
   * A promise keeps the dialog open and busy until it settles (one run at a time). It resolves to
   * a sentence that says what went wrong (shown in the dialog), or to nothing when the work is done.
   */
  onAction?: () => void | Promise<string | null | undefined | void>;
  /** The action's label while it runs ("Deleting…"). */
  busyLabel?: string;
  isActionDisabled?: boolean;
  /** A message has one button: its words when "Close" would be unclear ("Reload"). */
  closeLabel?: string;
  /** The first button's words when "Cancel" would be unclear ("Keep Editing"). */
  cancelLabel?: string;
  /** False when another layer that closes with this one places focus (a discard question inside a dialog). */
  returnsFocus?: () => boolean;
  /** The action waits for ticks: Enter never runs it (only a press on the button does), like a destructive one. */
  ticks?: boolean;
  /** The safe answer to a destructive action: it takes the primary place and the destructive action turns quiet red. */
  safe?: { label: string; onAction: () => void };
}

/** A destructive action is red, Enter does not run it, and the dialog names what it acts on: there is no destructive dialog without a target. */
export type DialogProps = DialogBase & ({ destructive: true; target: DialogTarget } | { destructive?: false; target?: DialogTarget });

/**
 * A confirmation or a message (an alert): heading, Cancel first, then the
 * affirmative verb. Esc cancels; focus returns to the trigger on close.
 */
export function Dialog({ isOpen, onCancel, title, children, actionLabel, onAction, busyLabel, isActionDisabled, destructive, ticks, target, safe, cancelLabel, closeLabel, returnsFocus }: DialogProps) {
  const pressOnly = Boolean(destructive || ticks);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    if (!isOpen) return;
    setBusy(false);
    setError(null);
  }, [isOpen]);
  useBackClosesOverlay(() => {
    if (!busy) onCancel();
  }, isOpen);
  const run = () => {
    if (busy) return;
    const work = onAction?.();
    if (!(work instanceof Promise)) return;
    setBusy(true);
    setError(null);
    void work.then(
      (message) => {
        setBusy(false);
        if (message) setError(message);
      },
      () => setBusy(false),
    );
  };
  return (
    <ModalOverlay
      isOpen={isOpen}
      onOpenChange={(open) => {
        if (!open && !busy) onCancel();
      }}
      isDismissable={!busy}
      isKeyboardDismissDisabled={busy}
      className="kit-scrim kit-overlay"
    >
      <Modal className="kit-dialog">
        {/* A confirmation interrupts (alertdialog); a message or a reference does not. */}
        <RacDialog role={actionLabel ? 'alertdialog' : 'dialog'} className="kit-dialog__body">
          <ReturnFocus skip={returnsFocus && (() => !returnsFocus())} />
          <form
            aria-busy={busy || undefined}
            className="kit-dialog__form"
            onSubmit={(e) => {
              e.preventDefault();
              if (!actionLabel) onCancel();
              else if (!pressOnly && !isActionDisabled) run();
            }}
          >
            <Heading slot="title" className="kit-dialog__title">
              {showText(title)}
            </Heading>
            {(children !== undefined || error) && (
              <div className="kit-dialog__content">
                {target && (
                  <p className="kit-dialog__target">
                    {target.kind} <span className="kit-mono">{showText(target.name)}</span>
                  </p>
                )}
                {dialogBody(children)}
                {error && (
                  <p role="alert" className="kit-dialog__error">
                    {error}
                  </p>
                )}
              </div>
            )}
            {!actionLabel ? (
              <div className="kit-dialog__buttons kit-dialog__buttons--1">
                <Button variant="normal" type="submit" autoFocus>
                  {closeLabel ?? 'Close'}
                </Button>
              </div>
            ) : (
            <div className={safe ? 'kit-dialog__buttons kit-dialog__buttons--3' : 'kit-dialog__buttons'}>
              <Button variant="flat" onPress={onCancel} autoFocus={destructive} isDisabled={busy}>
                {cancelLabel ?? 'Cancel'}
              </Button>
              <Button
                variant={safe ? 'dangerQuiet' : destructive ? 'destructive' : 'suggested'}
                type={pressOnly ? 'button' : 'submit'}
                onPress={pressOnly ? run : undefined}
                isDisabled={isActionDisabled}
                isPending={busy}
              >
                {busy ? (busyLabel ?? actionLabel) : actionLabel}
              </Button>
              {safe && (
                <Button variant="suggested" onPress={safe.onAction}>
                  {safe.label}
                </Button>
              )}
            </div>
            )}
          </form>
        </RacDialog>
      </Modal>
    </ModalOverlay>
  );
}
