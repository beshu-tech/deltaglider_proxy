import type { ReactNode } from 'react';
import { Dialog as RacDialog, Heading, Modal, ModalOverlay } from 'react-aria-components';
import { Button } from './Button';

export interface DialogProps {
  isOpen: boolean;
  /** Called with false on Esc, Cancel and a backdrop press (when nothing is typed). */
  onCancel: () => void;
  title: string;
  children?: ReactNode;
  /** A specific verb ("Delete 2 Objects"), never OK or Yes. None: a message with one Close button. */
  actionLabel?: string;
  onAction?: () => void;
  isActionDisabled?: boolean;
  /** A destructive action: red, and Enter does not run it. */
  destructive?: boolean;
  /** An alert (a question) or a form with fields. */
  role?: 'alertdialog' | 'dialog';
  /** A third button between Cancel and the action (an alternative answer). */
  extra?: { label: string; onAction: () => void };
}

/**
 * A modal dialog that a user action opened: heading, Cancel first, then the
 * affirmative verb. Esc cancels; focus returns to the trigger on close.
 */
export function Dialog({ isOpen, onCancel, title, children, actionLabel, onAction, isActionDisabled, destructive, role = 'alertdialog', extra }: DialogProps) {
  return (
    <ModalOverlay
      isOpen={isOpen}
      onOpenChange={(open) => {
        if (!open) onCancel();
      }}
      isDismissable={role === 'alertdialog'}
      className="kit-scrim kit-overlay"
    >
      <Modal className="kit-dialog">
        <RacDialog role={role} className="kit-dialog__body">
          <form
            className="kit-dialog__form"
            onSubmit={(e) => {
              e.preventDefault();
              if (!actionLabel) onCancel();
              else if (!destructive && !isActionDisabled) onAction?.();
            }}
          >
            <Heading slot="title" className="kit-dialog__title">
              {title}
            </Heading>
            {children !== undefined && <div className="kit-dialog__content">{children}</div>}
            {!actionLabel ? (
              <div className="kit-dialog__buttons kit-dialog__buttons--1">
                <Button variant="normal" type="submit" autoFocus>
                  Close
                </Button>
              </div>
            ) : (
            <div className={extra ? 'kit-dialog__buttons kit-dialog__buttons--3' : 'kit-dialog__buttons'}>
              <Button variant="flat" onPress={onCancel} autoFocus={destructive}>
                Cancel
              </Button>
              {extra && (
                <Button variant="flat" onPress={extra.onAction}>
                  {extra.label}
                </Button>
              )}
              <Button
                variant={destructive ? 'destructive' : 'suggested'}
                type={destructive ? 'button' : 'submit'}
                onPress={destructive ? onAction : undefined}
                isDisabled={isActionDisabled}
              >
                {actionLabel}
              </Button>
            </div>
            )}
          </form>
        </RacDialog>
      </Modal>
    </ModalOverlay>
  );
}
