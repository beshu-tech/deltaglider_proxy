// One label per config field, as its page shows it. Pages and merge lines read these maps; nothing derives a label from a key name.
import type { LifecycleConfig, LifecycleRuleConfig, ReplicationConfig, ReplicationRuleConfig } from './adminApi';
import type { AdvancedSectionBody } from './components/advancedPanels';
import type { BucketPolicyRow } from './components/bucketPolicyPayload';
import type { DestinationRow, WebhookFormState } from './components/webhookDeliveryPayload';

export type FieldLabels = Readonly<Record<string, string>>;

/** The title of every page that edits a section, as the sidebar and the page header show it; a conflict line starts with it. */
export const PAGE_TITLES = {
  credentials: 'Credentials & mode',
  admission: 'Request rules',
  buckets: 'Buckets',
  replication: 'Replication',
  lifecycle: 'Lifecycle',
  delivery: 'Event delivery',
  system: 'System',
} as const;
export type PageTitle = (typeof PAGE_TITLES)[keyof typeof PAGE_TITLES];

/** The label of a field in `labels`; a field without one shows its raw name, so the gap is visible. */
export function labelsOf(labels: FieldLabels): (field: string) => string {
  return (field) => labels[field] ?? field;
}

/** An auth provider's fields; a sub-field of `extra_config` is `extra_config.<key>`. Edit Provider merge lines and the one-click write lines read it. */
export const PROVIDER_LABELS: FieldLabels = {
  display_name: 'Display name',
  issuer_url: 'Issuer URL',
  client_id: 'Client ID',
  client_secret: 'Client secret',
  scopes: 'Scopes',
  extra_config: 'Network setting',
  'extra_config.allow_local': 'Allow http:// and private addresses',
  'extra_config.ca_cert_path': 'CA certificate file',
};

/** System page (`advanced`). */
export const SYSTEM_LABELS = {
  listen_addr: 'Listen address',
  cache_size_mb: 'Reference cache size (MiB)',
  metadata_cache_mb: 'Metadata cache size (MiB)',
  codec_concurrency: 'Codec concurrency',
  blocking_threads: 'Tokio blocking threads',
  log_level: 'Log level',
  config_sync_bucket: 'Sync bucket',
  max_delta_ratio: 'Delta compression default',
  max_object_size: 'Largest file',
  tls: 'TLS',
} as const satisfies Record<keyof AdvancedSectionBody, string>;

/** The sub-fields of `tls`, as the System card shows them. */
export const TLS_LABELS = { enabled: 'Enable TLS', cert_path: 'Certificate path', key_path: 'Private key path' } as const;

/** Credentials page (`access`). */
export const ACCESS_LABELS = {
  iam_mode: 'IAM mode',
  authentication: 'S3 authentication mode',
  access_key_id: 'Access key ID',
  secret_access_key: 'Secret access key',
} as const;

/** Event delivery page: the settings of every destination. */
export const DELIVERY_LABELS = {
  enabled: 'Enable delivery',
  allow_local: 'Allow local receivers',
  tick_interval: 'Tick interval',
  batch_size: 'Batch size',
  request_timeout: 'Request timeout',
  max_attempts: 'Max attempts',
  retry_base: 'Retry base',
  retry_max: 'Retry max',
  stale_claim_after: 'Stale claim after',
  delivered_retention: 'Delivered retention',
  delivered_max_rows: 'Delivered max rows',
  prune_batch: 'Prune batch',
} as const satisfies Record<Exclude<keyof WebhookFormState, 'destinations'>, string>;

/** Event delivery page: one destination. */
export const DESTINATION_LABELS = {
  name: 'Name',
  origName: 'Name',
  type: 'Type',
  enabled: 'Enabled',
  url: 'URL',
  origUrl: 'URL',
  urlMasked: 'URL',
  headerRows: 'Headers',
  slackConnect: 'How to connect',
  channel: 'Channel',
  botToken: 'Bot token',
  botTokenMasked: 'Bot token',
  username: 'Sender name',
  iconEmoji: 'Icon emoji',
  events: 'Which events',
  bucket: 'Bucket',
  prefix: 'Prefix',
  include: 'Include',
  exclude: 'Exclude',
  id: 'Destination',
} as const satisfies Record<keyof DestinationRow, string>;

/** The URL of a Slack destination is an Incoming Webhook URL. */
export const SLACK_URL_LABEL = 'Incoming Webhook URL';

/** Replication page: the settings above the rules. */
export const REPLICATION_LABELS = {
  enabled: 'Run replication rules',
  tick_interval: 'Check for due rules every',
  lease_ttl: 'Lease time',
  heartbeat_interval: 'Heartbeat interval',
  max_failures_retained: 'Failures kept',
} as const satisfies Record<Exclude<keyof ReplicationConfig, 'rules'>, string>;

/** Replication page: one rule. */
export const REPLICATION_RULE_LABELS = {
  name: 'Rule name',
  enabled: 'Enabled',
  source: 'Source',
  destination: 'Destination',
  interval: 'Interval',
  batch_size: 'Batch size',
  replicate_deletes: 'Delete replication',
  conflict: 'Conflict policy',
  include_globs: 'Include',
  exclude_globs: 'Exclude',
} as const satisfies Record<keyof ReplicationRuleConfig, string>;

/** Lifecycle page: the settings above the rules. */
export const LIFECYCLE_LABELS = {
  enabled: 'Run lifecycle rules on schedule',
  tick_interval: 'Run each lifecycle rule every',
  max_failures_retained: 'Failures kept',
} as const satisfies Record<Exclude<keyof LifecycleConfig, 'rules'>, string>;

/** Lifecycle page: one rule. The Scope field holds the bucket and the prefix. */
export const LIFECYCLE_RULE_LABELS = {
  name: 'Rule name',
  enabled: 'Enabled',
  bucket: 'Scope (bucket)',
  prefix: 'Scope (prefix)',
  action: 'Action',
  expire_after: 'Expire after',
  include_globs: 'Include',
  exclude_globs: 'Exclude',
  batch_size: 'Batch size',
} as const satisfies Record<keyof LifecycleRuleConfig, string>;

/** Request rules page. */
export const ADMISSION_LABELS = { name: 'Name', match: 'When a request matches', action: 'Action' } as const;

/** The parts of an object value (a match, an action, a bucket and prefix, TLS) as the editors name them; a conflict line reads this map for every section. */
export const NESTED_LABELS: FieldLabels = {
  ...TLS_LABELS,
  bucket: 'Bucket',
  prefix: 'Prefix',
  destination: 'Destination',
  type: 'Type',
  status: 'Status code',
  message: 'Response message',
  method: 'HTTP methods',
  source_ip_list: 'Source IPs',
  path_glob: 'Object key pattern',
  authenticated: 'Signed request',
  delete_source_after_success: 'Delete the source after success',
  count: 'Newest to keep',
  qualify: 'Only when',
  min_size_bytes: 'Minimum size (bytes)',
  min_age: 'Minimum age',
  protect_younger_than: 'Protect younger than',
  mode: 'Mode',
  key_id: 'Key ID',
  name: 'Name',
};

/** Buckets page. */
export const BUCKET_LABELS = {
  name: 'Name',
  compression: 'Compression',
  max_delta_ratio: 'Max delta ratio',
  delta_add: 'File types tried as deltas',
  delta_remove: 'File types stored whole',
  backend: 'Backend',
  alias: 'Alias',
  publicMode: 'Public access',
  public_prefixes: 'Public prefixes',
  quota_bytes: 'Quota',
  replication_target_only: 'Replication target only',
  encryption: 'Encryption',
  unmodeled: 'Other settings',
} as const satisfies Record<Exclude<keyof BucketPolicyRow, '_id'>, string>;
