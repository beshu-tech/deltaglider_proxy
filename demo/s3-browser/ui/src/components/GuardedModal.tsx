import { createContext, useContext, useEffect, useLayoutEffect, useRef, type ReactNode } from 'react';
import { Button, type ModalProps } from 'antd';
import { Modal } from './Modal';
import { confirmDialog } from '../confirmDialog';
import { useFormChanged } from '../formChanged';
import { focusOpener } from '../kit/focus';
import { useLeaveGuard } from '../leaveGuard';

const GuardedCancelContext = createContext<(() => void) | null>(null);

/**
 * THE classic dialog with typed input: Esc, the close icon, a press outside, Cancel, the browser Back
 * button and a reload all ask before they throw a changed field away. A dialog that is not changed
 * closes at once. Use it for every AntD Modal that holds fields; footers use `GuardedCancel`.
 */
export function GuardedModal({ onCancel, busy, modalRender, ...rest }: ModalProps & { onCancel: () => void; busy?: boolean }) {
  const box = useRef<HTMLDivElement>(null);
  const { changed, reset, handlers } = useFormChanged(box);
  const open = Boolean(rest.open);
  // Once the user said Discard, the close that follows (it may be a route change) is not asked again.
  const discarded = useRef(false);
  // The control that opened the dialog: the question gives focus back to it, never to its own Cancel button (R3-25).
  const opener = useRef<HTMLElement | null>(null);
  useLayoutEffect(() => {
    if (open) opener.current = focusOpener();
  }, [open]);
  useEffect(() => {
    if (!open) {
      reset();
      discarded.current = false;
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps -- reset only when the dialog closes
  }, [open]);
  const dirty = open && changed && !busy;
  const ask = () =>
    confirmDialog({
      title: 'Discard your input?',
      content: 'What you typed in this dialog is lost.',
      okText: 'Discard',
      cancelText: 'Keep editing',
      danger: true,
      returnFocusTo: opener.current,
    });
  const cancel = () => {
    if (!dirty) onCancel();
    else
      void ask().then((yes) => {
        if (!yes) return;
        discarded.current = true;
        onCancel();
      });
  };
  useLeaveGuard(
    dirty
      ? async () => {
          if (discarded.current) return true;
          const yes = await ask();
          if (yes) {
            discarded.current = true;
            onCancel();
          }
          return yes;
        }
      : null,
  );
  return (
    <GuardedCancelContext.Provider value={cancel}>
      <Modal
        {...rest}
        onCancel={cancel}
        modalRender={(node) => (
          <div ref={box} {...handlers}>
            {modalRender ? modalRender(node) : node}
          </div>
        )}
      />
    </GuardedCancelContext.Provider>
  );
}

/** The Cancel (or Close) button of a `GuardedModal` footer: it asks as Esc does. */
export function GuardedCancel({ children = 'Cancel', disabled }: { children?: ReactNode; disabled?: boolean }) {
  const cancel = useContext(GuardedCancelContext);
  return (
    <Button onClick={() => cancel?.()} disabled={disabled}>
      {children}
    </Button>
  );
}
