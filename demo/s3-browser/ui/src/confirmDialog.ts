import type { ReactNode } from 'react';
import { showNode } from './displayText';
import { Modal } from './components/Modal';

/**
 * THE yes/no confirmation (in place of window.confirm, which blocks the page,
 * ignores the theme, and has no focus management). Resolves true on OK and
 * false on Cancel, Escape or the close icon. The dialog returns focus to the
 * element that opened it.
 */
export function confirmDialog(opts: {
  title: ReactNode;
  content?: ReactNode;
  okText?: string;
  cancelText?: string;
  danger?: boolean;
  /** Focus goes here when the question closes: the opener of the dialog that asks, not its own (vanishing) button. */
  returnFocusTo?: HTMLElement | null;
}): Promise<boolean> {
  return new Promise((resolve) => {
    // `returnFocusTo` is read by the focus wrapper of modalFocus.ts, not by AntD.
    Modal.confirm({
      returnFocusTo: opts.returnFocusTo,
      title: showNode(opts.title),
      content: showNode(opts.content),
      okText: opts.okText ?? 'OK',
      cancelText: opts.cancelText ?? 'Cancel',
      okButtonProps: opts.danger ? { danger: true } : undefined,
      autoFocusButton: opts.danger ? 'cancel' : undefined,
      onOk: () => resolve(true),
      onCancel: () => resolve(false),
    } as Parameters<typeof Modal.confirm>[0]);
  });
}
