import { useCallback, useEffect, useState } from 'react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { ConfigConflictError, deliveryStateOf, getSectionVersioned, SectionVersionMissingError, testEventDestination, type SectionRead, type StorageSectionBody } from '../adminApi';
import { applySection } from '../applySection';
import type { EventDeliveryWire } from '../components/webhookDeliveryPayload';
import { ApiError, isSessionExpired } from '../errorHandling';
import { isGone } from '../adminFailure';
import { useEventOutboxSummary } from '../queries/eventOutbox';
import { qk } from '../queries/keys';
import { ActionRow, BoxedGroup, ButtonRow, EmptyRow, LinkRow, PropertyRow, SwitchRow } from '../kit/BoxedList';
import { Button } from '../kit/Button';
import { Dialog, type DialogTarget } from '../kit/Dialog';
import { filterDestinations } from '../listFilters';
import { withParams } from '../nextUi';
import { FilterField } from './ListParts';
import { ruleFilterOf } from './rulesView';
import { MenuButton } from '../kit/Menu';
import { LoadingState, Placeholder } from '../kit/StatePage';
import { StatusText } from '../kit/Status';
import { useToast } from '../kit/toastContext';
import { DestinationDialog, TuningDialog } from './DeliveryDialogs';
import {
  allowLocalOnEffect,
  DESTINATIONS_CAPTION,
  deleteEffect,
  destinationLines,
  hasTarget,
  isLive,
  isOn,
  offEffect,
  onEffect,
  localReceiversSubtitle,
  sendSubtitle,
  settingsOf,
  shortError,
  toggleEffect,
  tuningPatch,
  tuningSummary,
  whyNotApplied,
  withDestination,
  withoutDestination,
  withToggled,
  type DeliveryContext,
  type DeliverySettings,
  type Destination,
  type Effect,
  type ReplicationFacts,
} from './deliveryView';
import { failureToast, failureSentence } from './errorText';
import { deliveryText } from './eventLogView';
import { leafCaption, settingsHref } from './settingsNav';
import { DESTINATION_MERGE, destinationPrints } from './secretPrints';
import { byName, EditGoneError, ListChangedError, openRow, pressListRow, readRowAgain, RowBase, saveRow, sectionListTarget, throwIfRefused, writeList, type EditBase, type RebaseOptions, type RowWrite, type Tick } from './settingWrite';
import { HeldDialog } from './HeldDialog';
import { useHeldRow } from './useHeldRow';
import type { Held } from './heldRow';
import { useRowDialog, type DialogClaim } from './rowDialog';
import { useInstantSetting, usePageWrites } from './useSettingWrite';
import { WriteBanner } from './WriteBanner';

type AdvancedBody = { event_delivery?: EventDeliveryWire } | null;
/** The version of a list write: the section read that the list came from. */
type Read = SectionRead<unknown> | null;
/** The base of Edit Destination: one read gives the destination, its version and the prints of its secrets. */
const REBASE: RebaseOptions<Destination, Read> = { ...DESTINATION_MERGE, printsOf: (read, d) => destinationPrints(read, d.name) };
/** A confirmation: its words and its work; the work answers a sentence when it failed. */
const DELIVERY_TARGET: DialogTarget = { kind: 'Setting', name: 'Event delivery' };
type Ask = { title: string; verb: string; busy: string; target: DialogTarget; effect: Effect; work: () => Promise<string | null> } | null;
/** What a confirm press does to the held destination. */
type RowAction = 'on' | 'off' | 'delete';

/** The sections with their versions; a write sends the version the page shows (If-Match). */
const ADVANCED_KEY = [...qk.config(), 'section', 'advanced'] as const;
const STORAGE_KEY = [...qk.config(), 'section', 'storage'] as const;
const PATH = 'integrations/event-delivery';
const WAIT = 'A change is being saved';

const CHANGED = 'The delivery settings changed in another tab, by another admin or by an earlier save of yours, so nothing was saved. The page now shows the current settings. Check them, then make your change again';
const TUNING_CHANGED =
  'The delivery settings changed after you opened Delivery Tuning: in another tab, by another admin or by an earlier save of yours. Nothing was saved. Cancel, open Delivery Tuning again, then retry';
const DIALOG_CHANGED = 'The delivery settings changed in another tab, by another admin or by an earlier save of yours, so nothing was saved';
const LOST = 'The proxy did not answer, so it is not known whether the change was saved. Look at the settings, then retry if the change is not there';

/** No answer came: a network failure or a gateway error. The write may have been stored. */
const isLost = (e: unknown) => e instanceof TypeError || (e instanceof DOMException && e.name === 'AbortError') || (e instanceof ApiError && (e.status === 502 || e.status === 504));

/** A failure as the page shows it: a conflict or a lost answer gets its own words. */
function shownError(e: unknown, changed: string): unknown {
  if (isSessionExpired(e)) return e;
  if (e instanceof ConfigConflictError || e instanceof ListChangedError) return new Error(changed);
  if (isLost(e)) return new Error(LOST);
  return e;
}

/** What the storage section says of event-driven replication, the other reader of the event log. */
function replicationFacts(body: StorageSectionBody | null | undefined): ReplicationFacts | null {
  if (!body) return null;
  const r = body.replication as { enabled?: boolean; rules?: Array<{ enabled?: boolean }> } | undefined;
  return { enabled: r?.enabled ?? true, ruleOn: (r?.rules ?? []).some((x) => x.enabled !== false) };
}

/** Settings › Event Delivery: the switches, the tuning and the destinations, with the state of the event log. */
export function DeliveryView({ search, navigate, onSessionExpired }: { search: string; navigate: (url: string, opts?: { replace?: boolean }) => void; onSessionExpired: () => void }) {
  const toast = useToast();
  const qc = useQueryClient();
  const page = usePageWrites(onSessionExpired);
  const advanced = useQuery({ queryKey: ADVANCED_KEY, queryFn: () => getSectionVersioned<AdvancedBody>('advanced') });
  const storage = useQuery({ queryKey: STORAGE_KEY, queryFn: () => getSectionVersioned<StorageSectionBody | null>('storage'), retry: false });
  const outbox = useEventOutboxSummary();
  // The open destination dialog: `base` null is Add Destination; else what Edit merges onto (one read: row, version, prints).
  const dialog = useRowDialog<{ base: EditBase<Destination, Read> | null }>();
  const edit = dialog.state;
  // What Delivery Tuning started from: its save compares with these settings and sends this version.
  const [tuning, setTuning] = useState<{ settings: DeliverySettings; version: SectionRead<unknown> } | null>(null);
  const [ask, setAsk] = useState<Ask>(null);
  // Turn On, Turn Off and Delete of one destination: the press sends the destination and the version that the dialog shows.
  const held = useHeldRow<Destination, RowBase<Destination, Read>, RowAction>();

  const expired = isSessionExpired(advanced.error);
  useEffect(() => {
    if (expired) onSessionExpired();
  }, [expired, onSessionExpired]);

  const done = useCallback(() => Promise.all([qc.invalidateQueries({ queryKey: qk.config() }), qc.invalidateQueries({ queryKey: qk.eventOutbox.all() })]), [qc]);
  const data = advanced.data;
  const settings = settingsOf(data?.body?.event_delivery);
  const pending = outbox.data ? outbox.data.counts.pending : null;
  const ctx: DeliveryContext = { settings, pending, replication: replicationFacts(storage.data?.body) };

  /** One part of the settings, sent alone with `version`; then the reads again, also after a failure. */
  const applyPart = async (patch: EventDeliveryWire, version: SectionRead<unknown> | undefined, changed = CHANGED) => {
    try {
      if (!version) throw new SectionVersionMissingError('advanced');
      return await applySection(qc, 'advanced', { event_delivery: patch }, version);
    } catch (e) {
      throw shownError(e, changed);
    } finally {
      await done();
    }
  };
  // The version in the cache when the write starts: a toast Retry runs after a refetch and must send the new one.
  const shownVersion = () => qc.getQueryData<SectionRead<AdvancedBody>>(ADVANCED_KEY);
  const enabledSetting = useInstantSetting(settings.enabled, page, (value: boolean) => applyPart({ enabled: value }, shownVersion()), `The proxy did not turn delivery ${settings.enabled ? 'off' : 'on'}`);
  const localSetting = useInstantSetting(
    settings.allowLocal,
    page,
    (value: boolean) => applyPart({ allow_local: value }, shownVersion()),
    'The proxy did not change the address rule',
  );
  // A switch write has no dialog to hold the page: the list and the tuning wait for it, or their save would meet its 409.
  const switching = enabledSetting.isPending || localSetting.isPending;

  const heading = (
    <header className="next-pagehead">
      <div className="next-viewhead">
        <h1 className="next-title" tabIndex={-1}>Event Delivery</h1>
      </div>
      <p className="next-caption">{leafCaption(PATH)}</p>
    </header>
  );
  if (advanced.isLoading) return <LoadingState label="Loading the delivery settings" heading="Event Delivery" />;
  if (!data) {
    return (
      <Placeholder
        level={1}
        icon="warning"
        title="Event Delivery Cannot Be Loaded"
        description={failureSentence(advanced.error, 'The delivery settings did not load')}
        action={<Button variant="pill" onPress={() => void advanced.refetch()}>Retry</Button>}
      />
    );
  }

  const destinations = settings.destinations;
  const q = ruleFilterOf(search);
  const shown = filterDestinations(destinations, q);
  const target = sectionListTarget<Destination[], AdvancedBody>(qc, 'advanced', (body) => body?.event_delivery?.destinations ?? [], (list) => ({ event_delivery: { destinations: list } }));
  /**
   * A list write from the list the page shows, with its version: a change elsewhere refuses it, the page reads
   * again and the user looks again. Its dialog holds the page, and it cannot start while a switch saves.
   */
  const saveList = async (change: (cur: Destination[]) => Destination[] | null, saved: string, gone: () => string): Promise<void> => {
    try {
      page.report(await writeList(target, { value: destinations, version: data }, change));
    } catch (e) {
      throw e instanceof EditGoneError ? new Error(gone()) : shownError(e, CHANGED);
    } finally {
      await done();
    }
    toast({ title: saved });
  };
  const rowWrite: RowWrite<Destination, Read> = { ...REBASE, target, noun: 'destination', changed: DIALOG_CHANGED, write: (cur, base, merged) => withDestination(cur, base.row, merged) };
  /** Edit Destination: the one row save (`saveRow`); a refusal rebases the open dialog. */
  const saveEdit = async (held: EditBase<Destination, Read>, next: Destination, ticks: readonly Tick[], claim: DialogClaim<{ base: EditBase<Destination, Read> | null }>): Promise<void> => {
    try {
      page.report(await saveRow(rowWrite, held, next, ticks, (base) => claim.set({ base })));
    } catch (e) {
      if (e instanceof Error && (e.cause instanceof ListChangedError || e.cause instanceof EditGoneError)) throw e;
      throw e instanceof EditGoneError ? new Error(whyNotApplied(held.base?.list.value ?? [], held.origin.row, next)) : shownError(e, CHANGED);
    } finally {
      await done();
    }
    toast({ title: `Destination ${next.name} saved` });
  };

  /** A press of Turn On, Turn Off or Delete: the held destination with its read; a refusal holds the stored one. */
  const pressRow = async (h: Held<Destination, RowBase<Destination, Read>>, action: RowAction) => {
    const name = h.row.name;
    try {
      page.report(await pressListRow(rowWrite, h, (cur, row) => (action === 'delete' ? withoutDestination(cur, row) : withToggled(cur, row, action === 'on'))));
    } finally {
      await done();
    }
    toast({ title: action === 'delete' ? `Destination ${name} deleted` : `Destination ${name} is ${action === 'on' ? 'on' : 'off'}` });
  };
  const pressFailed = (action: RowAction) => (e: unknown): string | null => {
    const failText = action === 'delete' ? 'The proxy did not delete the destination' : `The proxy did not turn the destination ${action === 'on' ? 'on' : 'off'}`;
    if (isSessionExpired(e)) {
      onSessionExpired();
      return null;
    }
    if (isGone(e)) {
      held.close();
      toast(failureToast(failureSentence(e, failText)));
      return null;
    }
    return failureSentence(shownError(e, CHANGED), failText);
  };
  const openHeld = (d: Destination, action: RowAction) => {
    const base = RowBase.of({ value: destinations, version: data }, byName<Destination>(d.name), REBASE.printsOf);
    if (base) held.open(base.row, base, action);
  };

  /** Work that answers a sentence on failure, for a confirmation. */
  const attempt = async (work: () => Promise<unknown>, failText: string): Promise<string | null> => {
    try {
      await work();
      return null;
    } catch (e) {
      if (isSessionExpired(e)) {
        onSessionExpired();
        return null;
      }
      // Deleted elsewhere: the sentence, the dialog closes, the row goes.
      if (isGone(e)) {
        await done();
        toast(failureToast(failureSentence(e, failText)));
        return null;
      }
      return failureSentence(e, failText);
    }
  };

  const live = destinations.some(isLive);
  const needLocal = outbox.data?.needs_allow_local ?? [];
  const localSubtitle = localReceiversSubtitle(localSetting.value, needLocal);
  // A toast Retry repeats the action the user confirmed, so it does not ask again.
  const setEnabled = (value: boolean) =>
    setAsk(
      value
        ? { title: 'Turn Delivery On?', verb: 'Turn On', busy: 'Turning on…', target: DELIVERY_TARGET, effect: onEffect(ctx), work: async () => { await enabledSetting.set(true); return null; } }
        : { title: 'Turn Delivery Off?', verb: 'Turn Off', busy: 'Turning off…', target: DELIVERY_TARGET, effect: offEffect(ctx), work: async () => { await enabledSetting.set(false); return null; } },
    );
  const setLocal = (value: boolean) => {
    if (!value) {
      void localSetting.set(false);
      return;
    }
    setAsk({ title: 'Allow Local Receivers?', verb: 'Allow', busy: 'Saving…', target: { kind: 'Setting', name: 'Local receivers' }, effect: allowLocalOnEffect(), work: async () => { await localSetting.set(true); return null; } });
  };
  /** The words of a confirm press, from the held destination: they follow the stored one after a refusal. */
  const heldWords = (d: Destination, action: RowAction) => {
    const on = action === 'on';
    const effect = action === 'delete' ? deleteEffect(d, ctx) : toggleEffect(d, on, ctx);
    return {
      title: action === 'delete' ? `Delete Destination ${d.name}?` : `Turn ${d.name} ${on ? 'On' : 'Off'}?`,
      verb: action === 'delete' ? 'Delete' : on ? 'Turn On' : 'Turn Off',
      busy: action === 'delete' ? 'Deleting…' : on ? 'Turning on…' : 'Turning off…',
      target: { kind: 'Destination', name: d.name },
      destructive: effect.destructive,
      body: <p>{effect.lines.join('. ')}</p>,
    };
  };
  const sendTest = async (d: Destination) => {
    const failed = await attempt(async () => {
      const answer = await testEventDestination(d.name);
      if (!answer.ok) throw new Error(`Destination ${d.name} did not take the test event: ${shortError(answer.error ?? 'no reason given')}`);
      toast({ title: `Destination ${d.name} took the test event` });
    }, 'The proxy did not send the test event');
    if (failed) toast({ title: failed });
  };
  const confirm = async (): Promise<string | null> => {
    if (!ask) return null;
    const err = await ask.work();
    if (!err) setAsk((a) => (a === ask ? null : a));
    return err;
  };

  const state = outbox.data ? deliveryText(deliveryStateOf(outbox.data)) : null;
  const counts = outbox.data?.counts;
  const lastError = outbox.data && deliveryStateOf(outbox.data) === 'failing' ? outbox.data.last_delivery_error : null;
  const openDestination = (name: string) => {
    const base = openRow<Destination, Read>({ value: destinations, version: data }, byName(name), REBASE);
    if (base) dialog.open({ base });
  };
  return (
    <>
      <WriteBanner page={page} />
      {heading}
      <BoxedGroup>
        <PropertyRow
          label="Status"
          value={state ? <StatusText tone={state.tone}>{state.text}</StatusText> : <StatusText tone="neutral">Not known</StatusText>}
          below={
            <span className="next-lines">
              {counts ? <span>{`${counts.pending} waiting · ${counts.failed} failed`}</span> : <span>{failureSentence(outbox.error, 'The proxy did not send the event log counts')}</span>}
              {lastError && <span>{`Last error: ${shortError(lastError)}`}</span>}
            </span>
          }
        />
        <LinkRow href={settingsHref({ page: 'events' })} title="Event Log" subtitle="Each event with its attempts and errors. Requeue failed events there" />
      </BoxedGroup>
      <BoxedGroup>
        <SwitchRow
          title="Send Events"
          subtitle={sendSubtitle({ enabled: enabledSetting.value, destinations })}
          isSelected={enabledSetting.value}
          isDisabled={localSetting.isPending || (!enabledSetting.value && !live)}
          isPending={enabledSetting.isPending}
          status={enabledSetting.status}
          onChange={setEnabled}
        />
        <SwitchRow
          title="Allow Local Receivers"
          subtitle={localSubtitle}
          isSelected={localSetting.value}
          isDisabled={enabledSetting.isPending || (localSetting.value && needLocal.length > 0)}
          isPending={localSetting.isPending}
          status={localSetting.status}
          onChange={setLocal}
        />
        <ButtonRow title="Delivery Tuning" subtitle={tuningSummary(settings)} isDisabled={switching} onPress={() => setTuning({ settings, version: data })} />
      </BoxedGroup>

      {destinations.length > 0 && <FilterField label="Filter destinations" value={q} onChange={(v) => navigate(withParams(settingsHref({ page: 'delivery' }), { q: v || null }), { replace: true })} />}
      <BoxedGroup
        level={2}
        title="Destinations"
        caption={DESTINATIONS_CAPTION}
      >
        {destinations.length === 0 && <EmptyRow>No destinations</EmptyRow>}
        {destinations.length > 0 && shown.length === 0 && <EmptyRow>{`No destination name, kind, channel, bucket or prefix contains “${q}”`}</EmptyRow>}
        {destinations.length > 0 && shown.length === 0 && <ActionRow label="Clear Filter" onPress={() => navigate(settingsHref({ page: 'delivery' }), { replace: true })} />}
        {shown.map((d) => (
          <PropertyRow
            key={d.name}
            label={d.name}
            value={d.type === 'slack' ? 'Slack' : 'Webhook'}
            below={
              <span className="next-lines">
                {destinationLines(d).map((l) => <span key={l}>{l}</span>)}
                {!isOn(d) && <StatusText tone="neutral">Off: no event goes to it, and none is kept for it</StatusText>}
                {!hasTarget(d) && <StatusText tone="warn">No receiver: nothing is sent to it</StatusText>}
              </span>
            }
            action={
              <MenuButton
                label={`${d.name} Menu`}
                icon="more"
                sections={[
                  [{ id: 'edit', label: 'Edit Destination…', disabledReason: switching ? WAIT : undefined, onAction: () => openDestination(d.name) }],
                  [
                    { id: 'test', label: 'Send Test Event', onAction: () => void sendTest(d) },
                    { id: 'toggle', label: isOn(d) ? 'Turn Off…' : 'Turn On…', disabledReason: switching ? WAIT : undefined, onAction: () => openHeld(d, isOn(d) ? 'off' : 'on') },
                  ],
                  [{ id: 'delete', label: 'Delete Destination…', disabledReason: switching ? WAIT : undefined, onAction: () => openHeld(d, 'delete') }],
                ]}
              />
            }
          />
        ))}
        <ActionRow icon="add" label="Add Destination…" isDisabled={switching} onPress={() => dialog.open({ base: null })} />
      </BoxedGroup>
      <p className="next-caption">These settings and the event log belong to this proxy instance. Each instance sends the events of the writes it served, with its own settings</p>

      {edit && (
        <DestinationDialog
          edit={edit.base}
          ctx={ctx}
          onClose={dialog.close}
          onSessionExpired={onSessionExpired}
          save={async (next, ticks) => {
            const held = edit.base;
            const claim = dialog.claim();
            if (held) await saveEdit(held, next, ticks, claim);
            else await saveList((cur) => withDestination(cur, null, next), `Destination ${next.name} added`, () => whyNotApplied(destinations, null, next));
            claim.close();
          }}
          reread={async (draft) => {
            const held = edit.base;
            const claim = dialog.claim();
            if (!held) return null;
            return readRowAgain(rowWrite, held, draft, (base) => claim.set({ base }));
          }}
        />
      )}
      {tuning && (
        <TuningDialog
          settings={tuning.settings}
          onClose={() => setTuning(null)}
          onSessionExpired={onSessionExpired}
          save={async (form) => {
            const patch = tuningPatch(form, tuning.settings);
            if (Object.keys(patch).length > 0) {
              const answer = await applyPart(patch, tuning.version, TUNING_CHANGED);
              throwIfRefused(answer, 'The proxy did not save the settings');
              page.report(answer);
              toast({ title: 'Delivery tuning saved' });
            }
            setTuning(null);
          }}
        />
      )}
      <HeldDialog
        held={held}
        spec={heldWords}
        onAction={pressRow}
        options={(action) => ({ links: action === 'on' ? ['enabled'] : [], gone: (message) => void done().then(() => toast(failureToast(message))), fail: pressFailed(action) })}
      />
      <Dialog
        isOpen={ask !== null}
        title={ask?.title ?? ''}
        actionLabel={ask?.verb ?? ''}
        destructive={ask?.effect.destructive ?? false}
        target={ask?.target ?? DELIVERY_TARGET}
        busyLabel={ask?.busy ?? ''}
        onCancel={() => setAsk(null)}
        onAction={confirm}
      >
        <p>{ask?.effect.lines.join('. ') ?? ''}</p>
      </Dialog>
    </>
  );
}
