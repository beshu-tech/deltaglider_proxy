import { Fragment, useId, useRef, useState } from 'react';
import { isSessionExpired } from '../errorHandling';
import { ActionDialog } from '../kit/ActionDialog';
import { ActionRow, BoxedGroup, CheckRows, EntryRow, RadioRows, TextAreaRow } from '../kit/BoxedList';
import { IconButton } from '../kit/Button';
import { StatusText } from '../kit/Status';
import { useTouched } from '../kit/useTouched';
import { Callout, DialogStatus, Note, ReadAgain, StaleTicks } from './DialogParts';
import { useEditTicks } from './rowTicks';
import { DESTINATION_MERGE } from './secretPrints';
import type { SectionRead } from '../adminApi';
import type { EditBase, Tick } from './settingWrite';
import {
  ATTEMPTS_CAPTION,
  EVENT_KINDS,
  KIND_TEXT,
  destinationEffect,
  destinationErrors,
  destinationFormOf,
  destinationFormOfType,
  destinationOf,
  headerErrors,
  tuningEffect,
  tuningErrors,
  tuningFormOf,
  type DeliveryContext,
  type DeliverySettings,
  type Destination,
  type DestinationField,
  type DestinationForm,
  type Effect,
  type HeaderForm,
  type TuningField,
  type TuningForm,
} from './deliveryView';
import { failureSentence } from './errorText';
import { slackPreview } from '../slackView';
import { SlackGuide, SlackPreviewRows } from './SlackGuide';

/** The effect of a save, shown before it. */
function EffectNote({ id, effect }: { id: string; effect: Effect | null }) {
  if (!effect || effect.lines.length === 0) return null;
  return effect.warn ? <Callout id={id}>{effect.lines.join('. ')}</Callout> : <Note id={id}>{effect.lines.join('. ')}</Note>;
}

function useSave(save: () => Promise<void>, onSessionExpired: () => void, fallback: string) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // A ref, not state: two presses in one frame both see the old state.
  const running = useRef(false);
  const submit = async () => {
    if (running.current) return;
    running.current = true;
    setBusy(true);
    setError(null);
    try {
      await save();
    } catch (e) {
      if (isSessionExpired(e)) onSessionExpired();
      else setError(failureSentence(e, fallback));
      setBusy(false);
      running.current = false;
    }
  };
  return { busy, error, setError, submit };
}

const bad = (text: string | undefined) => (text ? <StatusText tone="bad">{text}</StatusText> : undefined);

const TYPES = [
  { value: 'webhook' as const, label: 'Webhook', subtitle: 'A POST of the deltaglider.event.v2 JSON to a URL' },
  { value: 'slack' as const, label: 'Slack', subtitle: 'A chat message in a Slack channel' },
];
const CONNECT = [
  { value: 'webhook' as const, label: 'Incoming webhook', subtitle: 'Posts to the one channel that Slack bound the URL to' },
  { value: 'bot' as const, label: 'Bot token', subtitle: 'Posts to the channel you name, through chat.postMessage' },
];

/** Add Destination and Edit Destination. A stored secret is never shown: an empty field keeps it. */
export function DestinationDialog({ edit, ctx, save, reread, onClose, onSessionExpired }: {
  /** What Edit merges onto: the read it opened with and the latest read (one read each: row, version, prints). Null: a new destination. */
  edit: EditBase<Destination, SectionRead<unknown> | null> | null;
  ctx: DeliveryContext;
  /** Throws on failure; the dialog shows it. `ticks`: the fields whose value of yours replaces the other admin's. */
  save: (d: Destination, ticks: readonly Tick[]) => Promise<void>;
  /** Reads the stored destination again after a failed read; answers the sentence to show. */
  reread: (draft: Destination) => Promise<string | null>;
  onClose: () => void;
  onSessionExpired: () => void;
}) {
  // The latest base; with no fresh read, the row the dialog opened with (Save waits).
  const held = edit ? (edit.base?.row ?? edit.origin.row) : null;
  const warning = useId();
  const kindsLabel = useId();
  // One id per caption that can hold an error: the field names it in aria-describedby.
  const ids = { name: useId(), url: useId() };
  const others = ctx.settings.destinations.filter((d) => d.name !== held?.name).map((d) => d.name);
  const [form, setForm] = useState<DestinationForm>(() => destinationFormOf(held, others));
  const [seq, setSeq] = useState(0);
  const { touch, shown } = useTouched<DestinationField>();
  const errors = destinationErrors(form, held, others, ctx.settings.allowLocal);
  const valid = Object.keys(errors).length === 0;
  const next = destinationOf(form);
  // A field that both admins changed asks a tick, given against the current base, before the save replaces the other admin's value.
  const ticks = useEditTicks(edit, next, DESTINATION_MERGE);
  // The effect of what the save writes: the draft merged onto the base.
  const effect = valid ? destinationEffect(held, ticks.merged, ctx) : null;
  const waitsTick = ticks.waits || ticks.noBase;
  const s = useSave(() => save(next, ticks.ticks), onSessionExpired, 'The proxy did not save the destination');
  const [reading, setReading] = useState(false);
  const readAgain = async () => {
    setReading(true);
    try {
      s.setError(await reread(next));
    } finally {
      setReading(false);
    }
  };
  const set = <K extends keyof DestinationForm>(k: K, field?: DestinationField) => (value: DestinationForm[K]) => {
    setForm((f) => ({ ...f, [k]: value }));
    if (field) touch(field);
    s.setError(null);
  };
  const setHeader = (id: string, patch: Partial<HeaderForm>) => {
    setForm((f) => ({ ...f, headers: f.headers.map((h) => (h.id === id ? { ...h, ...patch } : h)) }));
    touch('headers');
    s.setError(null);
  };
  const removeHeader = (id: string) => setForm((f) => ({ ...f, headers: f.headers.filter((h) => h.id !== id) }));
  const addHeader = () => {
    setForm((f) => ({ ...f, headers: [...f.headers, { id: `new${seq}`, name: '', value: '', stored: false }] }));
    setSeq((n) => n + 1);
  };
  const err = (f: DestinationField) => shown(f, errors[f]);
  // A new URL can refuse a stored header, so its error shows once the URL is touched too.
  const headersError = err('headers') ?? shown('url', errors.headers);
  const webhook = form.type === 'webhook';
  const rowErrors = shown('headers', 'shown') ? headerErrors(form.headers) : {};
  return (
    <ActionDialog
      title={held ? `Edit Destination ${held.name}` : 'Add Destination'}
      target={held ? { kind: 'Destination', name: held.name } : { kind: 'New', name: 'Destination' }}
      onEscape={onClose}
      cancel={{ label: 'Cancel', onPress: onClose }}
      action={{ label: held ? 'Save' : 'Add Destination', onPress: () => void s.submit(), isDisabled: !valid || waitsTick, isPending: s.busy, variant: effect?.destructive ? 'destructive' : 'suggested' }}
      describedBy={effect && effect.lines.length > 0 ? warning : undefined}
    >
      <BoxedGroup captionId={ids.name} caption={bad(err('name')) ?? 'Letters, digits and - _ . only. The proxy keeps stored secrets and the delivery state by this name'}>
        <EntryRow label="Name" mono isRequired autoFocus value={form.name} onChange={set('name', 'name')} onBlur={() => touch('name')} describedBy={ids.name} isInvalid={Boolean(err('name'))} />
      </BoxedGroup>
      <BoxedGroup title="Type">
        <RadioRows label="Type" value={form.type} onChange={held ? set('type') : (t) => { setForm((f) => destinationFormOfType(f, t, others)); s.setError(null); }} options={TYPES} />
      </BoxedGroup>
      {webhook ? (
        <>
          <BoxedGroup
            captionId={ids.url}
            caption={bad(err('url')) ?? (form.urlStored ? 'The URL is a secret and is not shown. Leave it empty to keep the stored one' : 'An https:// URL. An http:// URL or a private or loopback address needs Allow Local Receivers')}
          >
            <EntryRow
              label="URL"
              mono
              isRequired={!form.urlStored}
              value={form.url}
              onChange={set('url', 'url')}
              onBlur={() => touch('url')}
              describedBy={ids.url}
              isInvalid={Boolean(err('url'))}
              placeholder={form.urlStored ? 'Unchanged' : 'https://hooks.example.com/deltaglider'}
            />
          </BoxedGroup>
          <BoxedGroup title="Headers" intro={headersError && Object.keys(rowErrors).length === 0 ? bad(headersError) : 'Sent with every request, such as an Authorization token. A stored value is not shown: leave it empty to keep it'}>
            {form.headers.map((h, i) =>
              h.stored ? (
                <EntryRow
                  key={h.id}
                  label={h.name}
                  help={bad(rowErrors[h.id] && `Header ${i + 1}: ${rowErrors[h.id]}`)}
                  mono
                  password={{ showLabel: `Show ${h.name}`, hideLabel: `Hide ${h.name}` }}
                  value={h.value}
                  onChange={(value) => setHeader(h.id, { value })}
                  isInvalid={Boolean(rowErrors[h.id])}
                  placeholder="Unchanged"
                  end={<IconButton label={`Remove Header ${h.name}`} icon="close" onPress={() => removeHeader(h.id)} />}
                />
              ) : (
                <Fragment key={h.id}>
                  <EntryRow label={`Header Name ${i + 1}`} help={bad(rowErrors[h.id] && `Header ${i + 1}: ${rowErrors[h.id]}`)} mono value={h.name} onChange={(name) => setHeader(h.id, { name })} isInvalid={Boolean(rowErrors[h.id])} placeholder="Authorization" end={<IconButton label={`Remove Header ${i + 1}`} icon="close" onPress={() => removeHeader(h.id)} />} />
                  <EntryRow label={`Header Value ${i + 1}`} mono password={{ showLabel: `Show Header Value ${i + 1}`, hideLabel: `Hide Header Value ${i + 1}` }} value={h.value} onChange={(value) => setHeader(h.id, { value })} isInvalid={Boolean(rowErrors[h.id])} />
                </Fragment>
              ),
            )}
            <ActionRow icon="add" label="Add Header" adds onPress={addHeader} />
          </BoxedGroup>
        </>
      ) : (
        <>
          <BoxedGroup title="How to Post">
            <RadioRows label="How to Post" value={form.slackConnect} onChange={set('slackConnect')} options={CONNECT} />
          </BoxedGroup>
          {form.slackConnect === 'webhook' ? (
            <BoxedGroup>
              <EntryRow
                label="Incoming Webhook URL"
                help={bad(err('slackUrl')) ?? (form.slackUrlStored ? 'The URL is a secret and is not shown. Leave it empty to keep the stored one' : 'The hooks.slack.com URL that Slack made. It is a secret: the page does not show it after you save, but the config file on the proxy holds it as typed')}
                mono
                isRequired={!form.slackUrlStored}
                password={{ showLabel: 'Show Incoming Webhook URL', hideLabel: 'Hide Incoming Webhook URL' }}
                value={form.slackUrl}
                onChange={set('slackUrl', 'slackUrl')}
                onBlur={() => touch('slackUrl')}
                isInvalid={Boolean(err('slackUrl'))}
                placeholder={form.slackUrlStored ? 'Unchanged' : 'https://hooks.slack.com/services/…'}
              />
              <EntryRow label="Sender Name" value={form.username} onChange={set('username')} placeholder="DeltaGlider" />
              <EntryRow label="Icon Emoji" mono value={form.iconEmoji} onChange={set('iconEmoji')} placeholder=":package:" />
            </BoxedGroup>
          ) : (
            <BoxedGroup>
              <EntryRow label="Channel" help={bad(err('channel'))} mono isRequired value={form.channel} onChange={set('channel', 'channel')} onBlur={() => touch('channel')} isInvalid={Boolean(err('channel'))} placeholder="#deploys or C0123ABC" />
              <EntryRow
                label="Bot Token"
                help={bad(err('botToken')) ?? 'The xoxb- token needs the scopes chat:write and chat:write.public. A stored token is not shown: leave it empty to keep it'}
                mono
                isRequired={!form.botTokenStored}
                password={{ showLabel: 'Show Bot Token', hideLabel: 'Hide Bot Token' }}
                value={form.botToken}
                onChange={set('botToken', 'botToken')}
                onBlur={() => touch('botToken')}
                isInvalid={Boolean(err('botToken'))}
                placeholder={form.botTokenStored ? 'Unchanged' : 'xoxb-…'}
              />
            </BoxedGroup>
          )}
          <SlackPreviewRows preview={slackPreview({ connect: form.slackConnect, username: form.username, channel: form.channel, events: form.events, bucket: form.bucket, prefix: form.prefix })} />
          <SlackGuide mode={form.slackConnect} />
        </>
      )}
      <section className="kit-group">
        <h3 id={kindsLabel} className="kit-group__title">Events</h3>
        <CheckRows labelledBy={kindsLabel} value={form.events} onChange={set('events')} options={EVENT_KINDS.map((k) => ({ value: k, label: KIND_TEXT[k] }))} />
        <p className="kit-group__caption">With none checked, it gets every kind of event</p>
      </section>
      <BoxedGroup title="Objects" intro="Empty bucket and prefix: every object">
        <EntryRow label="Bucket" mono value={form.bucket} onChange={set('bucket')} placeholder="Every bucket" />
        <EntryRow label="Prefix" mono value={form.prefix} onChange={set('prefix')} placeholder="Every key" />
        <TextAreaRow label="Include" help={bad(err('include')) ?? 'One pattern per line, such as **/*.zip'} mono value={form.include} onChange={set('include', 'include')} onBlur={() => touch('include')} isInvalid={Boolean(err('include'))} />
        <TextAreaRow label="Exclude" help={bad(err('exclude')) ?? 'A key that matches an exclude pattern is never sent'} mono value={form.exclude} onChange={set('exclude', 'exclude')} onBlur={() => touch('exclude')} isInvalid={Boolean(err('exclude'))} />
      </BoxedGroup>
      <EffectNote id={warning} effect={effect} />
      <StaleTicks conflicts={ticks.conflicts} ticked={ticks.paths} onChange={ticks.setPaths} />
      {ticks.noBase && <ReadAgain onPress={() => void readAgain()} isPending={reading} />}
      <DialogStatus busy={s.busy} busyText="Saving the destination…" error={s.error} />
    </ActionDialog>
  );
}

const TUNING: Array<{ field: TuningField; label: string; caption: string; placeholder: string }> = [
  { field: 'tick', label: 'Check Every', caption: 'How often the proxy looks for events to send. At least 1s', placeholder: '10s' },
  { field: 'batchSize', label: 'Batch Size', caption: 'Events taken per batch, from 1 to 500. A check takes more batches while they come back full', placeholder: '50' },
  { field: 'requestTimeout', label: 'Request Timeout', caption: 'The time each request may take. At least 500ms', placeholder: '5s' },
  { field: 'maxAttempts', label: 'Attempts', caption: ATTEMPTS_CAPTION, placeholder: '8' },
  { field: 'retryBase', label: 'First Retry After', caption: 'The wait before the second try. It doubles with each try', placeholder: '5s' },
  { field: 'retryMax', label: 'Longest Retry Wait', caption: 'The wait between tries never grows above this', placeholder: '5m' },
  { field: 'staleClaimAfter', label: 'Take Again After', caption: 'An event that a check took and did not settle in this time is taken again, such as after a crash', placeholder: '60s' },
  { field: 'deliveredRetention', label: 'Keep Delivered Events For', caption: 'Delivered events leave the Event Log after this. 0s: no age limit (the count limit still applies)', placeholder: '24h' },
  { field: 'deliveredMaxRows', label: 'Keep at Most', caption: 'Delivered events that the Event Log keeps. Waiting and failed events do not count', placeholder: '10000' },
  { field: 'pruneBatch', label: 'Prune Batch', caption: 'Events one prune round deletes. 0 turns off the age and count limits while delivery is on', placeholder: '100' },
];

/** Delivery Tuning: sends only the fields the dialog changed. */
export function TuningDialog({ settings, save, onClose, onSessionExpired }: {
  settings: DeliverySettings;
  /** Throws on failure; the dialog shows it. */
  save: (form: TuningForm) => Promise<void>;
  onClose: () => void;
  onSessionExpired: () => void;
}) {
  const note = useId();
  const captions = useId();
  const [form, setForm] = useState<TuningForm>(() => tuningFormOf(settings));
  const { touch, shown } = useTouched<TuningField>();
  const errors = tuningErrors(form);
  const valid = Object.keys(errors).length === 0;
  const effect = valid ? tuningEffect(form, settings) : null;
  const s = useSave(() => save(form), onSessionExpired, 'The proxy did not save the settings');
  return (
    <ActionDialog
      title="Delivery Tuning"
      onEscape={onClose}
      cancel={{ label: 'Cancel', onPress: onClose }}
      action={{ label: 'Save', onPress: () => void s.submit(), isDisabled: !valid, isPending: s.busy }}
      describedBy={effect && effect.lines.length > 0 ? note : undefined}
    >
      {TUNING.map((t, i) => (
        <BoxedGroup key={t.field} captionId={`${captions}-${t.field}`} caption={bad(shown(t.field, errors[t.field])) ?? t.caption}>
          <EntryRow
            label={t.label}
            mono
            isRequired
            autoFocus={i === 0}
            value={form[t.field]}
            onChange={(value) => {
              setForm((f) => ({ ...f, [t.field]: value }));
              touch(t.field);
              s.setError(null);
            }}
            onBlur={() => touch(t.field)}
            describedBy={`${captions}-${t.field}`}
            isInvalid={Boolean(shown(t.field, errors[t.field]))}
            placeholder={t.placeholder}
          />
        </BoxedGroup>
      ))}
      <EffectNote id={note} effect={effect} />
      <DialogStatus busy={s.busy} busyText="Saving the settings…" error={s.error} />
    </ActionDialog>
  );
}
