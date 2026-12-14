import { useCallback, useEffect, useRef, useState } from 'react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { ConfigConflictError, deliveryStateOf, getSectionVersioned, type StorageSectionBody } from '../adminApi';
import { applySection } from '../applySection';
import type { EventDeliveryWire } from '../components/webhookDeliveryPayload';
import { isSessionExpired } from '../errorHandling';
import { useEventOutboxSummary } from '../queries/eventOutbox';
import { qk } from '../queries/keys';
import { ActionRow, BoxedGroup, ButtonRow, EmptyRow, LinkRow, PropertyRow, SwitchRow } from '../kit/BoxedList';
import { Button } from '../kit/Button';
import { Dialog } from '../kit/Dialog';
import { MenuButton } from '../kit/Menu';
import { LoadingState, Placeholder } from '../kit/StatePage';
import { StatusText } from '../kit/Status';
import { useToast } from '../kit/toastContext';
import { DestinationDialog, TuningDialog } from './DeliveryDialogs';
import {
  allowLocalOnEffect,
  deleteEffect,
  destinationLines,
  hasTarget,
  offEffect,
  onEffect,
  settingsOf,
  shortError,
  tuningPatch,
  tuningSummary,
  withDestination,
  withoutDestination,
  type DeliveryContext,
  type Destination,
  type Effect,
  type ReplicationFacts,
} from './deliveryView';
import { failureText } from './errorText';
import { deliveryText } from './eventLogView';
import { leafCaption, settingsHref } from './settingsNav';
import { EditGoneError, ListChangedError, sectionListTarget, throwIfRefused, writeList } from './settingWrite';
import { useInstantSetting, usePageWrites } from './useSettingWrite';
import { fieldSentence } from './usersView';
import { WriteBanner } from './WriteBanner';

type AdvancedBody = { event_delivery?: EventDeliveryWire } | null;
/** A confirmation: its words and its work; the work answers a sentence when it failed. */
type Ask = { title: string; verb: string; busy: string; effect: Effect; work: () => Promise<string | null> } | null;

/** The sections with their versions; a write sends the version the page shows (If-Match). */
const ADVANCED_KEY = [...qk.config(), 'section', 'advanced'] as const;
const STORAGE_KEY = [...qk.config(), 'section', 'storage'] as const;
const PATH = 'integrations/event-delivery';

const GONE = 'The destination changed or was removed in the meantime, so nothing was saved';
const CHANGED = 'The delivery settings changed in another tab or by another admin, so nothing was saved. Look again, then retry';

/** What the storage section says of event-driven replication, the other reader of the event log. */
function replicationFacts(body: StorageSectionBody | null | undefined): ReplicationFacts | null {
  if (!body) return null;
  const r = body.replication as { enabled?: boolean; rules?: Array<{ enabled?: boolean }> } | undefined;
  return { enabled: r?.enabled ?? true, ruleOn: (r?.rules ?? []).some((x) => x.enabled !== false) };
}

/** Settings › Event Delivery: the switches, the tuning and the destinations, with the state of the event log. */
export function DeliveryView({ onSessionExpired }: { onSessionExpired: () => void }) {
  const toast = useToast();
  const qc = useQueryClient();
  const page = usePageWrites(onSessionExpired);
  const advanced = useQuery({ queryKey: ADVANCED_KEY, queryFn: () => getSectionVersioned<AdvancedBody>('advanced') });
  const storage = useQuery({ queryKey: STORAGE_KEY, queryFn: () => getSectionVersioned<StorageSectionBody | null>('storage'), retry: false });
  const outbox = useEventOutboxSummary();
  const [edit, setEdit] = useState<{ held: Destination | null } | null>(null);
  const [tuning, setTuning] = useState(false);
  const [ask, setAsk] = useState<Ask>(null);
  // One write at a time: the next one starts from the list the last one left.
  const queue = useRef<Promise<unknown>>(Promise.resolve());

  const expired = isSessionExpired(advanced.error);
  useEffect(() => {
    if (expired) onSessionExpired();
  }, [expired, onSessionExpired]);

  const done = useCallback(() => Promise.all([qc.invalidateQueries({ queryKey: qk.config() }), qc.invalidateQueries({ queryKey: qk.eventOutbox.all() })]), [qc]);
  const data = advanced.data;
  const settings = settingsOf(data?.body?.event_delivery);
  const pending = outbox.data ? outbox.data.counts.pending : null;
  const ctx: DeliveryContext = { settings, pending, replication: replicationFacts(storage.data?.body) };

  /** One part of the settings, sent alone with the version the page shows; then the reads again. */
  const applyPart = async (patch: EventDeliveryWire) => {
    const answer = await applySection(qc, 'advanced', { event_delivery: patch }, data?.version ?? null).catch((e: unknown) => {
      if (e instanceof ConfigConflictError) return null;
      throw e;
    });
    await done();
    if (answer === null) throw new Error(CHANGED);
    return answer;
  };
  const enabledSetting = useInstantSetting(settings.enabled, page, (value: boolean) => applyPart({ enabled: value }), `The proxy did not turn delivery ${settings.enabled ? 'off' : 'on'}`);
  const localSetting = useInstantSetting(settings.allowLocal, page, (value: boolean) => applyPart({ allow_local: value }), 'The proxy did not change the address rule');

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
        description={fieldSentence(failureText(advanced.error, 'The proxy did not answer'))}
        action={<Button variant="pill" onPress={() => void advanced.refetch()}>Retry</Button>}
      />
    );
  }

  const destinations = settings.destinations;
  const target = sectionListTarget<Destination[], AdvancedBody>(qc, 'advanced', (body) => body?.event_delivery?.destinations ?? [], (list) => ({ event_delivery: { destinations: list } }));
  /** A list write from the list the page shows: a change elsewhere refuses it, the page reads again and the user looks again. */
  const saveList = async (change: (cur: Destination[]) => Destination[] | null, saved: string): Promise<void> => {
    const run = queue.current.then(async () => {
      const answer = await writeList(target, { value: destinations, version: data.version }, change).catch((e: unknown) => {
        if (e instanceof ListChangedError || e instanceof EditGoneError) return e;
        throw e;
      });
      await done();
      if (answer instanceof ListChangedError) throw new Error(CHANGED);
      if (answer instanceof EditGoneError) {
        toast({ title: GONE });
        return;
      }
      page.report(answer);
      toast({ title: saved });
    });
    queue.current = run.catch(() => undefined);
    await run;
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
      return fieldSentence(failureText(e, failText));
    }
  };

  const live = destinations.some(hasTarget);
  const setEnabled = (value: boolean) =>
    setAsk(
      value
        ? { title: 'Turn Delivery On?', verb: 'Turn On', busy: 'Turning on…', effect: onEffect(ctx), work: async () => { await enabledSetting.set(true); return null; } }
        : { title: 'Turn Delivery Off?', verb: 'Turn Off', busy: 'Turning off…', effect: offEffect(ctx), work: async () => { await enabledSetting.set(false); return null; } },
    );
  const setLocal = (value: boolean) => {
    if (!value) {
      void localSetting.set(false);
      return;
    }
    setAsk({ title: 'Allow Local Receivers?', verb: 'Allow', busy: 'Saving…', effect: allowLocalOnEffect(), work: async () => { await localSetting.set(true); return null; } });
  };
  const askDelete = (d: Destination) =>
    setAsk({
      title: `Delete Destination ${d.name}?`,
      verb: 'Delete',
      busy: 'Deleting…',
      effect: deleteEffect(d, ctx),
      work: () => attempt(() => saveList((cur) => withoutDestination(cur, d), `Destination ${d.name} deleted`), 'The proxy did not delete the destination'),
    });
  const confirm = async (): Promise<string | null> => {
    if (!ask) return null;
    const err = await ask.work();
    if (!err) setAsk((a) => (a === ask ? null : a));
    return err;
  };

  const state = outbox.data ? deliveryText(deliveryStateOf(outbox.data)) : null;
  const counts = outbox.data?.counts;
  const lastError = outbox.data && deliveryStateOf(outbox.data) === 'failing' ? outbox.data.last_delivery_error : null;
  const held = edit?.held ?? null;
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
              {counts ? <span>{`${counts.pending} waiting · ${counts.failed} failed`}</span> : <span>{fieldSentence(failureText(outbox.error, 'The proxy did not send the event log counts'))}</span>}
              {lastError && <span>{`Last error: ${shortError(lastError)}`}</span>}
            </span>
          }
        />
        <LinkRow href={settingsHref({ page: 'events' })} title="Event Log" subtitle="Each event with its attempts and errors. Requeue failed events there" />
      </BoxedGroup>
      <BoxedGroup>
        <SwitchRow
          title="Send Events"
          subtitle={enabledSetting.value ? 'Events go to the destinations that select them' : live ? 'No event is sent' : 'Add a destination first'}
          isSelected={enabledSetting.value}
          isDisabled={!enabledSetting.value && !live}
          isPending={enabledSetting.isPending}
          status={enabledSetting.status}
          onChange={setEnabled}
        />
        <SwitchRow
          title="Allow Local Receivers"
          subtitle={localSetting.value ? 'URLs on http:// and on private and loopback addresses are allowed. Cloud-metadata addresses stay refused' : 'Only https:// URLs on public addresses'}
          isSelected={localSetting.value}
          isPending={localSetting.isPending}
          status={localSetting.status}
          onChange={setLocal}
        />
        <ButtonRow title="Delivery Tuning" subtitle={tuningSummary(settings)} onPress={() => setTuning(true)} />
      </BoxedGroup>

      <BoxedGroup
        level={2}
        title="Destinations"
        caption="A webhook gets a POST of the deltaglider.event.v1 JSON of each event; Slack gets a message. An event counts as delivered when every destination that selects it answered with a 2xx status; a redirect counts as a failure, and a failed post gets another try later. Receivers should ignore a repeated event id. Requests carry no signature: to let a receiver check them, add a header such as Authorization"
      >
        {destinations.length === 0 && <EmptyRow>No destinations</EmptyRow>}
        {destinations.map((d) => (
          <PropertyRow
            key={d.name}
            label={d.name}
            value={d.type === 'slack' ? 'Slack' : 'Webhook'}
            below={
              <span className="next-lines">
                {destinationLines(d).map((l) => <span key={l}>{l}</span>)}
                {!hasTarget(d) && <StatusText tone="warn">No receiver: nothing is sent to it</StatusText>}
              </span>
            }
            action={
              <MenuButton
                label={`${d.name} Menu`}
                icon="more"
                sections={[
                  [{ id: 'edit', label: 'Edit Destination…', onAction: () => setEdit({ held: d }) }],
                  [{ id: 'delete', label: 'Delete Destination…', onAction: () => askDelete(d) }],
                ]}
              />
            }
          />
        ))}
        <ActionRow icon="add" label="Add Destination…" onPress={() => setEdit({ held: null })} />
      </BoxedGroup>
      <p className="next-caption">These settings and the event log belong to this proxy instance. Each instance sends the events of the writes it served, with its own settings</p>

      {edit && (
        <DestinationDialog
          held={held}
          ctx={ctx}
          onClose={() => setEdit(null)}
          onSessionExpired={onSessionExpired}
          save={async (next) => {
            await saveList((cur) => withDestination(cur, held, next), held ? `Destination ${next.name} saved` : `Destination ${next.name} added`);
            setEdit(null);
          }}
        />
      )}
      {tuning && (
        <TuningDialog
          settings={settings}
          onClose={() => setTuning(false)}
          onSessionExpired={onSessionExpired}
          save={async (form) => {
            const patch = tuningPatch(form, settings);
            if (Object.keys(patch).length > 0) {
              const answer = await applyPart(patch);
              throwIfRefused(answer, 'The proxy did not save the settings');
              page.report(answer);
              toast({ title: 'Delivery tuning saved' });
            }
            setTuning(false);
          }}
        />
      )}
      <Dialog
        isOpen={ask !== null}
        title={ask?.title ?? ''}
        actionLabel={ask?.verb ?? ''}
        destructive={ask?.effect.destructive ?? false}
        busyLabel={ask?.busy ?? ''}
        onCancel={() => setAsk(null)}
        onAction={confirm}
      >
        <p>{ask?.effect.lines.join('. ') ?? ''}</p>
      </Dialog>
    </>
  );
}
