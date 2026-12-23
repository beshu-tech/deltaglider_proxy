import { useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import { Dialog as RacDialog, Heading, Modal, ModalOverlay } from 'react-aria-components';
import { Button } from './Button';
import { Dialog, type DialogTarget } from './Dialog';
import { ReturnFocus } from './focus';
import { breakableTree } from './Breakable';
import { useDropGuard, useLeaveGuard } from '../leaveGuard';
import { useFormChanged } from '../formChanged';
import { useBackClosesOverlay } from './overlayStack';

interface HeaderButton {
  label: string;
  onPress: () => void;
  isDisabled?: boolean;
  /** The action runs: the button keeps focus and ignores presses (a disabled one drops focus). */
  isPending?: boolean;
}

interface ActionDialogBase {
  /** Header capitalization: the action the dialog does ("New User"). */
  title: string;
  /** Esc: one layer back (Cancel, or the dialog's own rule). */
  onEscape: () => void;
  /** The start button: Cancel, or a step back. */
  cancel?: HeaderButton;
  /** Esc only steps back and keeps what was typed: no question. */
  escapeKeepsInput?: boolean;
  /** The id of a text that describes the dialog (a warning). */
  describedBy?: string;
  /** A request runs: the fields are read-only (inert), so nothing typed meanwhile is lost or half-used. */
  isBusy?: boolean;
  /** The busy line or the error: outside the inert fields, so it stays announced. */
  status?: ReactNode;
  children: ReactNode;
}

/**
 * The end button is a specific verb; Enter runs it unless it is destructive. A dialog whose action
 * is, or can be, destructive names what it acts on (`target`): there is no destructive dialog without one.
 */
export type ActionDialogProps = ActionDialogBase &
  (
    | { action?: HeaderButton & { variant?: 'suggested' | 'normal' }; target?: DialogTarget }
    | { action: HeaderButton & { variant?: 'suggested' | 'normal' | 'destructive' }; target: DialogTarget }
  );

/**
 * An action dialog with a header bar: Cancel at the start, the title, the
 * affirmative verb at the end. A press outside never closes it (it holds
 * input); on a phone it is a bottom sheet. Focus returns to the trigger.
 */
/** The required fields that are still empty, by the name the user reads (a repeated label gets its group title). */
function emptyRequired(form: HTMLFormElement): string[] {
  const fields = [...form.querySelectorAll<HTMLInputElement | HTMLTextAreaElement>('input[aria-required="true"], textarea[aria-required="true"]')];
  const named = fields.map((f) => ({
    empty: f.value.trim() === '',
    label: f.labels?.[0]?.textContent?.trim() ?? '',
    group: f.closest('section')?.querySelector('h2, h3')?.textContent?.trim() ?? '',
  }));
  return named.filter((f) => f.empty && f.label).map((f) => (named.filter((o) => o.label === f.label).length > 1 && f.group ? `${f.group} ${f.label}` : f.label));
}

/** The input types where Enter is no "run": a button, a box, a picker. */
const NOT_TEXT_INPUT = new Set(['button', 'submit', 'reset', 'checkbox', 'radio', 'file', 'range', 'color', 'image']);

/** True when `e` is Enter in a text input that does not use the key itself (an open suggestion list picks with it). */
function isEnterInTextField(e: KeyboardEvent): boolean {
  const t = e.target;
  if (e.key !== 'Enter' || e.isComposing || e.shiftKey || e.altKey || e.ctrlKey || e.metaKey) return false;
  return t instanceof HTMLInputElement && !NOT_TEXT_INPUT.has(t.type) && t.getAttribute('aria-expanded') !== 'true';
}

/** A title longer than this does not fit between the two buttons of a phone header: it takes a row of its own. */
const INLINE_TITLE_MAX = 24;

const joinWords = (list: string[]) => (list.length < 2 ? list.join('') : `${list.slice(0, -1).join(', ')} and ${list[list.length - 1]}`);

export function ActionDialog({ title, onEscape, escapeKeepsInput, cancel, action, target, describedBy, isBusy, status, children }: ActionDialogProps) {
  const variant = action?.variant ?? 'suggested';
  const form = useRef<HTMLFormElement>(null);
  // A changed field makes Esc, Back and a reload ask before they throw the input away.
  const { changed, reset, handlers } = useFormChanged(form);
  // Another title is another dialog in the same place (a step): it starts clean.
  // eslint-disable-next-line react-hooks/exhaustive-deps -- reset only when the title changes
  useLayoutEffect(() => reset(), [title]);
  // While its own action runs the dialog is not held back: the action may open the new page itself (New Group, New Folder).
  const typed = changed && !escapeKeepsInput && !isBusy && !action?.isPending;
  const [missing, setMissing] = useState<string[]>([]);
  const off = Boolean(action?.isDisabled);
  // A disabled action says why: the empty required fields (a field with a wrong value shows its own reason).
  // eslint-disable-next-line react-hooks/exhaustive-deps -- reads the live form each render; the equality check stops the loop
  useLayoutEffect(() => {
    const next = off && form.current ? emptyRequired(form.current) : [];
    setMissing((cur) => (cur.join('|') === next.join('|') ? cur : next));
  });
  const [asking, setAsking] = useState(false);
  const discarding = useRef(false);
  // What runs after Discard: the dialog's own close (Esc, mask) or its Cancel button's.
  const afterDiscard = useRef(onEscape);
  // Cancel is Esc: a changed dialog asks first, a step back that keeps its input does not.
  const requestClose = (close: () => void) => {
    if (typed) {
      afterDiscard.current = close;
      setAsking(true);
    } else close();
  };
  // A Back press or a link waits for the answer of the discard question.
  const leaving = useRef<((go: boolean) => void) | null>(null);
  const answerLeave = (go: boolean) => {
    leaving.current?.(go);
    leaving.current = null;
  };
  useLayoutEffect(() => () => answerLeave(false), []);
  const askToLeave = () =>
    // After Discard the dialog's own close may be a route change: it is not asked a second time.
    discarding.current
      ? Promise.resolve(true)
      : new Promise<boolean>((resolve) => {
          answerLeave(false);
          leaving.current = resolve;
          afterDiscard.current = onEscape;
          setAsking(true);
        });
  useBackClosesOverlay(() => requestClose(onEscape));
  useLeaveGuard(typed ? askToLeave : null);
  // A request stuck on a new sign-in still holds the input: a session end asks too.
  useDropGuard(changed && !escapeKeepsInput && !isBusy ? askToLeave : null);
  return (
    <>
    <ModalOverlay
      isOpen
      onOpenChange={(open) => {
        if (open) return;
        requestClose(onEscape);
      }}
      isDismissable={false}
      className="kit-scrim kit-scrim--sheet kit-overlay"
    >
      <Modal className="kit-adialog">
        <RacDialog role="dialog" aria-describedby={describedBy} className="kit-dialog__body kit-adialog__body">
          <ReturnFocus />
          <form
            ref={form}
            className="kit-adialog__form"
            {...handlers}
            onKeyDown={(e) => {
              // THE Enter rule of every action dialog: Enter in a text field runs the enabled action, a red one too (its effect is on the dialog).
              // A field that took Enter itself (a search box) called preventDefault: the action does not run.
              if (e.defaultPrevented || !isEnterInTextField(e.nativeEvent)) return;
              e.preventDefault();
              if (action && !action.isDisabled && !action.isPending) action.onPress();
            }}
            onSubmit={(e) => {
              e.preventDefault();
              if (action && variant !== 'destructive' && !action.isDisabled && !action.isPending) action.onPress();
            }}
          >
            <div className={title.length > INLINE_TITLE_MAX ? 'kit-adialog__head kit-adialog__head--long' : 'kit-adialog__head'}>
              <span className="kit-adialog__start">
                {cancel && (
                  <Button variant="normal" onPress={() => requestClose(cancel.onPress)} isDisabled={cancel.isDisabled}>
                    {cancel.label}
                  </Button>
                )}
              </span>
              <Heading slot="title" className="kit-adialog__title">
                {title}
              </Heading>
              <span className="kit-adialog__end">
                {action && (
                  <Button
                    variant={variant}
                    type={variant === 'destructive' ? 'button' : 'submit'}
                    onPress={variant === 'destructive' ? action.onPress : undefined}
                    isDisabled={action.isDisabled}
                    isPending={action.isPending}
                  >
                    {action.label}
                  </Button>
                )}
              </span>
            </div>
            {missing.length > 0 && !isBusy && (
              <p role="status" className="kit-adialog__why">
                {`Fill in ${joinWords(missing)} to continue`}
              </p>
            )}
            <div className="kit-adialog__content">
              <div className="kit-adialog__fields" aria-busy={isBusy || undefined} inert={isBusy || undefined}>
                {target && (
                  <p className="kit-dialog__target">
                    {target.kind} <span className="kit-mono">{target.name}</span>
                  </p>
                )}
                {breakableTree(children)}
              </div>
              {status}
            </div>
          </form>
        </RacDialog>
      </Modal>
    </ModalOverlay>
    <Dialog
      isOpen={asking}
      title="Discard Your Input?"
      destructive
      target={{ kind: 'Unsaved input of', name: title }}
      cancelLabel="Keep Editing"
      actionLabel="Discard"
      onCancel={() => {
        discarding.current = false;
        answerLeave(false);
        setAsking(false);
      }}
      returnsFocus={() => !discarding.current}
      onAction={() => {
        discarding.current = true;
        setAsking(false);
        answerLeave(true);
        afterDiscard.current();
      }}
    >
      <p>What you typed is lost.</p>
    </Dialog>
    </>
  );
}
