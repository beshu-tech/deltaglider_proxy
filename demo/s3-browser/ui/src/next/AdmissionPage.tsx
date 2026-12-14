import { useRef, useState } from 'react';
import { useQueryClient } from '@tanstack/react-query';
import type { AdmissionBlock } from '../adminApi';
import { ADMISSION_RULES_KEY, useAdminConfig, useAdmissionRules } from '../queries/config';
import { qk } from '../queries/keys';
import { ActionRow, BoxedGroup, EmptyRow, LinkRow, PropertyRow } from '../kit/BoxedList';
import { Button } from '../kit/Button';
import { Dialog } from '../kit/Dialog';
import type { MenuEntry } from '../kit/logic';
import { MenuButton } from '../kit/Menu';
import { LoadingState, Placeholder } from '../kit/StatePage';
import { useToast } from '../kit/toastContext';
import { deleteText, exposes, moved, moveText, publicRules, ruleChangeText, ruleRow, withoutRule, withRule } from './admissionView';
import { RuleDialog } from './AdmissionDialogs';
import { failureText } from './errorText';
import { leafCaption, settingsHref } from './settingsNav';
import { sectionListTarget } from './settingWrite';
import { usePageWrites } from './useSettingWrite';
import { fieldSentence } from './usersView';
import { WriteBanner } from './WriteBanner';

type Wire = { blocks?: AdmissionBlock[] } | null;
// A dialog holds the rule from when it opened (null: a new one).
type Edit = { held: AdmissionBlock | null } | null;
type Change = (cur: AdmissionBlock[]) => AdmissionBlock[] | null;
/** One change: the list after it, and the words of its effect on a given list (null: nothing to confirm). */
interface Op {
  change: Change;
  effect: (cur: AdmissionBlock[], next: AdmissionBlock[]) => string | null;
  failText: string;
  saved: string;
  after?: () => void;
}
/** A confirmation: the op and the words the user sees, which the write checks again on the list it changes. */
type Ask = { op: Op; title: string; verb: string; busy: string; text: string; destructive: boolean } | null;

const CONFLICT = 'This change is not saved: the request rules changed in another tab or by another admin';
const GONE = 'The rules changed in the meantime, so nothing was saved';

/** Settings › Request Rules: the rules that allow, deny or reject an S3 request before authentication, in the order the proxy checks them. */
export function AdmissionView({ onSessionExpired }: { onSessionExpired: () => void }) {
  const toast = useToast();
  const qc = useQueryClient();
  const page = usePageWrites(onSessionExpired);
  const rules = useAdmissionRules(onSessionExpired);
  const config = useAdminConfig({ onSessionExpired });
  const [edit, setEdit] = useState<Edit>(null);
  const [ask, setAsk] = useState<Ask>(null);
  // One write at a time: the next one starts from the list the last one left.
  const queue = useRef<Promise<unknown>>(Promise.resolve());

  const heading = (
    <header className="next-pagehead">
      <div className="next-viewhead">
        <h1 className="next-title" tabIndex={-1}>Request Rules</h1>
      </div>
      <p className="next-caption">{leafCaption('access/admission')}</p>
    </header>
  );
  if (rules.isLoading || config.isLoading) return <LoadingState label="Loading the request rules" heading="Request Rules" />;
  if (!rules.data || !config.data) {
    return (
      <Placeholder
        level={1}
        icon="warning"
        title="Request Rules Cannot Be Loaded"
        description={fieldSentence(failureText(rules.error ?? config.error, 'The proxy did not answer'))}
        action={<Button variant="pill" onPress={() => void Promise.all([rules, config].filter((q) => q.error).map((q) => q.refetch()))}>Retry</Button>}
      />
    );
  }

  const list = rules.data.value;
  const seen = rules.data;
  const pub = publicRules(config.data.bucket_policies);
  const target = sectionListTarget<AdmissionBlock[], Wire>(qc, 'admission', (body) => body?.blocks ?? [], (blocks) => ({ blocks }));
  const done = () => qc.invalidateQueries({ queryKey: qk.config() });
  /**
   * Runs `op` on the list the write starts from (also after Reload and Apply). When its effect there is not the one
   * the user confirmed (`seenText`), nothing is saved and the page asks again with the new words.
   */
  const write = async (op: Op, seenText: string | null, ask: Omit<NonNullable<Ask>, 'op' | 'text' | 'destructive'>, inDialog = false): Promise<boolean> => {
    const guarded: Change = (cur) => {
      const next = op.change(cur);
      if (!next) return null;
      const now = op.effect(cur, next);
      if (now === null || now === seenText) return next;
      setAsk({ ...ask, op, text: now, destructive: true });
      return null;
    };
    const run = queue.current.then(() => page.list(target, qc.getQueryData<typeof seen>(ADMISSION_RULES_KEY) ?? seen, guarded, { failText: op.failText, conflictText: CONFLICT, goneText: GONE, done, inDialog }));
    queue.current = run.catch(() => undefined);
    const ok = await run;
    if (ok) {
      toast({ title: op.saved });
      op.after?.();
    }
    return ok;
  };

  const moveOp = (b: AdmissionBlock, n: AdmissionBlock, dir: 'up' | 'down'): Op => ({
    change: (cur) => moved(cur, b, n, dir),
    effect: (cur) => moveText(cur, b, n, dir, pub),
    failText: 'The proxy did not move the rule',
    saved: `${b.name} moved ${dir}`,
    // The browser drops focus from a row that React moves: the moved rule's menu button takes it back.
    after: () =>
      requestAnimationFrame(() => {
        const a = document.activeElement;
        if (a === null || a === document.body) document.querySelector<HTMLElement>(`button[aria-label="${CSS.escape(`${b.name} Menu`)}"]`)?.focus();
      }),
  });
  const moveAsk = (b: AdmissionBlock, dir: 'up' | 'down') => ({ title: `Move ${b.name} ${dir === 'up' ? 'Up' : 'Down'}?`, verb: 'Move Rule', busy: 'Moving…' });
  const askMove = (b: AdmissionBlock, dir: 'up' | 'down') => {
    const i = list.indexOf(b);
    const n = list[dir === 'up' ? i - 1 : i + 1];
    if (!n) return;
    const op = moveOp(b, n, dir);
    const text = moveText(list, b, n, dir, pub);
    if (text) setAsk({ ...moveAsk(b, dir), op, text, destructive: exposes(list, op.change(list) ?? list, pub) });
    else void write(op, null, moveAsk(b, dir));
  };
  const deleteOp = (b: AdmissionBlock): Op => ({
    change: (cur) => withoutRule(cur, b),
    effect: (cur) => deleteText(cur, b, pub),
    failText: 'The proxy did not delete the rule',
    saved: `Rule ${b.name} deleted`,
  });
  const askDelete = (b: AdmissionBlock) => setAsk({ op: deleteOp(b), title: `Delete Rule ${b.name}?`, verb: 'Delete Rule', busy: 'Deleting…', text: deleteText(list, b, pub), destructive: true });
  /** The work of a confirmation: busy while it runs, then the dialog closes (or asks again) and the page says how it went. */
  const confirm = async (): Promise<null> => {
    if (!ask) return null;
    await write(ask.op, ask.text, { title: ask.title, verb: ask.verb, busy: ask.busy });
    // A write that asks again leaves the new question open.
    setAsk((a) => (a === ask ? null : a));
    return null;
  };

  const menu = (b: AdmissionBlock, i: number): MenuEntry[][] => [
    [{ id: 'edit', label: 'Edit Rule…', onAction: () => setEdit({ held: b }) }],
    [
      { id: 'up', label: 'Move Up', isDisabled: i === 0, onAction: () => askMove(b, 'up') },
      { id: 'down', label: 'Move Down', isDisabled: i === list.length - 1, onAction: () => askMove(b, 'down') },
    ],
    [{ id: 'delete', label: 'Delete Rule…', onAction: () => askDelete(b) }],
  ];

  const held = edit?.held ?? null;
  return (
    <>
      <WriteBanner page={page} />
      {heading}

      {list.length === 0 && pub.length === 0 ? (
        <Placeholder
          icon="empty"
          title="No Request Rules"
          description="Every S3 request goes to authentication. Add a rule to allow, deny or reject requests before that"
          action={<Button variant="pill" onPress={() => setEdit({ held: null })}>Add Rule…</Button>}
        />
      ) : (
        <>
          <BoxedGroup level={2} title="Your Rules" caption="The proxy checks them from the top, then the public-access rules. The first rule that matches decides; with none, the request goes to authentication">
            {list.length === 0 && <EmptyRow>No rules</EmptyRow>}
            {list.map((b, i) => {
              const row = ruleRow(b);
              return <PropertyRow key={b.name} label={row.title} below={row.subtitle} action={<MenuButton label={`${b.name} Menu`} icon="more" sections={menu(b, i)} />} />;
            })}
            <ActionRow icon="add" label="Add Rule…" onPress={() => setEdit({ held: null })} />
          </BoxedGroup>

          <BoxedGroup level={2} title="Public-Access Rules" caption="Made from the public access of each bucket. Change them on the bucket’s page">
            {pub.length === 0 && <EmptyRow>No public-access rules</EmptyRow>}
            {pub.map((r) => (
              <LinkRow key={r.name} href={settingsHref({ page: 'bucket', name: r.bucket })} title={r.name} subtitle={r.subtitle} />
            ))}
          </BoxedGroup>
        </>
      )}
      <p className="next-caption">
        Rules check every S3 request: S3 clients, presigned and share links (signed requests), and the Objects view. They do not check Settings, so a rule cannot lock you out of this page, nor the bulk copy, move and delete, ZIP download and search of an admin session. A change applies to the next request, also on open connections, on this proxy only: other instances keep their own rules
      </p>

      {edit && (
        <RuleDialog
          held={held}
          list={list}
          pub={pub}
          onClose={() => setEdit(null)}
          onSessionExpired={onSessionExpired}
          save={async (block, risk) => {
            const op: Op = {
              change: (cur) => withRule(cur, held, block),
              effect: (cur) => ruleChangeText(cur, held, block, pub),
              failText: 'The proxy did not save the rule',
              saved: held ? `Rule ${block.name} saved` : `Rule ${block.name} added`,
            };
            await write(op, risk, held ? { title: `Save Rule ${block.name}?`, verb: 'Save Rule', busy: 'Saving…' } : { title: `Add Rule ${block.name}?`, verb: 'Add Rule', busy: 'Adding…' }, true);
            setEdit(null);
          }}
        />
      )}
      <Dialog
        isOpen={ask !== null}
        title={ask?.title ?? ''}
        actionLabel={ask?.verb ?? ''}
        destructive={ask?.destructive ?? false}
        busyLabel={ask?.busy ?? ''}
        onCancel={() => setAsk(null)}
        onAction={confirm}
      >
        <p>{ask?.text ?? ''}</p>
      </Dialog>
    </>
  );
}
