import { Button } from 'antd';
import { Modal } from './Modal';
import { type ConflictChoice, type TransferConflicts, conflictConfirm } from '../bulkConflicts';
import { OVERWRITE_ANSWERS } from '../overwriteWords';
import { AnswerFooter } from './AnswerFooter';

/**
 * THE question of a write that would replace existing objects (bulk copy, move, upload): skip them,
 * replace them, or cancel. Skip Existing is the primary button, Replace Existing the quiet red one.
 * Escape and the close icon answer "cancel".
 */
export function askOverwrite({ title, body }: { title: string; body: string[] }): Promise<ConflictChoice> {
  return new Promise((resolve) => {
    const answer = (choice: ConflictChoice) => {
      resolve(choice);
      dialog.destroy();
    };
    const dialog = Modal.confirm({
      title,
      content: body.map((text, i) => (
        <p key={i} style={{ margin: i ? '8px 0 0' : 0 }}>
          {text}
        </p>
      )),
      closable: true,
      keyboard: true,
      onCancel: () => resolve('cancel'),
      footer: (
        <AnswerFooter>
          <Button onClick={() => answer('cancel')}>Cancel</Button>
          <Button danger onClick={() => answer('overwrite')}>
            {OVERWRITE_ANSWERS.replace}
          </Button>
          <Button type="primary" onClick={() => answer('skip')}>
            {OVERWRITE_ANSWERS.skip}
          </Button>
        </AnswerFooter>
      ),
    });
  });
}

/** The question of a bulk copy or move onto existing objects. The words come from `conflictConfirm` (pure, tested). */
export function confirmConflicts(c: TransferConflicts): Promise<ConflictChoice> {
  return askOverwrite(conflictConfirm(c));
}
