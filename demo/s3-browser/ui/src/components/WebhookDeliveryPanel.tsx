/**
 * Event delivery panel — edits `advanced.event_delivery` through the section
 * API (`/api/admin/config/section/advanced`).
 *
 * Single source of truth: the editor `value` IS the form state (destination
 * rows + scalars) via `useSectionEditor`'s `pick`/`toPayload`. Each destination
 * is one `EventDestinationCard` in a `RowListEditor`; secrets use
 * `MaskedSecretInput` and pass the sentinel through untouched, and the server
 * restores them by destination name and field.
 */
import { DESTINATIONS_HELP, ENABLE_HELP, RETENTION_HELP } from './eventDeliveryTexts';
import { useEffect, useMemo, useRef, useState } from 'react';
import { Button, Input, Space, Switch, Typography } from 'antd';
import { Alert } from './Alert';
import { ApiOutlined } from '@ant-design/icons';
import type { SectionApplyResponse } from '../adminApi';
import { deliveryStateOf } from '../adminApi';
import { DELIVERY_LABELS } from '../fieldLabels';
import { useEventOutboxSummary } from '../queries/eventOutbox';
import { useCardStyles, contentColumn, CONTENT_WIDE, BREAKPOINT } from './shared-styles';
import { ErrorState, LoadingState } from './StatePlaceholders';
import { useIsNarrow } from '../useIsNarrow';
import { useSectionEditor } from '../useSectionEditor';
import { useNavigation } from '../NavigationContext';
import SectionHeader from './SectionHeader';
import FormField from './FormField';
import ApplyDialog from './ApplyDialog';
import { AdvancedDisclosure } from './ruleEditorFields';
import EventDestinationCard from './EventDestinationCard';
import StickyDirtyBar from './StickyDirtyBar';
import { useFieldValidation, v, type FieldValidation } from '../validation';
import RowListEditor from './RowListEditor';
import ListFilter from './ListFilter';
import { filterDestinations } from '../listFilters';
import { LIMITS, limitText, type DurationLimit } from './jobs/humanDuration';
import {
  EMPTY_FORM,
  formFromWire,
  buildPayloadFromForm,
  newDestination,
  type DestinationRow,
  type WebhookFormState,
  type AdvancedSectionWebhookBody,
  webhookMergeSpec,
} from './webhookDeliveryPayload';
import LabelledSwitch from './LabelledSwitch';

const { Text } = Typography;

interface Props {
  onSessionExpired?: () => void;
}

function PanelShell({ children }: { children: React.ReactNode }) {
  return (
    <div
      style={{
        // Wide canvas: a Slack destination lays out as two columns
        // (config + pinned preview) and needs the horizontal room.
        ...contentColumn(CONTENT_WIDE),
        display: 'flex',
        flexDirection: 'column',
        gap: 24,
      }}
    >
      {children}
    </div>
  );
}

export default function WebhookDeliveryPanel({ onSessionExpired }: Props) {
  const { cardStyle, inputRadius } = useCardStyles();
  const nav = useNavigation();
  // Below ~900px a Slack card's two columns (config + preview) stack.
  const isNarrow = useIsNarrow(BREAKPOINT.shell);

  // Per-instance row-id counter (no module global) — only used for React keys
  // within this panel instance.
  const seqRef = useRef(0);
  const nextId = useMemo(() => () => `r${seqRef.current++}`, []);
  const [destinationFilter, setDestinationFilter] = useState('');

  const {
    value: form,
    setValue: setForm,
    isDirty,
    discard,
    loading,
    loadError,
    refresh,
    applyOpen,
    applyResponse,
    applying,
    runApply: editorRunApply,
    cancelApply,
    confirmApply,
    conflictProps,
  } = useSectionEditor<AdvancedSectionWebhookBody, WebhookFormState>({
    section: 'advanced',
    dirtyKey: 'integrations/event-delivery',
    initial: EMPTY_FORM,
    onSessionExpired,
    noun: 'webhook delivery',
    pick: (body) => formFromWire(body.event_delivery, nextId),
    // Guarded runApply below blocks on validation failure, so this only runs
    // for a valid form; `{}` is the unreachable type-non-null fallback.
    toPayload: (v) => {
      const res = buildPayloadFromForm(v);
      return res.ok ? (res.body as AdvancedSectionWebhookBody) : {};
    },
    merge: webhookMergeSpec,
  });

  // Live delivery status strip (best-effort, read-only: a failure hides it).
  const outboxQuery = useEventOutboxSummary();
  const outbox = outboxQuery.data
    ? {
        pending: outboxQuery.data.counts.pending,
        failed: outboxQuery.data.counts.failed,
        state: deliveryStateOf(outboxQuery.data),
        lastError: outboxQuery.data.last_delivery_error ?? null,
      }
    : null;

  // ── Row + field mutators (edit the editor value directly) ──
  // Functional updater: a burst of edits within one tick always builds on the
  // freshest state (`setForm` from useSectionEditor supports `prev => next`),
  // never a closed-over render snapshot. `setField` accepts a flat patch OR a
  // `prev => patch` fn so row mutators can splice against the latest rows.
  const setField = (
    patch: Partial<WebhookFormState> | ((prev: WebhookFormState) => Partial<WebhookFormState>),
  ) => setForm((prev) => ({ ...prev, ...(typeof patch === 'function' ? patch(prev) : patch) }));

  // Live, non-blocking validation preview.
  // A field that is still empty is said after Apply is tried, not while the row is new.
  const [applyTried, setApplyTried] = useState(false);
  useEffect(() => {
    if (!isDirty) setApplyTried(false);
  }, [isDirty]);
  const liveErrors = useMemo(() => {
    if (!isDirty) return [];
    const res = buildPayloadFromForm(form);
    return res.ok ? [] : applyTried ? res.errors : res.errors.filter((e) => !res.unfilled.includes(e));
  }, [form, isDirty, applyTried]);

  // Field checks (validation framework): the number fields keep what was
  // typed and say what is wrong (UX harvest D9); URLs and durations say it
  // under the field (D10). The number errors never reach the form value, so
  // the bar adds them to the payload errors; URL and duration errors are
  // already among those.
  const numbers = useFieldValidation();
  const inline = useFieldValidation();
  const runApply = () => {
    setApplyTried(true);
    inline.submit();
    const numbersOk = numbers.submit();
    const res = buildPayloadFromForm(form);
    if (!res.ok || !numbersOk) return; // errors already shown via liveErrors and the fields
    editorRunApply();
  };
  const discardAll = () => {
    setApplyTried(false);
    discard();
    numbers.reset();
    inline.reset();
  };

  if (loadError) return <ErrorState error={loadError} what="the delivery settings" onRetry={refresh} />;
  if (loading)
    return (
      <PanelShell>
        <LoadingState variant="form" label="Loading delivery settings" />
      </PanelShell>
    );

  return (
    <PanelShell>
      {/* The sticky bar below carries the count and the actions. */}
      {liveErrors.length > 0 && (
        <Alert
          type="error"
          showIcon
          banner
          title={
            <span style={{ fontSize: 13 }}>
              {liveErrors.join(' · ')}
            </span>
          }
        />
      )}

      {/* UX harvest D63: the strip speaks only when there is something to act
          on (events waiting, failed or failing). It does not repeat the
          "Enable delivery" switch below. */}
      {outbox && (outbox.state === 'failing' || outbox.pending > 0 || outbox.failed > 0) && (
        <Alert
          type={outbox.state === 'failing' || outbox.failed > 0 ? 'error' : 'info'}
          showIcon
          title={
            <Space size="middle" wrap>
              {outbox.state === 'failing' && <span>Delivery is failing.</span>}
              <span>{outbox.pending} pending</span>
              <span>{outbox.failed} failed</span>
              <Button
                type="link"
                size="small"
                style={{ padding: 0 }}
                onClick={() => nav.navigate('admin/integrations/event-outbox')}
              >
                View event log →
              </Button>
            </Space>
          }
          description={
            outbox.state === 'failing' && outbox.lastError ? (
              <Text style={{ fontSize: 12 }}>Last error: {outbox.lastError}</Text>
            ) : undefined
          }
        />
      )}

      {/* ── 1. Settings of every destination ── */}
      {/* No SectionHeader here — TabHeader already titles the page "Event delivery". */}
      <div style={cardStyle}>
        <div>
          <FormField
            label={DELIVERY_LABELS.enabled}
            yamlPath="advanced.event_delivery.enabled"
            helpText={ENABLE_HELP}
          >
            <Switch checked={form.enabled} onChange={(v) => setField({ enabled: v })} />
          </FormField>

          <FormField
            label={DELIVERY_LABELS.allow_local}
            yamlPath="advanced.event_delivery.allow_local"
            helpText="Lets webhook URLs use http:// and private or loopback addresses (a receiver on this host or network). Cloud-metadata addresses stay refused. Without it, such a URL is refused when you apply."
          >
            <LabelledSwitch
              label={DELIVERY_LABELS.allow_local}
              checked={form.allow_local}
              onChange={(v) => setField({ allow_local: v })}
            />
          </FormField>
        </div>

        {/* Tuning applies to every destination. */}
        <div style={{ marginTop: 8 }}>
          <AdvancedDisclosure title="Delivery tuning" hint="Retry, retention, batching">
            <DurationField
              fv={inline}
              label={DELIVERY_LABELS.tick_interval}
              yamlPath="advanced.event_delivery.tick_interval"
              limit={LIMITS.eventTick}
              help="How often the dispatcher wakes to deliver due events."
              value={form.tick_interval}
              placeholder="10s"
              onChange={(v) => setField({ tick_interval: v })}
              inputRadius={inputRadius}
            />
            {numberField(numbers, {
              label: DELIVERY_LABELS.batch_size,
              yamlPath: 'advanced.event_delivery.batch_size',
              help: 'Most events claimed per batch, from 1 to 500. A tick claims more batches while they come back full.',
              value: form.batch_size,
              min: 1,
              max: 500,
              onChange: (n) => setField({ batch_size: n }),
            })}
            <DurationField
              fv={inline}
              label={DELIVERY_LABELS.request_timeout}
              yamlPath="advanced.event_delivery.request_timeout"
              limit={LIMITS.eventRequestTimeout}
              help="HTTP timeout of each request to a destination."
              value={form.request_timeout}
              placeholder="5s"
              onChange={(v) => setField({ request_timeout: v })}
              inputRadius={inputRadius}
            />
            {numberField(numbers, {
              label: DELIVERY_LABELS.max_attempts,
              yamlPath: 'advanced.event_delivery.max_attempts',
              help: 'Attempts before an event becomes permanently failed.',
              value: form.max_attempts,
              min: 1,
              onChange: (n) => setField({ max_attempts: n }),
            })}
            <DurationField
              fv={inline}
              label={DELIVERY_LABELS.retry_base}
              yamlPath="advanced.event_delivery.retry_base"
              limit={LIMITS.eventRetry}
              help="Initial retry delay; exponential backoff doubles it per attempt."
              value={form.retry_base}
              placeholder="5s"
              onChange={(v) => setField({ retry_base: v })}
              inputRadius={inputRadius}
            />
            <DurationField
              fv={inline}
              label={DELIVERY_LABELS.retry_max}
              yamlPath="advanced.event_delivery.retry_max"
              limit={LIMITS.eventRetry}
              help="Ceiling for the backoff delay."
              value={form.retry_max}
              placeholder="5m"
              onChange={(v) => setField({ retry_max: v })}
              inputRadius={inputRadius}
            />
            <DurationField
              fv={inline}
              label={DELIVERY_LABELS.stale_claim_after}
              yamlPath="advanced.event_delivery.stale_claim_after"
              limit={LIMITS.eventStaleClaim}
              help="In-progress claims older than this are reclaimable (crash recovery)."
              value={form.stale_claim_after}
              placeholder="60s"
              onChange={(v) => setField({ stale_claim_after: v })}
              inputRadius={inputRadius}
            />
            <DurationField
              fv={inline}
              label={DELIVERY_LABELS.delivered_retention}
              yamlPath="advanced.event_delivery.delivered_retention"
              limit={LIMITS.eventRetention}
              help={RETENTION_HELP}
              value={form.delivered_retention}
              placeholder="24h"
              onChange={(v) => setField({ delivered_retention: v })}
              inputRadius={inputRadius}
            />
            {numberField(numbers, {
              label: DELIVERY_LABELS.delivered_max_rows,
              yamlPath: 'advanced.event_delivery.delivered_max_rows',
              help: 'Cap on retained delivered rows (pending/failed never pruned by this).',
              value: form.delivered_max_rows,
              min: 0,
              onChange: (n) => setField({ delivered_max_rows: n }),
            })}
            {numberField(numbers, {
              label: DELIVERY_LABELS.prune_batch,
              yamlPath: 'advanced.event_delivery.prune_batch',
              help: 'Most rows one prune round deletes. A tick repeats the round while it deletes this many.',
              value: form.prune_batch,
              min: 0,
              onChange: (n) => setField({ prune_batch: n }),
            })}
          </AdvancedDisclosure>
        </div>
      </div>

      {/* ── 2. Destinations ── */}
      <div style={cardStyle}>
        <SectionHeader
          icon={<ApiOutlined />}
          title="Destinations"
          description={DESTINATIONS_HELP}
        />
        {form.destinations.length > 0 && <ListFilter label="Filter destinations" value={destinationFilter} onChange={setDestinationFilter} style={{ marginBottom: 12 }} />}
        <RowListEditor<DestinationRow>
          items={form.destinations}
          visible={(d) => filterDestinations([d], destinationFilter).length > 0}
          noMatchHint={
            <Text type="secondary" style={{ fontSize: 13 }}>
              No destination matches “{destinationFilter.trim()}”. Clear the filter to see every destination.
            </Text>
          }
          onChange={(destinations) => setField({ destinations })}
          newItem={() => newDestination(nextId, 'webhook', form.destinations.map((d) => d.name))}
          addLabel="Add destination"
          gap={16}
          emptyHint={
            <Text type="secondary" style={{ fontSize: 13 }}>
              No destinations. Add one to start delivering.
            </Text>
          }
          renderRow={(row, update, remove) => (
            <EventDestinationCard
              row={row}
              update={update}
              remove={remove}
              nextId={nextId}
              inline={inline}
              inputRadius={inputRadius}
              isNarrow={isNarrow}
              saved={!isDirty}
            />
          )}
        />
      </div>

      <ApplyDialog
        open={applyOpen}
        section="advanced"
        response={applyResponse as SectionApplyResponse | null}
        onApply={confirmApply}
        onCancel={cancelApply}
        loading={applying}
        {...conflictProps}
      />

      {/* Slim floating action bar — pins to the bottom of the scroll viewport,
          never displaces content above it. */}
      <StickyDirtyBar
        visible={isDirty}
        applying={applying}
        errorCount={liveErrors.length + numbers.issueCount}
        onDiscard={discardAll}
        onApply={runApply}
      />
    </PanelShell>
  );
}

function DurationField(props: {
  fv: FieldValidation;
  label: string;
  yamlPath: string;
  help: string;
  value: string;
  placeholder: string;
  limit: DurationLimit;
  onChange: (v: string) => void;
  inputRadius: React.CSSProperties;
}) {
  const field = props.fv.text(props.yamlPath, props.value, props.onChange, v.duration({ limit: props.limit }));
  return (
    <FormField
      label={props.label}
      yamlPath={props.yamlPath}
      helpText={`${props.help} Format: 30s, 5m, 24h (compound like 1h30m ok), from ${limitText(props.limit.min)} to ${limitText(props.limit.max)}.`}
      error={field.error}
    >
      <Input
        {...field.inputProps}
        placeholder={props.placeholder}
        style={{ ...props.inputRadius, fontFamily: 'var(--font-mono)', fontSize: 14, maxWidth: 200 }}
      />
    </FormField>
  );
}

/** A whole-number field: a text input that keeps what was typed ("-1",
 *  "abc") and says what is wrong, never a silent clamp (UX harvest D9).
 *  A function, not a component: it binds in the panel's render, so the
 *  dirty bar below reads the count of this render (`issueCount`). */
function numberField(fv: FieldValidation, props: {
  label: string;
  yamlPath: string;
  help: string;
  value: number;
  min: number;
  max?: number;
  onChange: (v: number) => void;
}) {
  const field = fv.number(
    props.yamlPath,
    props.value,
    (n) => props.onChange(n ?? props.min),
    v.integer({ min: props.min, max: props.max }),
  );
  return (
    <FormField key={props.yamlPath} label={props.label} yamlPath={props.yamlPath} helpText={props.help} error={field.error}>
      <Input {...field.inputProps} style={{ maxWidth: 200 }} />
    </FormField>
  );
}
