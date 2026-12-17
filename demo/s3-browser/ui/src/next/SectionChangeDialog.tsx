import { useId, type ReactNode } from 'react';
import type { SectionName } from '../adminApi';
import { ActionDialog } from '../kit/ActionDialog';
import type { DialogTarget } from '../kit/Dialog';
import { Callout, DialogStatus } from './DialogParts';
import { failureText } from './errorText';
import { useReviewedWrite } from './reviewedWrite';
import { answerNotes, type WriteAnswer } from './settingWrite';
import { fieldSentence } from './usersView';

/** What a stale version says: the section changed after the dialog read it. */
const conflictText = (section: SectionName) => `The ${section} settings changed in another tab or by another admin. Nothing is applied. Press Continue to check the change against the new version`;

/** What the second step shows and runs, taken when the first step ends. */
interface Shown {
  effect: string;
  verb: string;
  destructive: boolean;
  done: (answer: WriteAnswer) => void;
}

/**
 * One section change in two steps: the form, then the server's dry run
 * with the exact effect and the verb. The write sends the patch and the
 * version that the dry run used (If-Match), so a change made elsewhere in
 * between is refused; the effect and the verb of the second step are the
 * ones of that moment.
 */
export function SectionChangeDialog({ section, title, target, verb, destructive, patch, effect, onClose, onDone, onSessionExpired, children }: {
  section: SectionName;
  title: string;
  /** What the change acts on: the review step is destructive for some changes. */
  target: DialogTarget;
  verb: string;
  /** Red, and Enter does not run it. */
  destructive?: boolean;
  /** Null: nothing to send yet (the form is not valid, or nothing changes). */
  patch: Record<string, unknown> | null;
  effect: string;
  onClose: () => void;
  onDone: (answer: WriteAnswer) => void;
  onSessionExpired: () => void;
  children: ReactNode;
}) {
  const effectId = useId();
  const flow = useReviewedWrite<Shown>(section, onSessionExpired, {
    refusal: (error) => fieldSentence(failureText(error ?? '', 'The proxy refused the change')),
    failure: (e, fallback) => fieldSentence(failureText(e, fallback)),
    conflict: conflictText(section),
  });
  const staged = flow.reviewed;
  const check = () => {
    if (!patch || flow.busy) return;
    // The patch is the dialog's own input, not a copy of page state: it needs nothing from the read.
    void flow.review(() => ({ body: patch, shown: { effect, verb, destructive: Boolean(destructive), done: onDone } }));
  };
  return (
    <ActionDialog
      title={title}
      target={target}
      onEscape={staged && !flow.busy ? flow.back : onClose}
      escapeKeepsInput={Boolean(staged) && !flow.busy}
      describedBy={staged ? effectId : undefined}
      cancel={staged ? { label: 'Back', onPress: flow.back } : { label: 'Cancel', onPress: onClose }}
      action={
        staged
          ? { label: staged.shown.verb, onPress: () => void flow.apply(staged.shown.done), isDisabled: false, isPending: flow.busy, variant: staged.shown.destructive ? 'destructive' : 'suggested' }
          : { label: 'Continue', onPress: check, isDisabled: patch === null, isPending: flow.busy }
      }
      isBusy={flow.busy}
      status={<DialogStatus busy={flow.busy} busyText={staged ? 'Applying the change…' : 'Checking the change…'} error={flow.error} />}
    >
      {staged ? (
        <>
          <Callout id={effectId}>{staged.shown.effect}</Callout>
          {answerNotes(staged.plan).map((n) => (
            <p key={n} className="next-dialog-note">{n}</p>
          ))}
        </>
      ) : (
        children
      )}
    </ActionDialog>
  );
}
