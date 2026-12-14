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
import { deleteText, moved, moveText, publicRules, ruleRow, withoutRule, withRule } from './admissionView';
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
type Ask = { kind: 'delete'; b: AdmissionBlock } | { kind: 'move'; b: AdmissionBlock; n: AdmissionBlock; dir: 'up' | 'down'; text: string } | null;

const CONFLICT = 'This change is not saved: the request rules changed in another tab or by another admin';
const GONE = 'The rule changed or was removed in the meantime, so nothing was saved';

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
  const write = (change: (cur: AdmissionBlock[]) => AdmissionBlock[] | null, failText: string, inDialog = false): Promise<boolean> => {
    const run = queue.current.then(() => page.list(target, qc.getQueryData<typeof seen>(ADMISSION_RULES_KEY) ?? seen, change, { failText, conflictText: CONFLICT, goneText: GONE, done, inDialog }));
    queue.current = run.catch(() => undefined);
    return run;
  };

  const move = async (b: AdmissionBlock, n: AdmissionBlock, dir: 'up' | 'down') => {
    if (!(await write((cur) => moved(cur, b, n, dir), 'The proxy did not move the rule'))) return;
    toast({ title: `${b.name} moved ${dir}` });
    // The browser drops focus from a row that React moves: the moved rule's menu button takes it back.
    requestAnimationFrame(() => {
      const a = document.activeElement;
      if (a === null || a === document.body) document.querySelector<HTMLElement>(`button[aria-label="${CSS.escape(`${b.name} Menu`)}"]`)?.focus();
    });
  };
  const askMove = (b: AdmissionBlock, dir: 'up' | 'down') => {
    const i = list.indexOf(b);
    const n = list[dir === 'up' ? i - 1 : i + 1];
    if (!n) return;
    const text = moveText(b, n, dir);
    if (text) setAsk({ kind: 'move', b, n, dir, text });
    else void move(b, n, dir);
  };
  /** The work of a confirmation: busy while it runs, then the dialog closes and the page says how it went. */
  const confirm = async (): Promise<null> => {
    if (!ask) return null;
    if (ask.kind === 'move') await move(ask.b, ask.n, ask.dir);
    else if (await write((cur) => withoutRule(cur, ask.b), 'The proxy did not delete the rule')) toast({ title: `Rule ${ask.b.name} deleted` });
    setAsk(null);
    return null;
  };

  const menu = (b: AdmissionBlock, i: number): MenuEntry[][] => [
    [{ id: 'edit', label: 'Edit Rule…', onAction: () => setEdit({ held: b }) }],
    [
      { id: 'up', label: 'Move Up', isDisabled: i === 0, onAction: () => askMove(b, 'up') },
      { id: 'down', label: 'Move Down', isDisabled: i === list.length - 1, onAction: () => askMove(b, 'down') },
    ],
    [{ id: 'delete', label: 'Delete Rule…', onAction: () => setAsk({ kind: 'delete', b }) }],
  ];

  const held = edit?.held ?? null;
  const heldAt = held ? list.findIndex((b) => b.name === held.name) : list.length;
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
        Rules check every S3 request, the requests of the Objects view included, but not Settings: a rule cannot lock you out of this page. A change applies to the next request, also on open connections, on this proxy only: other instances keep their own rules
      </p>

      {edit && (
        <RuleDialog
          held={held}
          otherNames={list.filter((b) => b.name !== held?.name).map((b) => b.name)}
          below={list.slice(heldAt + 1).map((b) => b.name)}
          publicCount={pub.length}
          onClose={() => setEdit(null)}
          onSessionExpired={onSessionExpired}
          save={async (block) => {
            const ok = await write((cur) => withRule(cur, held, block), 'The proxy did not save the rule', true);
            setEdit(null);
            if (ok) toast({ title: held ? `Rule ${block.name} saved` : `Rule ${block.name} added` });
          }}
        />
      )}
      <Dialog
        isOpen={ask !== null}
        title={ask === null ? '' : ask.kind === 'delete' ? `Delete Rule ${ask.b.name}?` : `Move ${ask.b.name} ${ask.dir === 'up' ? 'Up' : 'Down'}?`}
        actionLabel={ask?.kind === 'move' ? 'Move Rule' : 'Delete Rule'}
        destructive={ask?.kind === 'delete'}
        busyLabel={ask?.kind === 'move' ? 'Moving…' : 'Deleting…'}
        onCancel={() => setAsk(null)}
        onAction={confirm}
      >
        <p>{ask === null ? '' : ask.kind === 'delete' ? deleteText(list, ask.b, pub.length) : ask.text}</p>
      </Dialog>
    </>
  );
}
