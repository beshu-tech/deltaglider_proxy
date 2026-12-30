import { useRef, useState } from 'react';
import { useRowDialog } from './rowDialog';
import { useQueryClient } from '@tanstack/react-query';
import type { AdminConfig, AdmissionBlock, SectionRead, WhoamiResponse } from '../adminApi';
import { ADMISSION_RULES_KEY, useAdminConfig, useAdmissionRules, useOpenAccess, WHOAMI_KEY } from '../queries/config';
import { qk } from '../queries/keys';
import { ActionRow, BoxedGroup, EmptyRow, LinkRow, PropertyRow } from '../kit/BoxedList';
import { Button } from '../kit/Button';
import { Dialog, type DialogTarget } from '../kit/Dialog';
import { Paragraphs } from '../kit/Paragraphs';
import type { MenuEntry } from '../kit/logic';
import { MenuButton } from '../kit/Menu';
import { LoadingState, Placeholder } from '../kit/StatePage';
import { filterRequestRules } from '../listFilters';
import { withParams } from '../nextUi';
import { FilterField } from './ListParts';
import { ruleFilterOf } from './rulesView';
import { useToast } from '../kit/toastContext';
import { ADMISSION_ROW_MERGE, deleteEffect, moved, moveEffect, publicRules, RULES_SCOPE_NOTE, ruleChange, ruleRow, withoutRule, withRule, type Effect, type Setting } from './admissionView';
import { RuleDialog } from './AdmissionDialogs';
import { failureSentence, failureToast } from './errorText';
import { leafCaption, settingsHref } from './settingsNav';
import { byName, openRow, readRowAgain, RowRemoved, saveRow, sectionListTarget, type EditBase, type RowWrite } from './settingWrite';
import { usePageWrites } from './useSettingWrite';
import { WriteBanner } from './WriteBanner';

type Wire = { blocks?: AdmissionBlock[] } | null;
type Read = SectionRead<unknown> | null;
// A rule dialog: its edit, or null for a new rule.
type Edit = { edit: EditBase<AdmissionBlock, Read> | null } | null;
type Change = (cur: AdmissionBlock[]) => AdmissionBlock[] | null;
/** One change: the list after it, and its effect on a given list with the public-access rules and auth mode of then. */
interface Op {
  change: Change;
  effect: (cur: AdmissionBlock[], s: Setting) => Effect;
  failText: string;
  saved: string;
  after?: () => void;
}
/** A confirmation: the op, the words the user sees, and the effect they confirm, which the write checks again on the list it changes. */
type Ask = { op: Op; title: string; verb: string; busy: string; target: DialogTarget; text: string; key: string; destructive: boolean } | null;
type AskWords = Pick<NonNullable<Ask>, 'title' | 'verb' | 'busy' | 'target'>;
const ruleTarget = (name: string): DialogTarget => ({ kind: 'Rule', name });

const CONFLICT = 'This change is not saved: the request rules changed in another tab or by another admin';
const MOVE_FILTERED = 'Clear the filter to move rules';
const GONE = 'The rules changed in the meantime, so nothing was saved';
const ROW_CHANGED = 'The request rules changed in another tab or by another admin, so nothing was saved';

/** Settings › Request Rules: the rules that allow, deny or reject an S3 request before authentication, in the order the proxy checks them. */
export function AdmissionView({ search, navigate, onSessionExpired }: { search: string; navigate: (url: string, opts?: { replace?: boolean }) => void; onSessionExpired: () => void }) {
  const toast = useToast();
  const qc = useQueryClient();
  const page = usePageWrites(onSessionExpired);
  const rules = useAdmissionRules(onSessionExpired);
  const config = useAdminConfig({ onSessionExpired });
  const openAccess = useOpenAccess();
  const dialog = useRowDialog<NonNullable<Edit>>();
  const edit = dialog.state;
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
  if (rules.isLoading || config.isLoading || openAccess.isLoading) return <LoadingState label="Loading the request rules" heading="Request Rules" />;
  if (!rules.data || !config.data) {
    return (
      <Placeholder
        level={1}
        icon="warning"
        title="Request Rules Cannot Be Loaded"
        description={failureSentence(rules.error ?? config.error, 'The admission rules did not load')}
        action={<Button variant="pill" onPress={() => void Promise.all([rules, config].filter((q) => q.error).map((q) => q.refetch()))}>Retry</Button>}
      />
    );
  }

  const list = rules.data.value;
  const seen = rules.data;
  const loaded = config.data;
  const pub = publicRules(loaded.bucket_policies);
  const setting: Setting = { pub, open: openAccess.data === true };
  // The setting of the last load: Reload and Apply loads the config and the auth mode again with the rules.
  const current = (): Setting => {
    const who = qc.getQueryData<WhoamiResponse>(WHOAMI_KEY);
    return { pub: publicRules((qc.getQueryData<AdminConfig>(qk.config()) ?? loaded).bucket_policies), open: who ? who.mode === 'open' : setting.open };
  };
  const section = sectionListTarget<AdmissionBlock[], Wire>(qc, 'admission', (body) => body?.blocks ?? [], (blocks) => ({ blocks }));
  const target = {
    ...section,
    load: async () => {
      await Promise.all([qc.refetchQueries({ queryKey: qk.config(), exact: true }), qc.refetchQueries({ queryKey: WHOAMI_KEY })]);
      return section.load();
    },
  };
  const done = () => qc.invalidateQueries({ queryKey: qk.config() });
  // Edit Rule: the merged rule in the place the server gives it, while its effect is still the one the user saw (`key`).
  const ruleWrite = (key: string): RowWrite<AdmissionBlock, Read> => ({
    ...ADMISSION_ROW_MERGE,
    target,
    noun: 'rule',
    changed: ROW_CHANGED,
    write: (cur, base, merged) => {
      if (cur.some((b, i) => i !== base.index && b.name === merged.name)) throw new Error(`Another rule is named ${merged.name}, so nothing was saved`);
      const now = ruleChange(cur, base.row, merged, current());
      if (now.text !== null && now.key !== key) throw new Error(`${now.text}. Nothing was saved: read the warning, then save again`);
      return base.withRow(cur, merged);
    },
  });
  /**
   * Runs `op` on the list the write starts from (also after Reload and Apply). When its effect there is not the one
   * the user confirmed (`seenKey`: the request classes, conditions and answers, and the words), nothing is saved and the page asks again.
   */
  const write = async (op: Op, seenKey: string, words: AskWords, inDialog = false): Promise<boolean> => {
    const guarded: Change = (cur) => {
      const next = op.change(cur);
      if (!next) return null;
      const now = op.effect(cur, current());
      if (now.text === null || now.key === seenKey) return next;
      setAsk({ ...words, op, text: now.text, key: now.key, destructive: true });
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
    effect: (cur, s) => moveEffect(cur, b, n, dir, s),
    failText: 'The proxy did not move the rule',
    saved: `${b.name} moved ${dir}`,
    // The browser drops focus from a row that React moves: the moved rule's menu button takes it back.
    after: () =>
      requestAnimationFrame(() => {
        const a = document.activeElement;
        if (a === null || a === document.body) document.querySelector<HTMLElement>(`button[aria-label="${CSS.escape(`${b.name} Menu`)}"]`)?.focus();
      }),
  });
  const moveAsk = (b: AdmissionBlock, dir: 'up' | 'down'): AskWords => ({ title: `Move ${b.name} ${dir === 'up' ? 'Up' : 'Down'}?`, verb: 'Move Rule', busy: 'Moving…', target: ruleTarget(b.name) });
  const askMove = (b: AdmissionBlock, dir: 'up' | 'down') => {
    const i = list.indexOf(b);
    const n = list[dir === 'up' ? i - 1 : i + 1];
    if (!n) return;
    const op = moveOp(b, n, dir);
    const e = moveEffect(list, b, n, dir, setting);
    if (e.text) setAsk({ ...moveAsk(b, dir), op, text: e.text, key: e.key, destructive: e.exposes });
    else void write(op, e.key, moveAsk(b, dir));
  };
  const deleteOp = (b: AdmissionBlock): Op => ({
    change: (cur) => withoutRule(cur, b),
    effect: (cur, s) => deleteEffect(cur, b, s),
    failText: 'The proxy did not delete the rule',
    saved: `Rule ${b.name} deleted`,
  });
  const askDelete = (b: AdmissionBlock) => {
    const e = deleteEffect(list, b, setting);
    setAsk({ op: deleteOp(b), title: `Delete Rule ${b.name}?`, verb: 'Delete Rule', busy: 'Deleting…', target: ruleTarget(b.name), text: e.text ?? '', key: e.key, destructive: true });
  };
  /** The work of a confirmation: busy while it runs, then the dialog closes (or asks again) and the page says how it went. */
  const confirm = async (): Promise<null> => {
    if (!ask) return null;
    await write(ask.op, ask.key, { title: ask.title, verb: ask.verb, busy: ask.busy, target: ask.target });
    // A write that asks again leaves the new question open.
    setAsk((a) => (a === ask ? null : a));
    return null;
  };

  const q = ruleFilterOf(search);
  const shown = filterRequestRules(list, q);
  // A move acts on the whole order: with a filter the neighbour may be hidden.
  const filtered = shown.length !== list.length;
  const menu = (b: AdmissionBlock, i: number): MenuEntry[][] => [
    [{ id: 'edit', label: 'Edit Rule…', onAction: () => dialog.open({ edit: openRow(seen, byName(b.name), {}) }) }],
    [
      { id: 'up', label: 'Move Up', disabledReason: filtered ? MOVE_FILTERED : i === 0 ? 'This rule is the first' : undefined, onAction: () => askMove(b, 'up') },
      { id: 'down', label: 'Move Down', disabledReason: filtered ? MOVE_FILTERED : i === list.length - 1 ? 'This rule is the last' : undefined, onAction: () => askMove(b, 'down') },
    ],
    [{ id: 'delete', label: 'Delete Rule…', onAction: () => askDelete(b) }],
  ];

  return (
    <>
      <WriteBanner page={page} />
      {heading}

      {list.length === 0 && pub.length === 0 ? (
        <Placeholder
          icon="empty"
          title="No Request Rules"
          description="Every S3 request goes to authentication. Add a rule to allow, deny or reject requests before that"
          action={<Button variant="pill" onPress={() => dialog.open({ edit: null })}>Add Rule…</Button>}
        />
      ) : (
        <>
          {list.length > 0 && <FilterField label="Filter rules" value={q} onChange={(v) => navigate(withParams(settingsHref({ page: 'admission' }), { q: v || null }), { replace: true })} />}
          <BoxedGroup level={2} title="Your Rules" caption="The proxy checks them from the top, then the public-access rules. The first rule that matches decides; with none, the request goes to authentication">
            {list.length === 0 && <EmptyRow>No rules</EmptyRow>}
            {list.length > 0 && shown.length === 0 && <EmptyRow>{`No rule name, action, bucket, path, method or address contains “${q}”`}</EmptyRow>}
            {list.length > 0 && shown.length === 0 && <ActionRow label="Clear Filter" onPress={() => navigate(settingsHref({ page: 'admission' }), { replace: true })} />}
            {shown.map((b) => {
              const row = ruleRow(b);
              return <PropertyRow key={b.name} label={row.title} below={row.subtitle} action={<MenuButton label={`${b.name} Menu`} icon="more" sections={menu(b, list.indexOf(b))} />} />;
            })}
            <ActionRow icon="add" label="Add Rule…" onPress={() => dialog.open({ edit: null })} />
          </BoxedGroup>

          <BoxedGroup level={2} title="Public-Access Rules" caption="Made from the public access of each bucket. Change them on the bucket’s page">
            {pub.length === 0 && <EmptyRow>No public-access rules</EmptyRow>}
            {pub.map((r) => (
              <LinkRow key={r.name} href={settingsHref({ page: 'bucket', name: r.bucket })} title={r.name} subtitle={r.subtitle} />
            ))}
          </BoxedGroup>
        </>
      )}
      <Paragraphs className="next-caption" text={RULES_SCOPE_NOTE} />

      {edit && (
        <RuleDialog
          edit={edit.edit}
          list={list}
          setting={setting}
          onClose={dialog.close}
          onSessionExpired={onSessionExpired}
          save={async (block, key, ticks) => {
            const ed = edit.edit;
            const claim = dialog.claim();
            if (!ed) {
              const op: Op = {
                change: (cur) => withRule(cur, null, block),
                effect: (cur, s) => ruleChange(cur, null, block, s),
                failText: 'The proxy did not save the rule',
                saved: `Rule ${block.name} added`,
              };
              await write(op, key, { title: `Add Rule ${block.name}?`, verb: 'Add Rule', busy: 'Adding…', target: ruleTarget(block.name) }, true);
              claim.close();
              return;
            }
            // One write at a time, with the version of the dialog's base (never the page's).
            const run = queue.current.then(() => saveRow(ruleWrite(key), ed, block, ticks, (next) => claim.set({ edit: next })));
            queue.current = run.catch(() => undefined);
            try {
              await run;
            } catch (e) {
              if (!(e instanceof RowRemoved)) throw e;
              // The rule is gone: the dialog closes with the sentence, and the rules are read again.
              claim.close();
              toast(failureToast(e.message));
              void done();
              return;
            }
            claim.close();
            toast({ title: `Rule ${block.name} saved` });
            void done();
          }}
          reread={async (draft) => {
            const ed = edit.edit;
            const claim = dialog.claim();
            return ed ? readRowAgain(ruleWrite(''), ed, draft, (next) => claim.set({ edit: next })) : null;
          }}
        />
      )}
      <Dialog
        isOpen={ask !== null}
        title={ask?.title ?? ''}
        actionLabel={ask?.verb ?? ''}
        destructive={ask?.destructive ?? false}
        target={ask?.target ?? ruleTarget('')}
        busyLabel={ask?.busy ?? ''}
        onCancel={() => setAsk(null)}
        onAction={confirm}
      >
        <p>{ask?.text ?? ''}</p>
      </Dialog>
    </>
  );
}
