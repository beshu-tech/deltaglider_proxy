import { useId, useState } from 'react';
import { Link } from 'react-aria-components';
import { useQueryClient } from '@tanstack/react-query';
import {
  createAuthProvider,
  previewMapping,
  syncMemberships,
  testAuthProvider,
  type AuthProvider,
  type MappingRule,
} from '../adminApi';
import { isGone } from '../adminFailure';
import { isSessionExpired } from '../errorHandling';
import { useSessionExpiredOn } from '../hooks/useSessionExpiredOn';
import { oauthCallbackUrl } from '../oauthCallback';
import { useAuthProviders } from '../queries/authProviders';
import { useAdminConfig, useIamMode } from '../queries/config';
import { useExternalIdentities } from '../queries/externalIdentities';
import { addMappingRule, holdRow, iamRowRead, iamRowTarget, laneFor, removeRow, switchRow, TAKES_NOTHING } from '../queries/rowWrites';
import { useDeleteCascade } from '../queries/cascade';
import { cascadeToast } from './deleteCascade';
import { HeldDialog } from './HeldDialog';
import type { Laned, RowRead } from './heldRow';
import { useHeldRow } from './useHeldRow';
import { useGroups } from '../queries/groups';
import { qk } from '../queries/keys';
import { useGroupMappingRules } from '../queries/mappingRules';
import { ActionRow, BoxedGroup, EmptyRow, EntryRow, PropertyRow } from '../kit/BoxedList';
import { Button } from '../kit/Button';
import type { MenuEntry } from '../kit/logic';
import { MenuButton } from '../kit/Menu';
import { LoadingState, Placeholder } from '../kit/StatePage';
import { useToast } from '../kit/toastContext';
import { failureToast, failureSentence } from './errorText';
import { ProviderDialog, RuleDialog } from './ExternalAuthDialogs';
import { byId, openRow, readRowAgain, saveRow, type EditBase, type RowWrite } from './settingWrite';
import {
  createProviderRequest,
  deleteProviderText,
  deleteRuleText,
  ruleSubject,
  disableProviderText,
  identityRow,
  previewText,
  providerFormOf,
  providerLabel,
  providerSubtitle,
  providerTestForm,
  ruleRequest,
  ruleRow,
  syncText,
  testResultText,
  PROVIDER_MERGE,
} from './externalAuthView';
import { IamReadOnlyBanner, IamSourceNote } from './IamReadOnlyBanner';
import { FilterField } from './ListParts';
import { filterItems } from '../masterDetailFilter';
import { leafCaption, settingsHref } from './settingsNav';
import { useRowDialog } from './rowDialog';
import { usePageWrites } from './useSettingWrite';
import { WriteBanner } from './WriteBanner';
import { activeLinkCount, inactiveLinkTag } from '../signInLinks';

// A dialog holds what Edit merges onto (null: a new item).
type Edit<T extends object> = { edit: EditBase<T, RowRead | null> | null } | null;
const IAM_CHANGED = 'It changed in another tab or by another admin, so nothing was saved';
/** What a confirm press does to the held provider. */
type ProviderAction = 'disable' | 'delete';

const GROUPS_HREF = settingsHref({ page: 'groups' });

/** Settings › External Authentication: identity providers, the rules of who may sign in, a preview, and the sign-ins. */
export function ExternalAuthView({ onSessionExpired }: { onSessionExpired: () => void }) {
  const toast = useToast();
  const qc = useQueryClient();
  const refetch = () =>
    Promise.all([
      qc.invalidateQueries({ queryKey: qk.authProviders.list() }),
      qc.invalidateQueries({ queryKey: qk.groupMappingRules.list() }),
      qc.invalidateQueries({ queryKey: qk.externalIdentities.list() }),
    ]);
  // An item that another admin deleted: the sentence shows, and the list is read again so its row goes.
  const page = usePageWrites(onSessionExpired, () => void refetch());
  const providers = useAuthProviders();
  const rules = useGroupMappingRules();
  const identities = useExternalIdentities();
  const groups = useGroups();
  const config = useAdminConfig({ onSessionExpired });
  const { iamMode, readOnly, loadError } = useIamMode(onSessionExpired);
  const loadFailure = providers.error ?? rules.error ?? identities.error ?? groups.error;
  useSessionExpiredOn(loadFailure, onSessionExpired);
  const providerDialog = useRowDialog<NonNullable<Edit<AuthProvider>>>();
  const providerEdit = providerDialog.state;
  const ruleDialog = useRowDialog<NonNullable<Edit<MappingRule>>>();
  const ruleEdit = ruleDialog.state;
  // Disable and Delete send the row the dialog holds; a refusal holds the stored row.
  const providerAsk = useHeldRow<AuthProvider, unknown, ProviderAction>(laneFor(qc, 'provider'));
  const ruleAsk = useHeldRow<MappingRule>(laneFor(qc, 'rule'));
  const providerGoes = useDeleteCascade('provider', providerAsk.state?.action === 'delete' ? providerAsk.state.held.row.id : null);
  const [signInQ, setSignInQ] = useState('');
  const [email, setEmail] = useState('');
  const [preview, setPreview] = useState<string | null>(null);
  const [checking, setChecking] = useState(false);
  const [syncing, setSyncing] = useState(false);
  const ruleNote = useId();

  const failed = (e: unknown, fallback: string) => {
    if (isSessionExpired(e)) onSessionExpired();
    else {
      if (isGone(e)) void refetch();
      toast(failureToast(failureSentence(e, fallback)));
    }
  };

  const heading = (
    <header className="next-pagehead">
      <div className="next-viewhead">
        <h1 className="next-title" tabIndex={-1}>External Authentication</h1>
      </div>
      <p className="next-caption">{leafCaption('access/external-auth')}</p>
      <IamSourceNote iamMode={iamMode} loadError={loadError} resource="OAuth providers + mapping rules" />
    </header>
  );
  const banner = (
    <IamReadOnlyBanner subject="the providers and mapping rules" iamMode={iamMode} loadError={loadError} />
  );

  if (providers.isLoading || rules.isLoading || identities.isLoading || groups.isLoading) {
    return <LoadingState label="Loading the external authentication settings" heading="External Authentication" />;
  }
  if (!providers.data || !rules.data || !identities.data || !groups.data) {
    return (
      <Placeholder
        level={1}
        icon="warning"
        title="External Authentication Cannot Be Loaded"
        description={failureSentence(loadFailure, 'The providers did not load')}
        action={<Button variant="pill" onPress={() => void Promise.all([providers, rules, identities, groups].filter((q) => q.error).map((q) => q.refetch()))}>Retry</Button>}
      />
    );
  }
  const all = providers.data;
  const ruleList = rules.data;
  const people = identities.data;
  const shownPeople = filterItems(people, signInQ.trim(), (i) => [i.email, i.external_sub, all.find((p) => p.id === i.provider_id)?.name]);
  const groupList = groups.data;
  const callbackUrl = oauthCallbackUrl(config.data?.oauth_callback_url, window.location.origin);

  // A stale row is read again, so the dialog shows the stored values when it opens the next time.
  const providerWrite = (id: number, keepLinks = false): RowWrite<AuthProvider, RowRead | null> => {
    const target = iamRowTarget(qc, 'provider', id);
    // `keep_links` is no field of the row: it goes with this one save.
    const put: typeof target.put = (value, version, from) => target.put(value.map((r) => ({ ...r, keep_links: true })), version, from);
    return { ...PROVIDER_MERGE, target: keepLinks ? { ...target, put } : target, noun: 'provider', changed: IAM_CHANGED };
  };
  const ruleWrite = (id: number): RowWrite<MappingRule, RowRead | null> => ({ target: iamRowTarget(qc, 'rule', id), noun: 'rule', changed: IAM_CHANGED });

  const testSaved = async (p: AuthProvider) => {
    try {
      toast({ title: testResultText(await testAuthProvider(p.id, providerTestForm(providerFormOf(p), p))) });
    } catch (e) {
      failed(e, 'The proxy did not run the test');
    }
  };
  // The Retry sends the same held row: it follows the writes of the page after the first press.
  const enable = (held: Laned<AuthProvider>) =>
    void page
      .run(
        async () => {
          await switchRow(qc, 'provider', held, { enabled: true });
          await refetch();
        },
        { failText: 'The proxy did not enable the provider', retry: () => enable(held) },
      )
      .then((ok) => ok && toast({ title: `Sign-in with ${providerLabel(held.row)} enabled` }));

  /** A failed confirm press: the sentence the dialog shows, or null when it closed. */
  const pressFailed = (close: () => void) => (e: unknown): string | null => {
    if (isGone(e)) {
      close();
      failed(e, 'The proxy did not save the change');
      return null;
    }
    if (!isSessionExpired(e)) return failureSentence(e, 'The proxy did not save the change');
    onSessionExpired();
    return null;
  };
  const gone = (message: string) => {
    void refetch();
    toast(failureToast(message));
  };
  const pressProvider = async (h: Laned<AuthProvider>, action: ProviderAction) => {
    let went = '';
    try {
      if (action === 'disable') await switchRow(qc, 'provider', h, { enabled: false });
      else {
        const cascade = await providerGoes.send((confirmed) => removeRow(qc, 'provider', h, confirmed));
        went = cascade ? cascadeToast('provider', cascade) : '';
      }
    } finally {
      await refetch();
    }
    toast({ title: action === 'disable' ? `Sign-in with ${providerLabel(h.row)} disabled` : `Provider ${providerLabel(h.row)} deleted${went}` });
  };
  const pressRule = async (h: Laned<MappingRule>) => {
    try {
      await removeRow(qc, 'rule', h, TAKES_NOTHING);
    } finally {
      await refetch();
    }
    toast({ title: 'Rule deleted' });
  };

  const check = async () => {
    if (email.trim() === '' || checking) return;
    setChecking(true);
    try {
      setPreview(previewText((await previewMapping(email.trim())).group_names));
    } catch (e) {
      // A failure is not "no rule matches": it says so.
      setPreview(null);
      failed(e, 'The proxy did not run the preview');
    } finally {
      setChecking(false);
    }
  };
  const sync = async () => {
    setSyncing(true);
    try {
      toast({ title: syncText(await syncMemberships()) });
      await Promise.all([refetch(), qc.invalidateQueries({ queryKey: qk.users.list() }), qc.invalidateQueries({ queryKey: qk.groups.list() })]);
    } catch (e) {
      failed(e, 'The proxy did not sync the groups');
    } finally {
      setSyncing(false);
    }
  };

  const providerMenu = (p: AuthProvider): MenuEntry[][] =>
    readOnly
      ? [[{ id: 'test', label: 'Test Connection', onAction: () => void testSaved(p) }]]
      : [
          [
            { id: 'edit', label: 'Edit Provider…', onAction: () => providerDialog.open({ edit: openRow(iamRowRead(qc, 'provider', p), byId(p.id), {}) }) },
            { id: 'test', label: 'Test Connection', onAction: () => void testSaved(p) },
          ],
          [p.enabled ? { id: 'disable', label: 'Disable Provider…', onAction: () => providerAsk.open(p, p.version, 'disable') } : { id: 'enable', label: 'Enable Provider', onAction: () => enable(holdRow(qc, 'provider', p)) }],
          [{ id: 'delete', label: 'Delete Provider…', onAction: () => providerAsk.open(p, p.version, 'delete') }],
        ];

  const nothing = all.length === 0 && ruleList.length === 0 && people.length === 0;
  return (
    <>
      {banner}
      <WriteBanner page={page} />
      {heading}

      {nothing ? (
        <Placeholder
          icon="empty"
          title="No Identity Providers"
          description={readOnly ? 'Declare them under access.auth_providers in the YAML configuration, and apply it' : 'Add an OAuth or OIDC provider, such as Google, so people can sign in with it'}
          action={readOnly ? undefined : <Button variant="pill" onPress={() => providerDialog.open({ edit: null })}>Add Provider…</Button>}
        />
      ) : (
        <>
          <BoxedGroup level={2} title="Identity Providers">
            {all.length === 0 && <EmptyRow>No providers</EmptyRow>}
            {all.map((p) => (
              <PropertyRow key={p.id} label={providerLabel(p)} below={providerSubtitle(p)} action={<MenuButton label={`${providerLabel(p)} Menu`} icon="more" sections={providerMenu(p)} />} />
            ))}
            {!readOnly && <ActionRow icon="add" label="Add Provider…" onPress={() => providerDialog.open({ edit: null })} />}
          </BoxedGroup>

          <BoxedGroup
            level={2}
            title="Allowed Users and Groups"
            captionId={ruleNote}
            caption={
              !readOnly && groupList.length === 0 ? (
                <>
                  A rule gives a group. Create one on the <Link className="kit-link" href={GROUPS_HREF}>Groups page</Link> first
                </>
              ) : (
                'Who may sign in with an external account, and the groups a match gets'
              )
            }
          >
            {ruleList.length === 0 && <EmptyRow>No rules</EmptyRow>}
            {ruleList.map((r) => {
              const row = ruleRow(r, groupList, all);
              return (
                <PropertyRow
                  key={r.id}
                  label={row.title}
                  below={row.subtitle}
                  action={
                    readOnly ? undefined : (
                      <MenuButton
                        label={`${row.title} Menu`}
                        icon="more"
                        sections={[[
                          { id: 'edit', label: 'Edit Rule…', onAction: () => ruleDialog.open({ edit: openRow(iamRowRead(qc, 'rule', r), byId(r.id), {}) }) },
                          { id: 'delete', label: 'Delete Rule…', onAction: () => ruleAsk.open(r, r.version) },
                        ]]}
                      />
                    )
                  }
                />
              );
            })}
            {!readOnly && <ActionRow icon="add" label="Add Rule…" onPress={() => ruleDialog.open({ edit: null })} isDisabled={groupList.length === 0} describedBy={groupList.length === 0 ? ruleNote : undefined} />}
          </BoxedGroup>

          <BoxedGroup level={2} title="Preview" caption={preview === null ? 'The groups that the rules give an address. Nothing is saved' : <span role="status">{preview}</span>}>
            <EntryRow
              label="Email Address"
              value={email}
              onChange={(v) => {
                setEmail(v);
                // A result never sits next to another address.
                setPreview(null);
              }}
              onKeyDown={(e) => {
                if (e.key === 'Enter') void check();
              }}
              placeholder="alice@company.com"
              end={<Button onPress={() => void check()} isPending={checking} isDisabled={email.trim() === ''}>Check</Button>}
            />
          </BoxedGroup>

          {people.length > 0 && <FilterField label="Filter sign-ins" value={signInQ} onChange={setSignInQ} />}
          <BoxedGroup level={2} title={`Sign-Ins (${shownPeople.length === people.length ? people.length : `${shownPeople.length} of ${people.length}`})`} caption="A person who matches a rule gets a user at the first sign-in">
            {people.length === 0 && <EmptyRow>No external sign-ins</EmptyRow>}
            {people.length > 0 && shownPeople.length === 0 && <EmptyRow>{`No sign-in matches “${signInQ.trim()}”`}</EmptyRow>}
            {shownPeople.map((i) => {
              const row = identityRow(i, all);
              const inactive = inactiveLinkTag(i, all.find((p) => p.id === i.provider_id));
              return <PropertyRow key={i.id} label={row.title} below={inactive ? `${row.subtitle} · ${inactive}` : row.subtitle} />;
            })}
            {/* Sync writes memberships, which declarative mode refuses. */}
            {!readOnly && <ActionRow label={syncing ? 'Syncing Groups…' : 'Sync Groups'} onPress={() => void (syncing ? undefined : sync())} />}
          </BoxedGroup>
        </>
      )}

      {providerEdit && (
        <ProviderDialog
          edit={providerEdit.edit}
          links={providerEdit.edit ? activeLinkCount(people, providerEdit.edit.origin.row) : 0}
          callbackUrl={callbackUrl}
          onClose={providerDialog.close}
          onSessionExpired={onSessionExpired}
          save={async (form, draft, ticks, keepLinks) => {
            const ed = providerEdit.edit;
            const claim = providerDialog.claim();
            try {
              if (ed && draft) await saveRow(providerWrite(ed.origin.row.id, keepLinks), ed, draft, ticks, (edit) => claim.set({ edit }));
              else await createAuthProvider(createProviderRequest(form));
            } catch (e) {
              if (!ed || !isGone(e)) throw e;
              claim.close();
              failed(e, 'The proxy did not save the provider');
              return;
            }
            claim.close();
            toast({ title: ed ? `Provider ${form.name.trim()} saved` : `Provider ${form.name.trim()} added` });
            await refetch();
          }}
          reread={async (draft) => {
            const ed = providerEdit.edit;
            const claim = providerDialog.claim();
            return ed ? readRowAgain(providerWrite(ed.origin.row.id), ed, draft, (edit) => claim.set({ edit })) : null;
          }}
        />
      )}
      {ruleEdit && (
        <RuleDialog
          edit={ruleEdit.edit}
          groups={groupList}
          providers={all}
          onClose={ruleDialog.close}
          onSessionExpired={onSessionExpired}
          save={async (form, draft, ticks) => {
            const ed = ruleEdit.edit;
            const claim = ruleDialog.claim();
            try {
              if (ed && draft) await saveRow(ruleWrite(ed.origin.row.id), ed, draft, ticks, (edit) => claim.set({ edit }));
              else await addMappingRule(qc, ruleRequest(form));
            } catch (e) {
              if (!ed || !isGone(e)) throw e;
              claim.close();
              failed(e, 'The proxy did not save the rule');
              return;
            }
            claim.close();
            toast({ title: ed ? 'Rule saved' : 'Rule added' });
            await refetch();
          }}
          reread={async (draft) => {
            const ed = ruleEdit.edit;
            const claim = ruleDialog.claim();
            return ed ? readRowAgain(ruleWrite(ed.origin.row.id), ed, draft, (edit) => claim.set({ edit })) : null;
          }}
        />
      )}
      <HeldDialog
        held={providerAsk}
        spec={(p, action) => ({
          title: action === 'disable' ? `Disable ${providerLabel(p)}?` : `Delete Provider ${providerLabel(p)}?`,
          verb: action === 'disable' ? 'Disable Provider' : 'Delete Provider',
          busy: 'Saving…',
          destructive: true,
          target: { kind: 'Provider', name: providerLabel(p) },
          body: <p>{action === 'disable' ? disableProviderText(p, all) : deleteProviderText(p, all, providerGoes.lines ?? ['The page is reading the mapping rules and sign-in links of this provider'])}</p>,
        })}
        onAction={pressProvider}
        options={{ gone, fail: pressFailed(providerAsk.close) }}
      />
      <HeldDialog
        held={ruleAsk}
        spec={(r) => ({ title: 'Delete Rule?', verb: 'Delete Rule', busy: 'Saving…', destructive: true, target: { kind: 'Rule', name: `"${ruleSubject(r)}"` }, body: <p>{deleteRuleText(r, groupList, all)}</p> })}
        onAction={pressRule}
        options={{ gone, fail: pressFailed(ruleAsk.close) }}
      />
    </>
  );
}
