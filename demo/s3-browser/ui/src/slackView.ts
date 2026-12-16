/** What both interfaces say about a Slack destination: the setup steps and the message that lands in the channel. Pure. */

export const SLACK_APPS_URL = 'https://api.slack.com/apps?new_app=1';

export type SlackMode = 'webhook' | 'bot';

/** One setup step. `body` marks **bold** and `code`; `copy` lists values to paste into Slack. */
export interface GuideStep {
  title: string;
  body?: string;
  copy?: string[];
  note?: string;
  /** The step that opens the Slack app builder. */
  opensBuilder?: boolean;
}

export const SLACK_GUIDE_INTRO = 'One-time, about 2 minutes. There is no OAuth callback: you create the app in Slack and paste a credential back here. Nothing needs to reach this proxy.';

export const SLACK_GUIDE: Record<SlackMode, GuideStep[]> = {
  webhook: [
    {
      title: 'Create a Slack app',
      body: 'Go to the Slack app builder and click **Create New App → From scratch**. Name it (for example “DeltaGlider”) and pick your workspace.',
      opensBuilder: true,
    },
    { title: 'Enable Incoming Webhooks', body: 'In the left sidebar open **Incoming Webhooks** and set **Activate Incoming Webhooks** to On.' },
    {
      title: 'Add a webhook to a channel',
      body: 'Click **Add New Webhook to Workspace**, choose the channel to post to, and click **Allow**. Slack creates a webhook URL that is bound to that one channel.',
    },
    {
      title: 'Copy the webhook URL and paste it here',
      body: 'Copy the generated `https://hooks.slack.com/services/…` URL and paste it into the **Incoming Webhook URL** field. That channel now gets your events.',
    },
  ],
  bot: [
    {
      title: 'Create a Slack app',
      body: 'Open the Slack app builder, click **Create New App → From scratch**, name it, and pick your workspace.',
      opensBuilder: true,
    },
    {
      title: 'Add bot token scopes',
      body: 'Open **OAuth & Permissions**. Under **Bot Token Scopes**, add these two scopes.',
      copy: ['chat:write', 'chat:write.public'],
      note: '`chat:write.public` lets the bot post to any public channel without an invitation.',
    },
    { title: 'Install to your workspace', body: 'Scroll up, click **Install to Workspace**, and then click **Allow**.' },
    {
      title: 'Copy the bot token and paste it here',
      body: 'After the install, copy the **Bot User OAuth Token** (it starts with `xoxb-`) and paste it into the **Bot Token** field. Then set the **Channel**: a channel id such as `C0123ABC` or a name such as `#deploys`.',
    },
    {
      title: 'Invite the bot (private channels only)',
      body: 'Public channels work at once through `chat:write.public`. For a **private** channel, type `/invite @YourApp` in that channel one time.',
    },
  ],
};

/** A text with **bold** and `code` marks, split into runs. */
export function richParts(text: string): Array<{ kind: 'text' | 'bold' | 'code'; text: string }> {
  return text
    .split(/(\*\*[^*]+\*\*|`[^`]+`)/)
    .filter((s) => s !== '')
    .map((s) => (s.startsWith('**') ? { kind: 'bold' as const, text: s.slice(2, -2) } : s.startsWith('`') ? { kind: 'code' as const, text: s.slice(1, -1) } : { kind: 'text' as const, text: s }));
}

/** A channel as Slack shows it: `#name` or an id. */
export function channelLabel(channel: string): string {
  const t = channel.trim();
  if (!t) return '';
  return t.startsWith('#') || t.startsWith('C') ? t : `#${t}`;
}

const VERBS: Record<string, string> = {
  ObjectDeleted: 'Deleted',
  ObjectCopied: 'Copied',
  ReplicationObjectCopied: 'Copied',
  LifecycleExpired: 'Expired',
  LifecycleTransitioned: 'Transitioned',
};

export interface SlackPreview {
  appName: string;
  verb: string;
  posts: string;
  bucket: string;
  key: string;
  detail: string;
}

/** The sample message of a Slack destination, from its settings. */
export function slackPreview(s: { connect: SlackMode; username: string; channel: string; events: readonly string[]; bucket: string; prefix: string }): SlackPreview {
  return {
    appName: s.connect === 'webhook' && s.username.trim() ? s.username.trim() : 'DeltaGlider',
    verb: VERBS[s.events[0] ?? 'ObjectCreated'] ?? 'New object',
    posts: s.connect === 'webhook' ? 'webhook channel' : channelLabel(s.channel) || '#your-channel',
    bucket: s.bucket.trim() || 'releases',
    key: `${s.prefix}firmware/fw-2.4.1.tar`,
    detail: '2.4 MiB · application/gzip',
  };
}
