// SPDX-License-Identifier: BUSL-1.1
/**
 * One entry of `advanced.event_delivery.destinations`: its name and type, the
 * receiver (a webhook URL with headers, or the Slack card), the event kinds it
 * gets and the objects it gets (the shared selector with the server preview).
 * Edits the row of the panel's `useSectionEditor` value through `update`.
 */
import { useState } from 'react';
import { Button, Checkbox, Input, Radio, Space, Typography } from 'antd';
import { message } from '../toast';
import { DeleteOutlined } from '@ant-design/icons';
import { testEventDestination } from '../adminApi';
import { DESTINATION_LABELS } from '../fieldLabels';
import { plainError } from '../plainError';
import { useColors } from '../ThemeContext';
import FormField from './FormField';
import RowListEditor from './RowListEditor';
import MaskedSecretInput from './MaskedSecretInput';
import RuleFilterFields from './RuleFilterFields';
import SlackConnectorCard from './SlackConnectorCard';
import { v, type FieldValidation } from '../validation';
import {
  EVENT_KINDS,
  changeType,
  type DestinationRow,
  type DestinationType,
  type WebhookHeaderRow,
} from './webhookDeliveryPayload';
import IconButton from './IconButton';
import LabelledSwitch from './LabelledSwitch';

const { Text } = Typography;

interface Props {
  row: DestinationRow;
  update: (patch: Partial<DestinationRow>) => void;
  remove: () => void;
  nextId: () => string;
  inline: FieldValidation;
  inputRadius: React.CSSProperties;
  isNarrow: boolean;
  /** The form equals the saved settings: a test posts with the saved ones. */
  saved: boolean;
}

export default function EventDestinationCard({ row, update, remove, nextId, inline, inputRadius, isNarrow, saved }: Props) {
  const colors = useColors();
  const [testing, setTesting] = useState(false);
  const sendTest = async () => {
    setTesting(true);
    try {
      const answer = await testEventDestination(row.name);
      if (answer.ok) message.success(`${row.name} took the test event`);
      else message.error(`${row.name} did not take the test event: ${answer.error ?? 'no reason given'}`, 10);
    } catch (e) {
      message.error(plainError(e, 'The proxy could not send the test event. Try again.').text);
    } finally {
      setTesting(false);
    }
  };
  const yamlBase = `advanced.event_delivery.destinations[${row.name.trim() || '?'}]`;
  // A stored URL is the sentinel: the field shows it empty and the server checks it.
  const url = inline.text(`url:${row.id}`, row.urlMasked ? '' : row.url, (next) => update({ url: next, urlMasked: false }), row.urlMasked ? () => null : v.url());

  const toggleKind = (kind: string, on: boolean) => {
    const set = new Set(row.events);
    if (on) set.add(kind);
    else set.delete(kind);
    update({ events: EVENT_KINDS.filter((k) => set.has(k)) });
  };

  return (
    <section
      aria-label={`Destination ${row.name}`}
      style={{ border: `1px solid ${colors.BORDER}`, borderRadius: 10, padding: 16, background: colors.BG_CARD }}
    >
      <div style={{ display: 'flex', alignItems: 'flex-end', gap: 12, flexWrap: 'wrap' }}>
        <FormField
          label={DESTINATION_LABELS.name}
          yamlPath={`${yamlBase}.name`}
          helpText="Unique; letters, digits, '.', '_' and '-'. The delivery log knows the destination by this name, so a rename makes it a new receiver."
        >
          <Input
            aria-label="Destination name"
            value={row.name}
            onChange={(e) => update({ name: e.target.value })}
            style={{ ...inputRadius, fontFamily: 'var(--font-mono)', fontSize: 14, maxWidth: 280 }}
          />
        </FormField>
        <FormField label={DESTINATION_LABELS.type} yamlPath={`${yamlBase}.type`} helpText="Webhook posts the deltaglider.event.v2 JSON envelope. Slack posts a chat message.">
          <Radio.Group
            aria-label="Destination type"
            value={row.type}
            onChange={(e) => update(changeType(row, e.target.value as DestinationType))}
            style={{ display: 'flex', gap: 0 }}
          >
            <Radio.Button value="webhook" style={{ fontSize: 13 }}>Webhook</Radio.Button>
            <Radio.Button value="slack" style={{ fontSize: 13 }}>Slack</Radio.Button>
          </Radio.Group>
        </FormField>
        <FormField
          label={DESTINATION_LABELS.enabled}
          yamlPath={`${yamlBase}.enabled`}
          helpText="Off: no event goes to this destination, and none is kept for it. A test event still goes to it."
        >
          <LabelledSwitch label="Destination enabled" checked={row.enabled} onChange={(enabled) => update({ enabled })} />
        </FormField>
        <Button
          onClick={() => void sendTest()}
          loading={testing}
          disabled={!saved}
          title={saved ? 'Posts one test event with the saved settings' : 'Apply your edits first: the test uses the saved settings'}
          style={{ marginLeft: 'auto' }}
        >
          Send test event
        </Button>
        <IconButton icon={<DeleteOutlined />} onClick={remove} label="Remove destination" />
      </div>

      {row.type === 'webhook' ? (
        <>
          <FormField
            label={DESTINATION_LABELS.url}
            yamlPath={`${yamlBase}.url`}
            helpText="The HTTPS URL that receives the payload. A URL on http:// or on a private or loopback address needs Allow local receivers. It is a secret: it is stored masked, and a masked value stays as it is."
            error={url.error}
          >
            <MaskedSecretInput
              mode="sentinel"
              reveal
              aria-label="Endpoint URL"
              value={row.url}
              masked={row.urlMasked}
              onChange={(next) => update({ url: next, urlMasked: false })}
              onBlur={url.inputProps.onBlur}
              placeholder={row.urlMasked ? undefined : 'https://hooks.example.com/deltaglider'}
              style={{ ...inputRadius, fontFamily: 'var(--font-mono)', fontSize: 14 }}
            />
          </FormField>
          <FormField
            label={DESTINATION_LABELS.headerRows}
            yamlPath={`${yamlBase}.headers`}
            helpText="Static headers of every request, for example an Authorization bearer token. Values are stored masked; leave a masked value untouched to keep it."
          >
            <RowListEditor<WebhookHeaderRow>
              items={row.headerRows}
              onChange={(headerRows) => update({ headerRows })}
              newItem={() => ({ id: nextId(), name: '', value: '', origName: '', masked: false })}
              addLabel="Add header"
              emptyHint={<Text type="secondary" style={{ fontSize: 13 }}>No headers.</Text>}
              renderRow={(h, updateHeader, removeHeader) => (
                <Space.Compact style={{ width: '100%' }}>
                  <Input
                    aria-label="Header name"
                    value={h.name}
                    onChange={(e) => updateHeader({ name: e.target.value })}
                    placeholder="Authorization"
                    style={{ ...inputRadius, fontFamily: 'var(--font-mono)', fontSize: 14, width: '40%' }}
                  />
                  <MaskedSecretInput
                    aria-label="Header value"
                    mode="sentinel"
                    reveal
                    value={h.value}
                    masked={h.masked}
                    onChange={(value) => updateHeader({ value, masked: false })}
                    style={{ ...inputRadius, fontSize: 14, flex: 1 }}
                  />
                  <IconButton icon={<DeleteOutlined />} onClick={removeHeader} label="Remove header" />
                </Space.Compact>
              )}
            />
          </FormField>
        </>
      ) : (
        <div style={{ marginTop: 8 }}>
          <SlackConnectorCard row={row} update={update} yamlBase={yamlBase} inputRadius={inputRadius} isNarrow={isNarrow} />
        </div>
      )}

      <FormField
        label={DESTINATION_LABELS.events}
        yamlPath={`${yamlBase}.events`}
        helpText="The event kinds that this destination gets. With none checked, it gets every kind."
      >
        <Space wrap size={[16, 6]}>
          {EVENT_KINDS.map((kind) => (
            <Checkbox key={kind} checked={row.events.includes(kind)} onChange={(e) => toggleKind(kind, e.target.checked)}>
              <span style={{ fontFamily: 'var(--font-mono)', fontSize: 13 }}>{kind}</span>
            </Checkbox>
          ))}
        </Space>
      </FormField>

      <div style={{ display: 'flex', gap: 16, flexWrap: 'wrap' }}>
        <FormField label={DESTINATION_LABELS.bucket} yamlPath={`${yamlBase}.select.bucket`} helpText="Only this bucket. Empty = every bucket.">
          <Input
            aria-label="Bucket"
            value={row.bucket}
            onChange={(e) => update({ bucket: e.target.value })}
            placeholder="every bucket"
            style={{ ...inputRadius, fontFamily: 'var(--font-mono)', fontSize: 14, maxWidth: 280 }}
          />
        </FormField>
        <FormField label={DESTINATION_LABELS.prefix} yamlPath={`${yamlBase}.select.prefix`} helpText="Only keys that start with this text. Empty = every key.">
          <Input
            aria-label="Prefix"
            value={row.prefix}
            onChange={(e) => update({ prefix: e.target.value })}
            placeholder="builds/"
            style={{ ...inputRadius, fontFamily: 'var(--font-mono)', fontSize: 14, maxWidth: 280 }}
          />
        </FormField>
      </div>
      <RuleFilterFields
        bucket={row.bucket.trim()}
        prefix={row.prefix}
        include={row.include}
        exclude={row.exclude}
        onChange={(p) =>
          update({
            ...(p.include_globs ? { include: p.include_globs } : {}),
            ...(p.exclude_globs ? { exclude: p.exclude_globs } : {}),
          })
        }
        yamlBase={`${yamlBase}.select`}
        globFields={{ include: 'include', exclude: 'exclude' }}
        verb="are sent"
        excludeHelp="One glob per line. A key that matches one is never sent, even when an include matches it."
        inputRadius={inputRadius as { borderRadius: number }}
      />
    </section>
  );
}
