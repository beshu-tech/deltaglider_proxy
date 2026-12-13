import type { ReactNode } from 'react';
import { Dialog as RacDialog, Heading, Modal, ModalOverlay } from 'react-aria-components';
import { Button } from './Button';
import { ReturnFocus } from './focus';

interface HeaderButton {
  label: string;
  onPress: () => void;
  isDisabled?: boolean;
  /** The action runs: the button keeps focus and ignores presses (a disabled one drops focus). */
  isPending?: boolean;
}

export interface ActionDialogProps {
  /** Header capitalization: the action the dialog does ("New User"). */
  title: string;
  /** Esc: one layer back (Cancel, or the dialog's own rule). */
  onEscape: () => void;
  /** The start button: Cancel, or a step back. */
  cancel?: HeaderButton;
  /** The end button: a specific verb; Enter runs it unless it is destructive. */
  action?: HeaderButton & { variant?: 'suggested' | 'normal' | 'destructive' };
  /** The id of a text that describes the dialog (a warning). */
  describedBy?: string;
  children: ReactNode;
}

/**
 * An action dialog with a header bar: Cancel at the start, the title, the
 * affirmative verb at the end. A press outside never closes it (it holds
 * input); on a phone it is a bottom sheet. Focus returns to the trigger.
 */
export function ActionDialog({ title, onEscape, cancel, action, describedBy, children }: ActionDialogProps) {
  const variant = action?.variant ?? 'suggested';
  return (
    <ModalOverlay
      isOpen
      onOpenChange={(open) => {
        if (!open) onEscape();
      }}
      isDismissable={false}
      className="kit-scrim kit-scrim--sheet kit-overlay"
    >
      <Modal className="kit-adialog">
        <RacDialog role="dialog" aria-describedby={describedBy} className="kit-dialog__body kit-adialog__body">
          <ReturnFocus />
          <form
            className="kit-adialog__form"
            onSubmit={(e) => {
              e.preventDefault();
              if (action && variant !== 'destructive' && !action.isDisabled && !action.isPending) action.onPress();
            }}
          >
            <div className="kit-adialog__head">
              <span className="kit-adialog__start">
                {cancel && (
                  <Button variant="normal" onPress={cancel.onPress} isDisabled={cancel.isDisabled}>
                    {cancel.label}
                  </Button>
                )}
              </span>
              <Heading slot="title" className="kit-adialog__title kit-truncate" data-truncate="" title={title}>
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
            <div className="kit-adialog__content">{children}</div>
          </form>
        </RacDialog>
      </Modal>
    </ModalOverlay>
  );
}
