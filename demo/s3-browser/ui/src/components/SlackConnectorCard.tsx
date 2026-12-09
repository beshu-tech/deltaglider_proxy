/**
 * SlackConnectorCard — the Slack part of one `type: slack` event destination.
 *
 * Renders inside the destination editor and edits the SAME row of the
 * `useSectionEditor` value through `update` (no parallel state). Two ways to
 * post: an Incoming Webhook URL (one channel), or a bot token and a channel
 * (`chat.postMessage`). Both secrets use `MaskedSecretInput` in sentinel mode.
 * Which events and objects the destination gets is the destination's own
 * selector, not part of this card.
 *
 * No tooltips/popovers (globally disabled in this layout) — native `title=`.
 */
import { useState } from 'react';
import { Button, Input, Radio } from 'antd';
import { InfoCircleOutlined, QuestionCircleOutlined, SlackOutlined } from '@ant-design/icons';
import { useColors } from '../ThemeContext';
import FormField from './FormField';
import { SlackSetupGuideDrawer } from './SlackSetupGuide';
import { SPACE } from './shared-styles';
import MaskedSecretInput from './MaskedSecretInput';
import type { DestinationRow, SlackConnect } from './webhookDeliveryPayload';

type SlackMode = SlackConnect;

interface Props {
  row: DestinationRow;
  update: (patch: Partial<DestinationRow>) => void;
  /** The YAML path of this destination, e.g. `advanced.event_delivery.destinations[ops]`. */
  yamlBase: string;
  inputRadius: React.CSSProperties;
  /** Below ~900px the two-column form/preview split collapses to one column. */
  isNarrow: boolean;
}

export default function SlackConnectorCard({ row, update, yamlBase, inputRadius, isNarrow }: Props) {
  const colors = useColors();
  const [guideOpen, setGuideOpen] = useState(false);
  const mode = row.slackConnect;
  const setMode = (next: SlackMode) => {
    if (next === mode) return;
    // A masked secret of the other mode stays: it is sent only in its own mode.
    update({ slackConnect: next });
  };

  const formColumn = (
    <div style={{ minWidth: 0 }}>
      <div style={{ display: 'flex', alignItems: 'center', gap: 8, fontSize: 13, color: colors.TEXT_MUTED }}>
        <InfoCircleOutlined style={{ color: colors.ACCENT_BLUE, fontSize: 14 }} />
        <span title="Delivery is outbound HTTPS only — Slack never needs to reach back to this proxy, so it works on private/internal instances.">
          No OAuth — just paste a credential. Works on private / internal instances.
        </span>
      </div>

      <div style={{ marginTop: 16 }}>
        <FormField
          label="How to connect"
          helpText="An Incoming Webhook posts to the one channel that Slack bound it to. A bot token posts to the channel you name."
        >
          <Radio.Group
            value={mode}
            onChange={(e) => setMode(e.target.value as SlackMode)}
            style={{ display: 'flex', gap: 0 }}
          >
            <Radio.Button value="webhook" style={{ fontSize: 14 }} title="Post via a hooks.slack.com Incoming Webhook URL">
              Incoming Webhook
            </Radio.Button>
            <Radio.Button value="bot" style={{ fontSize: 14 }} title="Post via the Slack Web API with a bot token">
              Bot token
            </Radio.Button>
          </Radio.Group>
        </FormField>
      </div>

      {mode === 'webhook' ? (
        <div style={{ marginTop: 8 }}>
          <FormField
            label="Incoming Webhook URL"
            yamlPath={`${yamlBase}.url`}
            helpText="The hooks.slack.com/services/… URL that Slack generated. It is a secret: it is stored masked, and a masked value stays as it is."
          >
            <MaskedSecretInput
              mode="sentinel"
              value={row.url}
              masked={row.urlMasked}
              onChange={(url) => update({ url, urlMasked: false })}
              placeholder={row.urlMasked ? undefined : 'https://hooks.slack.com/services/T000/B000/xxxx'}
              style={{ ...inputRadius, fontSize: 14 }}
            />
          </FormField>
          <FormField
            label="Sender name (optional)"
            yamlPath={`${yamlBase}.username`}
            helpText="Overrides the display name the message posts as."
          >
            <Input
              value={row.username}
              onChange={(e) => update({ username: e.target.value })}
              placeholder="DeltaGlider"
              style={{ ...inputRadius, fontSize: 14, maxWidth: 360 }}
            />
          </FormField>
          <FormField
            label="Icon emoji (optional)"
            yamlPath={`${yamlBase}.icon_emoji`}
            helpText="A Slack emoji shortcode used as the avatar, e.g. :package:."
          >
            <Input
              value={row.iconEmoji}
              onChange={(e) => update({ iconEmoji: e.target.value })}
              placeholder=":package:"
              style={{ ...inputRadius, fontFamily: 'var(--font-mono)', fontSize: 14, maxWidth: 280 }}
            />
          </FormField>
        </div>
      ) : (
        <div style={{ marginTop: 8 }}>
          <FormField
            label="Bot token"
            yamlPath={`${yamlBase}.bot_token`}
            helpText="The xoxb-… token from OAuth & Permissions (scopes chat:write and chat:write.public). Stored masked; leave it untouched to keep the current one."
          >
            <MaskedSecretInput
              mode="sentinel"
              value={row.botToken}
              masked={row.botTokenMasked}
              onChange={(botToken) => update({ botToken, botTokenMasked: false })}
              placeholder={row.botTokenMasked ? undefined : 'xoxb-…'}
              style={{ ...inputRadius, fontSize: 14, maxWidth: 480 }}
            />
          </FormField>
          <FormField
            label="Channel"
            yamlPath={`${yamlBase}.channel`}
            helpText="Channel id (like C0123ABC) or #name. To post to more channels, add a destination for each."
          >
            <Input
              value={row.channel}
              onChange={(e) => update({ channel: e.target.value })}
              placeholder="#deploys or C0123ABC"
              style={{ ...inputRadius, fontFamily: 'var(--font-mono)', fontSize: 14, maxWidth: 360 }}
            />
          </FormField>
        </div>
      )}
    </div>
  );

  const sample = { bucket: row.bucket.trim() || 'releases', key: `${row.prefix}firmware/fw-2.4.1.tar` };
  const channel = mode === 'webhook' ? 'webhook channel' : fmtChannel(row.channel) || '#your-channel';
  const sideColumn = (
    <div
      style={{
        display: 'flex',
        flexDirection: 'column',
        gap: 16,
        position: isNarrow ? 'static' : 'sticky',
        top: 16,
        alignSelf: 'flex-start',
      }}
    >
      <SetupHelpCard mode={mode} colors={colors} onOpen={() => setGuideOpen(true)} />
      <div
        style={{
          border: `1px solid ${colors.BORDER}`,
          borderRadius: 12,
          background: colors.BG_ELEVATED,
          padding: 16,
        }}
      >
        <div style={{ fontSize: 13, fontWeight: 600, color: colors.TEXT_SECONDARY, marginBottom: 12 }}>
          Live preview: what lands in the channel
        </div>
        <SlackMessagePreview
          row={row}
          colors={colors}
          sampleBucket={sample.bucket}
          sampleKey={sample.key}
          channels={[channel]}
        />
      </div>
    </div>
  );

  return (
    <>
      <div
        style={{
          display: 'grid',
          gridTemplateColumns: isNarrow ? '1fr' : 'minmax(0, 1fr) minmax(340px, 400px)',
          gap: isNarrow ? SPACE.lg : SPACE.xl,
          alignItems: 'start',
        }}
      >
        {formColumn}
        {sideColumn}
      </div>
      <SlackSetupGuideDrawer open={guideOpen} mode={mode} onClose={() => setGuideOpen(false)} />
    </>
  );
}

// ─────────────────────────────────────────────────────────────────────────
// Setup-help entry — replaces the inline guide. A calm card with a one-liner
// and a button that opens the roomy step-by-step guide in a drawer.
// ─────────────────────────────────────────────────────────────────────────

function SetupHelpCard({
  mode,
  colors,
  onOpen,
}: {
  mode: SlackMode;
  colors: ReturnType<typeof useColors>;
  onOpen: () => void;
}) {
  return (
    <div
      style={{
        border: `1px solid ${colors.BORDER}`,
        borderRadius: 12,
        background: colors.BG_ELEVATED,
        padding: 16,
      }}
    >
      <div style={{ display: 'flex', alignItems: 'center', gap: 8, marginBottom: 8 }}>
        <SlackOutlined style={{ color: '#611f69', fontSize: 18 }} />
        <span style={{ fontSize: 14, fontWeight: 600, color: colors.TEXT_PRIMARY }}>
          Need a Slack app?
        </span>
      </div>
      <div style={{ fontSize: 13, color: colors.TEXT_MUTED, lineHeight: 1.6, marginBottom: 12 }}>
        One-time setup, ~2 minutes. We&apos;ll walk you through creating the app and grabbing the{' '}
        {mode === 'webhook' ? 'webhook URL' : 'bot token'} — with screenshots.
      </div>
      <Button icon={<QuestionCircleOutlined />} onClick={onOpen} block>
        Set up a Slack app
      </Button>
    </div>
  );
}

/** Display a channel as `#name` / `C0123…` (prefix-aware), like Slack shows it. */
function fmtChannel(c: string): string {
  const t = c.trim();
  if (!t) return '';
  return t.startsWith('#') || t.startsWith('C') ? t : `#${t}`;
}

// ─────────────────────────────────────────────────────────────────────────
// Live faux-Slack preview — rendered purely client-side from current settings.
// ─────────────────────────────────────────────────────────────────────────

function SlackMessagePreview({
  row,
  colors,
  sampleBucket,
  sampleKey,
  channels,
}: {
  row: DestinationRow;
  colors: ReturnType<typeof useColors>;
  sampleBucket: string;
  sampleKey: string;
  /** Resolved channel label(s) for the sample. Empty = posts nowhere. */
  channels: string[];
}) {
  // Slack's surfaces are always light; render a fixed light card so the preview
  // reads as "this is what Slack shows", independent of the admin theme.
  const appName =
    row.slackConnect === 'webhook' && row.username.trim() ? row.username.trim() : 'DeltaGlider';
  const kind = row.events[0] ?? 'ObjectCreated';
  const channelLabel =
    channels.length === 0 ? '(not posted)' : channels.join(', ');

  const verb =
    kind === 'ObjectDeleted'
      ? 'Deleted'
      : kind === 'ObjectCopied' || kind === 'ReplicationObjectCopied'
        ? 'Copied'
        : kind === 'LifecycleExpired'
          ? 'Expired'
          : kind === 'LifecycleTransitioned'
            ? 'Transitioned'
            : 'New object';

  return (
    <div
      style={{
        background: '#ffffff',
        border: `1px solid ${colors.BORDER}`,
        borderRadius: 10,
        padding: 12,
        display: 'flex',
        gap: 12,
        fontFamily:
          'Slack-Lato, -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif',
        color: '#1d1c1d',
        boxShadow: '0 1px 2px rgba(0,0,0,0.06)',
      }}
    >
      {/* Avatar */}
      <div
        style={{
          width: 36,
          height: 36,
          borderRadius: 8,
          background: '#4a154b',
          color: '#fff',
          display: 'flex',
          alignItems: 'center',
          justifyContent: 'center',
          fontSize: 18,
          flexShrink: 0,
        }}
        aria-hidden="true"
      >
        📦
      </div>
      <div style={{ minWidth: 0, flex: 1 }}>
        <div style={{ display: 'flex', alignItems: 'center', gap: 8, marginBottom: 2 }}>
          <span style={{ fontWeight: 700, fontSize: 13 }}>{appName}</span>
          <span
            style={{
              fontSize: 10,
              background: '#e8e8e8',
              color: '#616061',
              borderRadius: 3,
              padding: '0 4px',
              fontWeight: 700,
            }}
          >
            APP
          </span>
          <span style={{ fontSize: 11, color: '#616061' }}>just now</span>
        </div>
        <div style={{ fontSize: 13, lineHeight: 1.45 }}>
          <div style={{ fontWeight: 700, marginBottom: 2 }}>
            📦 {verb} in <span style={{ color: '#1264a3' }}>{channelLabel}</span>
          </div>
          <div>
            <span style={{ fontWeight: 700 }}>{sampleBucket}</span>{' '}
            <code
              style={{
                background: '#f6f6f6',
                border: '1px solid #e0e0e0',
                borderRadius: 3,
                padding: '0 4px',
                fontSize: 12,
                color: '#c0392b',
              }}
            >
              {sampleKey}
            </code>
          </div>
          <div style={{ color: '#616061', fontSize: 12, marginTop: 2 }}>2.4 MiB · application/gzip</div>
        </div>
      </div>
    </div>
  );
}
