import { useId, useState, type ReactNode } from 'react';
import { useQueryClient } from '@tanstack/react-query';
import { ConfigConflictError, getSectionVersioned, validateSection, type SectionApplyResponse, type SectionName } from '../adminApi';
import { applySection } from '../applySection';
import { isSessionExpired } from '../errorHandling';
import { ActionDialog } from '../kit/ActionDialog';
import { Callout, DialogStatus } from './DialogParts';
import { failureText } from './errorText';
import { answerNotes, type WriteAnswer } from './settingWrite';
import { fieldSentence } from './usersView';

/** What a stale version says: the section changed after the dialog read it. */
const conflictText = (section: SectionName) => `The ${section} settings changed in another tab or by another admin. Nothing is applied. Press Continue to check the change against the new version`;

interface Staged {
  plan: SectionApplyResponse;
  version: string | null;
  patch: Record<string, unknown>;
}

/**
 * One section change in two steps: the form, then the server's dry
 * run with the exact effect and the verb. The write sends the version that
 * the dry run read (If-Match), so a change made elsewhere in between is refused.
 */
export function SectionChangeDialog({ section, title, verb, destructive, patch, effect, onClose, onDone, onSessionExpired, children }: {
  section: SectionName;
  title: string;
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
  const qc = useQueryClient();
  const effectId = useId();
  const [staged, setStaged] = useState<Staged | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const fail = (e: unknown, fallback: string) => {
    if (isSessionExpired(e)) onSessionExpired();
    else if (e instanceof ConfigConflictError) {
      setStaged(null);
      setError(conflictText(section));
    } else setError(fieldSentence(failureText(e, fallback)));
  };
  const check = async () => {
    if (!patch || busy) return;
    setBusy(true);
    setError(null);
    try {
      const { version } = await getSectionVersioned(section);
      const plan = await validateSection(section, patch);
      if (plan.ok) setStaged({ plan, version, patch });
      else setError(fieldSentence(failureText(plan.error ?? '', 'The proxy refused the change')));
    } catch (e) {
      fail(e, 'The proxy did not check the change');
    } finally {
      setBusy(false);
    }
  };
  const apply = async () => {
    if (!staged || busy) return;
    setBusy(true);
    setError(null);
    try {
      const res = await applySection(qc, section, staged.patch, staged.version);
      if (!res.ok) setError(fieldSentence(failureText(res.error ?? '', 'The proxy refused the change')));
      else {
        onDone(res);
        return;
      }
    } catch (e) {
      fail(e, 'The proxy did not apply the change');
    }
    setBusy(false);
  };
  const back = () => {
    setStaged(null);
    setError(null);
  };
  return (
    <ActionDialog
      title={title}
      onEscape={staged && !busy ? back : onClose}
      describedBy={staged ? effectId : undefined}
      cancel={staged ? { label: 'Back', onPress: back } : { label: 'Cancel', onPress: onClose }}
      action={
        staged
          ? { label: verb, onPress: () => void apply(), isDisabled: false, isPending: busy, variant: destructive ? 'destructive' : 'suggested' }
          : { label: 'Continue', onPress: () => void check(), isDisabled: patch === null, isPending: busy }
      }
    >
      {staged ? (
        <>
          <Callout id={effectId}>{effect}</Callout>
          {answerNotes(staged.plan).map((n) => (
            <p key={n} className="next-dialog-note">{n}</p>
          ))}
        </>
      ) : (
        children
      )}
      <DialogStatus busy={busy} busyText={staged ? 'Applying the change…' : 'Checking the change…'} error={error} />
    </ActionDialog>
  );
}
