import { createElement } from 'react';
import { Modal } from './Modal';

/**
 * THE delete confirmation: one dialog shape for every permanent delete of
 * objects (bulk bar, inspector). `onOk` may return a promise; the dialog
 * keeps its OK button loading until it settles.
 */
export function confirmDelete(content: string, onOk: () => unknown): void {
  Modal.confirm({
    title: 'Delete permanently?',
    content,
    okText: 'Delete',
    okButtonProps: { danger: true },
    autoFocusButton: 'cancel',
    onOk,
  });
}

/**
 * The bulk-delete confirmation, after the selection is counted: resolves
 * `true` on the OK button, `false` on Cancel or close.
 */
export function confirmDeletePlan(c: { title: string; target?: string; body: string[]; okText: string }): Promise<boolean> {
  return new Promise((resolve) => {
    Modal.confirm({
      title: c.title,
      // The target line is a name, not a sentence: no full stop (closeSentences skips a `p` of class `target`).
      content: [
        ...(c.target ? [createElement('p', { key: 'target', className: 'target', style: { margin: 0 } }, c.target)] : []),
        ...c.body.map((text, i) => createElement('p', { key: i, style: { margin: i || c.target ? '8px 0 0' : 0 } }, text)),
      ],
      okText: c.okText,
      okButtonProps: { danger: true },
      autoFocusButton: 'cancel',
      onOk: () => resolve(true),
      onCancel: () => resolve(false),
    });
  });
}
