/**
 * Advanced sub-section panels (Wave 7 of the admin UI revamp).
 *
 * Five lightweight panels, one per sub-path under
 * the System page (stacked cards). Each edits a single scope of
 * `advanced.*` fields through the Wave 1 section API (`/api/admin/
 * config/section/advanced`), except Limits which is a read-only
 * env-var status page.
 *
 * | Panel               | Fields                                      | Hot-reload? |
 * |---------------------|---------------------------------------------|-------------|
 * | ListenerTlsPanel    | listen_addr, tls { enabled, cert, key }     | Restart     |
 * | CachesPanel         | cache_size_mb, metadata_cache_mb,           | Mixed       |
 * |                     | codec_concurrency, blocking_threads         |             |
 * | LimitsPanel         | request_timeout_secs, max_concurrent,       | Env-var     |
 * |                     | max_multipart_uploads                       |  (restart)  |
 * | LoggingPanel        | log_level (EnvFilter)                       | Hot         |
 * | ConfigDbSyncPanel   | config_sync_bucket                          | Restart     |
 *
 * Restart-required fields get a compact amber chip next to the
 * input's label. The actual "applied but needs restart" surfaces
 * through the `requires_restart` flag on the section PUT response —
 * ApplyDialog renders it as a blue banner.
 */
import { useEffect, useMemo, useRef, useState } from 'react';
import { flatSpec } from '../draftMerge';
import { PAGE_TITLES, SYSTEM_LABELS, TLS_LABELS } from '../fieldLabels';
import { Input, Radio, Switch } from 'antd';
import {
  CloudServerOutlined,
  DatabaseOutlined,
  CloudOutlined,
  ControlOutlined,
  SyncOutlined,
} from '@ant-design/icons';
import { useAdminConfig, useEnvOverride } from '../queries/config';
import { useSyncStatus } from '../queries/syncStatus';
import { syncProblem, syncProblemTitle } from '../syncStatus';
import { Alert } from './Alert';
import { useColors } from '../ThemeContext';
import { SPACE, TYPE, useCardStyles } from './shared-styles';
import { useSectionEditor } from '../useSectionEditor';
import type { UseSectionEditorResult } from '../useSectionEditor';
import { undefinedToNullSubset } from './advancedPayload';
import SectionHeader from './SectionHeader';
import { useFieldValidation, v, type FieldValidation } from '../validation';
import FormField, { ReadOnlyValue } from './FormField';
import ApplyDialog from './ApplyDialog';
import StickyDirtyBar from './StickyDirtyBar';
import { ErrorState, LoadingState } from './StatePlaceholders';
import { CUSTOM_LOG_LEVEL, LOG_LEVEL_PRESETS, logLevelRadio } from './admin/logLevelPresets';
import { cssVar, tint } from '../themeVars';
import { sizeWords } from '../storageStatusView';
import { limitSizeError } from '../limitSize';
import { derivedLimitRows } from '../derivedLimits';
import { envOverrideHelp, envOverrideSource } from '../envOverrides';
import { REQUEST_TIMEOUT_HELP } from '../next/systemView';
import LabelledSwitch from './LabelledSwitch';


// ───────────────────────────────────────────────────────────
// Shared primitives
// ───────────────────────────────────────────────────────────

interface PanelProps {
  onSessionExpired?: () => void;
}

// ───────────────────────────────────────────────────────────
// Per-panel initial value objects — hoisted to module scope so
// they get allocated once, not once per panel render. Each panel
// passes its INITIAL into `useAdvancedSubset(initial, ...)` →
// `useDirtySection(section, initial)` → `useState(initial)`.
// useState only honors the first value, so a fresh literal each
// render was silently discarded, but it was misleading (suggested
// state depended on `initial` while actually being frozen at
// mount). It also needlessly allocated 4 small objects per render
// across the 4 panels that use this pattern.
// ───────────────────────────────────────────────────────────

const LISTENER_INITIAL: Pick<AdvancedSectionBody, 'listen_addr' | 'tls'> = {
  listen_addr: undefined,
  tls: undefined,
};

const CACHES_INITIAL: Pick<
  AdvancedSectionBody,
  'cache_size_mb' | 'metadata_cache_mb' | 'codec_concurrency' | 'blocking_threads'
> = {
  cache_size_mb: undefined,
  metadata_cache_mb: undefined,
  codec_concurrency: undefined,
  blocking_threads: undefined,
};

/** The server's default ratio; the GET omits it. */
const DELTA_RATIO_ON = 0.75;
const DELTA_DEFAULT_INITIAL: Pick<AdvancedSectionBody, 'max_delta_ratio'> = {
  max_delta_ratio: DELTA_RATIO_ON,
};

const SIZE_LIMIT_INITIAL: Pick<AdvancedSectionBody, 'max_object_size'> = {
  max_object_size: undefined,
};

const LOG_INITIAL: Pick<AdvancedSectionBody, 'log_level'> = {
  log_level: undefined,
};

const SYNC_INITIAL: Pick<AdvancedSectionBody, 'config_sync_bucket'> = {
  config_sync_bucket: undefined,
};

/** The AdvancedSection wire shape — every field is optional (the
 *  server omits defaults on GET). */
export interface AdvancedSectionBody {
  listen_addr?: string;
  cache_size_mb?: number;
  metadata_cache_mb?: number;
  codec_concurrency?: number;
  blocking_threads?: number;
  log_level?: string;
  config_sync_bucket?: string;
  /** 0 turns delta compression off for buckets without their own setting. */
  max_delta_ratio?: number;
  /** Bytes, or the word `auto` (the server omits `auto` on GET). */
  max_object_size?: number | 'auto';
  tls?: {
    enabled?: boolean;
    cert_path?: string | null;
    key_path?: string | null;
  };
}

/** Small neutral chip next to a label indicating that the field
 *  requires a server restart to take effect. It is a permanent property of
 *  the field, not a problem, so it is not amber (see statusTone.ts). */
function RestartChip({ reason }: { reason: string }) {
  const { TEXT_MUTED, BORDER } = useColors();
  return (
    <span
      title={reason}
      style={{
        display: 'inline-block',
        fontSize: 11,
        fontWeight: 500,
        padding: '2px 8px',
        borderRadius: 10,
        border: `1px solid ${BORDER}`,
        color: TEXT_MUTED,
        marginLeft: 8,
        cursor: 'help',
        verticalAlign: 'middle',
      }}
    >
      Restart required
    </span>
  );
}

/**
 * Advanced sub-panel wrapper around the shared `useSectionEditor`.
 *
 * Each sub-panel passes its `initial` (the union of fields it owns).
 * We produce the `pick` filter from `initial`'s keys so the fetch
 * path narrows the server body to this panel's scope. PUT sends
 * ONLY the subset (RFC 7396 merge-patch), so sibling Advanced
 * panels can't clobber each other.
 */
function useAdvancedSubset<T extends Partial<AdvancedSectionBody>>(
  initial: T,
  onSessionExpired?: () => void,
  dirtyKey?: string
): UseSectionEditorResult<T, AdvancedSectionBody> {
  const keys = Object.keys(initial) as Array<keyof T>;
  return useSectionEditor<AdvancedSectionBody, T>({
    section: 'advanced',
    dirtyKey,
    initial,
    onSessionExpired,
    pick: (body) => {
      // Start from `initial` so absent server fields get the form's
      // default, then overlay whatever values the server sent for
      // our scope.
      const out: T = { ...initial };
      for (const k of keys) {
        const v = (body as Record<string, unknown>)[k as string];
        if (v !== undefined) {
          (out as Record<string, unknown>)[k as string] = v;
        }
      }
      return out;
    },
    // RFC 7396 merge-patch: map each owned field's `undefined` (a
    // user-cleared scalar) to explicit JSON `null` so it DELETES the
    // field. Without this, `JSON.stringify` drops the `undefined` key
    // and the clear is silently a no-op. Never-set fields are already
    // absent server-side, so null = delete = no-op there.
    toPayload: (v) => undefinedToNullSubset(v, keys) as AdvancedSectionBody,
    merge: flatSpec<T>(PAGE_TITLES.system, SYSTEM_LABELS),
  });
}

// Shared dirty UX for the Advanced sub-panels. Rendered at the TOP of each
// PanelShell, so it owns the ApplyDialog (a modal — placement-independent) and
// the floating StickyDirtyBar. The bar uses fixed-to-viewport positioning so it
// pins to the bottom regardless of where in the flow this rail sits.
type ApplyRailEditor = Pick<
  UseSectionEditorResult<unknown, AdvancedSectionBody>,
  'isDirty' | 'applying' | 'discard' | 'runApply' | 'applyOpen' | 'applyResponse' | 'cancelApply' | 'confirmApply' | 'conflictProps'
>;

/** `form`: the panel's field validation. Its "N issues to fix" disables
 *  Apply, Apply first shows every error (`submit`), and Discard forgets them. */
function AdvancedApplyRail({ editor, form }: { editor: ApplyRailEditor; form?: FieldValidation }) {
  return (
    <>
      <StickyDirtyBar
        visible={editor.isDirty}
        applying={editor.applying}
        errorCount={form?.issueCount}
        onDiscard={() => {
          form?.reset();
          editor.discard();
        }}
        onApply={() => {
          if (form && !form.submit()) return;
          editor.runApply();
        }}
        inline
      />
      <ApplyDialog
        open={editor.applyOpen}
        section="advanced"
        response={editor.applyResponse}
        onApply={editor.confirmApply}
        onCancel={editor.cancelApply}
        loading={editor.applying}
        {...editor.conflictProps}
      />
    </>
  );
}

/** The System page (SystemPanel) owns the column and ONE gap between all its
 *  cards; a panel's shell adds no box of its own, so the gap between two cards
 *  is the same inside a panel and between panels. */
function PanelShell(props: { children: React.ReactNode }) {
  return <div style={{ display: 'contents' }}>{props.children}</div>;
}

/** A System card: the shared card chrome without its own bottom margin (the
 *  page's flex gap spaces the cards). */
function useStackCardStyle(): React.CSSProperties {
  const { cardStyle } = useCardStyles();
  return useMemo(() => ({ ...cardStyle, marginBottom: 0 }), [cardStyle]);
}

/** The shared "failed to load" / "loading" early return of every Advanced
 *  sub-panel; null once the data is there. A card-shaped skeleton while
 *  loading; ONE ErrorState with Retry on failure (UX harvest D16, D17). */
function loadGate({ loading, loadError, refresh }: { loading: boolean; loadError: unknown; refresh: () => Promise<void> }): React.ReactNode | null {
  if (loadError) return <ErrorState error={loadError} what="these settings" onRetry={refresh} />;
  if (loading) return <LoadingState variant="card" label="Loading settings" />;
  return null;
}

// ───────────────────────────────────────────────────────────
// ListenerTlsPanel  (advanced.listen_addr + advanced.tls.*)
// ───────────────────────────────────────────────────────────

export function ListenerTlsPanel({ onSessionExpired }: PanelProps) {
  const { inputRadius } = useCardStyles();
  const cardStyle = useStackCardStyle();
  const subset = useAdvancedSubset(LISTENER_INITIAL, onSessionExpired, 'system/listener');
  const { value, setValue } = subset;
  const form = useFieldValidation();

  const gate = loadGate(subset);
  if (gate) return gate;

  const tls = value.tls ?? {};
  const tlsEnabled = tls.enabled === true;

  const setListenAddr = (v: string) =>
    setValue({ ...value, listen_addr: v || undefined });
  // UX harvest D10: "not an address" was accepted until the restart.
  const listen = form.text('listen_addr', value.listen_addr ?? '', setListenAddr, v.optional(v.hostPort()));
  const setTls = (patch: Partial<NonNullable<AdvancedSectionBody['tls']>>) =>
    setValue({ ...value, tls: { ...tls, ...patch } });

  return (
    <PanelShell>
      <AdvancedApplyRail editor={subset} form={form} />

      <div style={cardStyle}>
        <SectionHeader
          icon={<CloudServerOutlined />}
          title="HTTP listener"
          description="Where the proxy binds for incoming S3 traffic."
        />
        <div>
          <FormField
            label={
              <>
                {SYSTEM_LABELS.listen_addr}
                <RestartChip reason="Changing listen_addr requires the HTTP socket to re-bind — needs a server restart." />
              </>
            }
            yamlPath="advanced.listen_addr"
            helpText="host:port. Default 0.0.0.0:9000."
            examples={['0.0.0.0:9000', '127.0.0.1:9001']}
            onExampleClick={(x) => setListenAddr(String(x))}
            error={listen.error}
          >
            <Input
              {...listen.inputProps}
              placeholder="0.0.0.0:9000"
              style={{ ...inputRadius, fontFamily: 'var(--font-mono)', fontSize: 13 }}
            />
          </FormField>
        </div>
      </div>

      <div style={cardStyle}>
        <SectionHeader
          icon={<CloudServerOutlined />}
          title="TLS"
          description="Optional HTTPS for the listener. When disabled, the proxy speaks plain HTTP — put it behind a reverse proxy that terminates TLS for you."
        />
        <div>
          <FormField
            label={
              <>
                {TLS_LABELS.enabled}
                <RestartChip reason="The listener binds TLS once, at startup." />
              </>
            }
            yamlPath="advanced.tls.enabled"
            helpText="Serve HTTPS directly. Set both paths below to use your certificate, or leave both empty and the proxy makes a self-signed one at startup. Leave off to speak plain HTTP behind a TLS-terminating reverse proxy."
          >
            <Switch
              checked={tlsEnabled}
              onChange={(v) => setTls({ enabled: v })}
            />
          </FormField>
          {tlsEnabled && (
            <>
              <FormField
                label={
                  <>
                    {TLS_LABELS.cert_path}
                    <RestartChip reason="TLS certs load at startup." />
                  </>
                }
                yamlPath="advanced.tls.cert_path"
                helpText="Absolute path to the PEM-encoded certificate."
              >
                <Input
                  value={tls.cert_path ?? ''}
                  onChange={(e) => setTls({ cert_path: e.target.value || null })}
                  placeholder="/etc/ssl/certs/deltaglider.pem"
                  style={{ ...inputRadius, fontFamily: 'var(--font-mono)', fontSize: 13 }}
                />
              </FormField>
              <FormField
                label={
                  <>
                    {TLS_LABELS.key_path}
                    <RestartChip reason="TLS keys load at startup." />
                  </>
                }
                yamlPath="advanced.tls.key_path"
                helpText="Absolute path to the PEM-encoded private key."
              >
                <Input
                  value={tls.key_path ?? ''}
                  onChange={(e) => setTls({ key_path: e.target.value || null })}
                  placeholder="/etc/ssl/private/deltaglider.key"
                  style={{ ...inputRadius, fontFamily: 'var(--font-mono)', fontSize: 13 }}
                />
              </FormField>
            </>
          )}
        </div>
      </div>
    </PanelShell>
  );
}

// ───────────────────────────────────────────────────────────
// CachesPanel  (cache_size_mb, metadata_cache_mb, codec_concurrency, blocking_threads)
// ───────────────────────────────────────────────────────────

export function CachesPanel({ onSessionExpired }: PanelProps) {
  const { inputRadius } = useCardStyles();
  const cardStyle = useStackCardStyle();
  const subset = useAdvancedSubset(CACHES_INITIAL, onSessionExpired, 'system/caches');
  const { value, setValue } = subset;
  const form = useFieldValidation();
  const gate = loadGate(subset);
  if (gate) return gate;

  // UX harvest D9: number fields keep the typed text and say what is wrong;
  // "-1" no longer becomes 16 behind the user's back.
  const numberField = (key: keyof typeof CACHES_INITIAL, min: number, max: number) =>
    form.number(key, value[key], (n) => setValue({ ...value, [key]: n }), v.optional(v.integer({ min, max })));
  const cacheSize = numberField('cache_size_mb', 16, 65536);
  const metadataSize = numberField('metadata_cache_mb', 1, 65536);
  const codec = numberField('codec_concurrency', 1, 1024);
  const blocking = numberField('blocking_threads', 1, 8192);

  return (
    <PanelShell>
      <AdvancedApplyRail editor={subset} form={form} />
      <div style={cardStyle}>
        <SectionHeader
          icon={<DatabaseOutlined />}
          title="Caches"
          description="In-memory caches the proxy uses to accelerate delta reconstruction and metadata lookups. Larger values trade memory for throughput."
        />
        <div>
          <FormField
            label={SYSTEM_LABELS.cache_size_mb}
            yamlPath="advanced.cache_size_mb"
            helpText="LRU cache for delta-reconstruction reference files. Recommend ≥1024 MiB for production."
            defaultPlaceholder="100"
            examples={[256, 1024, 4096]}
            onExampleClick={(x) => setValue({ ...value, cache_size_mb: Number(x) })}
            error={cacheSize.error}
          >
            <Input {...cacheSize.inputProps} placeholder="100" style={{ width: 180, ...inputRadius }} suffix="MiB" />
          </FormField>

          <FormField
            label={SYSTEM_LABELS.metadata_cache_mb}
            yamlPath="advanced.metadata_cache_mb"
            helpText="Object metadata cache for HEAD + LIST acceleration. Hot-reloadable."
            defaultPlaceholder="50"
            examples={[50, 200]}
            onExampleClick={(x) => setValue({ ...value, metadata_cache_mb: Number(x) })}
            error={metadataSize.error}
          >
            <Input {...metadataSize.inputProps} placeholder="50" style={{ width: 180, ...inputRadius }} suffix="MiB" />
          </FormField>

          <FormField
            label={SYSTEM_LABELS.codec_concurrency}
            yamlPath="advanced.codec_concurrency"
            helpText="Maximum concurrent xdelta3 subprocesses. Leave empty to auto-detect from CPU count."
            examples={[16, 40]}
            onExampleClick={(x) => setValue({ ...value, codec_concurrency: Number(x) })}
            error={codec.error}
          >
            <Input {...codec.inputProps} placeholder="auto" style={{ width: 180, ...inputRadius }} />
          </FormField>

          <FormField
            label={
              <>
                {SYSTEM_LABELS.blocking_threads}
                <RestartChip reason="The tokio runtime's blocking pool is sized at process start." />
              </>
            }
            yamlPath="advanced.blocking_threads"
            helpText="Size of the tokio blocking pool. 512 by default. Smaller is often fine."
            examples={[64, 128, 512]}
            onExampleClick={(x) => setValue({ ...value, blocking_threads: Number(x) })}
            error={blocking.error}
          >
            <Input {...blocking.inputProps} placeholder="512" style={{ width: 180, ...inputRadius }} />
          </FormField>
        </div>
      </div>
    </PanelShell>
  );
}

// ───────────────────────────────────────────────────────────
// StorageLimitEditor  (advanced.max_object_size — inside the Storage card)
// ───────────────────────────────────────────────────────────

const GIB = 1024 * 1024 * 1024;
/**
 * The largest file, as ONE choice: Automatic, or a number of GiB. It has no
 * card of its own: the Storage card shows it under "Change the limit".
 * `onApplied` runs after a change is live, so the card can read the new limit.
 */
export function StorageLimitEditor({ onSessionExpired, onApplied }: PanelProps & { onApplied?: () => void }) {
  const { inputRadius } = useCardStyles();
  const { TEXT_PRIMARY, TEXT_MUTED } = useColors();
  const subset = useAdvancedSubset(SIZE_LIMIT_INITIAL, onSessionExpired, 'system/limits');
  const { value, setValue } = subset;
  const form = useFieldValidation();
  const { data: config } = useAdminConfig({ onSessionExpired });
  // An environment variable that sets the limit wins: the choice is read-only.
  const env = useEnvOverride('advanced.max_object_size');
  // The radio the operator picked. A cleared field is still "Set a limit":
  // the stored value alone (auto) would flip the radio under the cursor.
  const [picked, setPicked] = useState<'auto' | 'set' | null>(null);
  // A change is live when an apply ends with nothing left to apply.
  const wasApplying = useRef(false);
  useEffect(() => {
    if (wasApplying.current && !subset.applying && !subset.isDirty) onApplied?.();
    wasApplying.current = subset.applying;
  }, [subset.applying, subset.isDirty, onApplied]);
  // After an apply or a discard the stored value decides again.
  const wasDirty = useRef(false);
  useEffect(() => {
    if (wasDirty.current && !subset.isDirty) setPicked(null);
    wasDirty.current = subset.isDirty;
  }, [subset.isDirty]);
  const gate = loadGate(subset);
  if (gate) return gate;
  // A number is the operator's value; anything else (absent, or the word `auto`) is auto.
  const explicit = typeof value.max_object_size === 'number';
  const gb = explicit ? Math.round(((value.max_object_size as number) / GIB) * 100) / 100 : undefined;
  const mode = picked ?? (explicit ? 'set' : 'auto');
  const effective = config?.limits?.max_object_size;
  const autoSize = effective?.source === 'auto' ? `${sizeWords(effective.bytes)}, ` : '';
  const sizeField = form.number(
    'max_object_size',
    gb,
    (n) => setValue({ ...value, max_object_size: n !== undefined ? Math.round(n * GIB) : undefined }),
    limitSizeError,
  );
  const pick = (next: 'auto' | 'set') => {
    setPicked(next);
    if (next === 'auto') {
      form.reset();
      setValue({ ...value, max_object_size: undefined });
    }
  };
  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: SPACE.sm }}>
      <Radio.Group
        aria-label={SYSTEM_LABELS.max_object_size}
        disabled={Boolean(env)}
        value={mode}
        onChange={(e) => pick(e.target.value)}
        style={{ display: 'flex', flexDirection: 'column', gap: SPACE.xs }}
      >
        <Radio value="auto">
          <span style={{ color: TEXT_PRIMARY }}>Automatic</span>
          <span style={{ color: TEXT_MUTED }}>{` (${autoSize}from the size of your disk)`}</span>
        </Radio>
        <Radio value="set">
          <span style={{ display: 'inline-flex', alignItems: 'center', gap: SPACE.xs, color: TEXT_PRIMARY }}>
            Set a limit
            <Input
              aria-label="Limit in GiB"
              {...sizeField.inputProps}
              inputMode="decimal"
              onFocus={() => setPicked('set')}
              disabled={mode !== 'set' || Boolean(env)}
              status={sizeField.error ? 'error' : undefined}
              style={{ width: 120, ...inputRadius }}
              suffix="GiB"
            />
          </span>
        </Radio>
      </Radio.Group>
      {sizeField.error && (
        <div role="alert" style={{ color: cssVar('ACCENT_RED'), fontSize: TYPE.sm }}>
          {sizeField.error}
        </div>
      )}
      {env && (
        <div style={{ color: TEXT_MUTED, fontSize: TYPE.sm }}>
          Set by the environment variable <code>{env.env}</code>. Change it there.
        </div>
      )}
      <AdvancedApplyRail editor={subset} form={form} />
    </div>
  );
}

/**
 * The delta compression default of new buckets (`advanced.max_delta_ratio`),
 * staged like every section edit. The Backends page shows it under Defaults.
 */
export function DeltaDefaultEditor({ onSessionExpired }: PanelProps) {
  const { TEXT_PRIMARY, TEXT_SECONDARY, TEXT_MUTED, ACCENT_GREEN } = useColors();
  const subset = useAdvancedSubset(DELTA_DEFAULT_INITIAL, onSessionExpired, 'storage/backends');
  const { value, setValue } = subset;
  const env = useEnvOverride('advanced.max_delta_ratio');
  const gate = loadGate(subset);
  if (gate) return gate;
  const on = (value.max_delta_ratio ?? DELTA_RATIO_ON) > 0;
  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: SPACE.sm, marginTop: SPACE.md }}>
      <div style={{ display: 'flex', alignItems: 'center', gap: SPACE.md }}>
        <LabelledSwitch
          data-testid="delta-compression-switch"
          label={SYSTEM_LABELS.max_delta_ratio}
          checked={on}
          disabled={env !== null}
          onChange={(next) => setValue({ ...value, max_delta_ratio: next ? DELTA_RATIO_ON : 0 })}
        />
        <div>
          <div style={{ fontSize: TYPE.md, fontWeight: 700, color: TEXT_PRIMARY }}>
            Delta compression: <span style={{ color: on ? ACCENT_GREEN : TEXT_SECONDARY }}>{on ? 'on' : 'off'}</span>
            {env && (
              <span style={{ fontWeight: 400, color: TEXT_MUTED, marginLeft: SPACE.sm, fontSize: TYPE.sm }}>
                {`from env ${envOverrideSource(env)}`}
              </span>
            )}
          </div>
          <div style={{ fontSize: TYPE.sm, color: TEXT_SECONDARY, marginTop: SPACE.xxs, lineHeight: 1.6 }}>
            {env && `${envOverrideHelp(env)} `}
            {on
              ? 'Versioned binaries are stored as xdelta3 deltas (30-70% smaller); reads reconstruct transparently. Already-compressed formats (images, video) are skipped.'
              : 'Files are stored as-is. Compression can still be enabled per bucket.'}
          </div>
        </div>
      </div>
      <AdvancedApplyRail editor={subset} />
    </div>
  );
}

// ───────────────────────────────────────────────────────────
// LimitsPanel  (env-var read-only)
// ───────────────────────────────────────────────────────────

export function LimitsPanel({ onSessionExpired }: PanelProps) {
  const cardStyle = useStackCardStyle();
  const { ACCENT_AMBER } = useColors();
  // Read-only env-var view of the running config (cached react-query read).
  // A 401 surfaces as `queryError`; useAdminConfig routes it to onSessionExpired.
  const { data: config, error: queryError, isError, refetch } = useAdminConfig({ onSessionExpired });

  const gate = loadGate({
    loading: !config,
    loadError: isError ? queryError : null,
    refresh: async () => void (await refetch()),
  });
  if (gate || !config) return gate;

  // Env-only settings: FormField's env rule renders the badge (the variable
  // name, and "from env" when it is set). The value is plain text, not an
  // input — nothing here is editable in the GUI.
  const readOnlyField = (
    label: string,
    value: string | number,
    helpText: string,
    envName: string
  ) => (
    <FormField label={label} helpText={helpText} envVar={envName}>
      {/* The same read-only box as an env-controlled FormField (e.g. Log
          level when RUST_LOG is set): one look for "set outside the GUI". */}
      <ReadOnlyValue>{String(value)}</ReadOnlyValue>
    </FormField>
  );

  return (
    <PanelShell>
      <div style={cardStyle}>
        <SectionHeader
          icon={<CloudOutlined />}
          title="Request limits"
          description="Protect the server from overload and abuse. Set them with environment variables. A change needs a restart."
        />
        {readOnlyField(
          'Request timeout (seconds)',
          config.request_timeout_secs,
          REQUEST_TIMEOUT_HELP,
          'DGP_REQUEST_TIMEOUT_SECS'
        )}
        {readOnlyField(
          'Max concurrent requests',
          config.max_concurrent_requests,
          'Maximum in-flight HTTP requests. Additional requests queue until a slot opens.',
          'DGP_MAX_CONCURRENT_REQUESTS'
        )}
        {readOnlyField(
          'Max multipart uploads',
          config.max_multipart_uploads,
          'Maximum concurrent multipart uploads. Each holds part data in memory.',
          'DGP_MAX_MULTIPART_UPLOADS'
        )}
      </div>
      {config.limits && (
        <div style={cardStyle} data-testid="space-limits">
          <SectionHeader
            icon={<ControlOutlined />}
            title="Space limits"
            description={`The proxy derives these values at start from the free space of the spool directory${
              config.limits.spool_dir ? ` (${config.limits.spool_dir})` : ''
            } and from the largest file size. Each line says how its value was found. A variable sets a value by hand; a change needs a restart.`}
          />
          {derivedLimitRows(config.limits).map((row) => (
            <FormField
              key={row.id}
              label={row.label}
              helpText={row.help}
              envVar={row.envVar}
              ownerBadge={row.envVar ? undefined : 'derived'}
            >
              <ReadOnlyValue testId={`limit-${row.id}`}>{row.value}</ReadOnlyValue>
            </FormField>
          ))}
          {(config.limits.warnings ?? []).map((warning) => (
            <p key={warning} role="status" style={{ color: ACCENT_AMBER, margin: `${SPACE.xs}px 0 0` }}>
              {warning}
            </p>
          ))}
        </div>
      )}
    </PanelShell>
  );
}

// ───────────────────────────────────────────────────────────
// LoggingPanel  (hot-reloadable log_level)
// ───────────────────────────────────────────────────────────

export function LoggingPanel({ onSessionExpired }: PanelProps) {
  const { inputRadius } = useCardStyles();
  const cardStyle = useStackCardStyle();
  const subset = useAdvancedSubset(LOG_INITIAL, onSessionExpired, 'system/logging');
  const { value, setValue } = subset;
  // The operator clicked "Custom" on a preset value. Everything else about
  // the radio derives from the value (logLevelRadio), so a Discard that
  // restores a preset shows that preset again.
  const [customPicked, setCustomPicked] = useState(false);
  const editor = {
    ...subset,
    discard: () => {
      setCustomPicked(false);
      subset.discard();
    },
  };

  const logLevelFromEnv = useEnvOverride('advanced.log_level') !== null;

  const gate = loadGate(subset);
  if (gate) return gate;

  const radio = logLevelRadio(value.log_level, customPicked);

  return (
    <PanelShell>
      <AdvancedApplyRail editor={editor} />
      <div style={cardStyle}>
        <SectionHeader
          icon={<ControlOutlined />}
          title={SYSTEM_LABELS.log_level}
          // An env-owned level is read-only (FormField says where to change
          // it), so the "after Apply" promise is only true without one.
          description={
            logLevelFromEnv
              ? 'A tracing-subscriber EnvFilter string.'
              : 'A tracing-subscriber EnvFilter string. A change takes effect on the next request after Apply, with no restart.'
          }
        />
        <FormField label={SYSTEM_LABELS.log_level} yamlPath="advanced.log_level" style={{ marginBottom: 0 }}>
          <Radio.Group
            aria-label={SYSTEM_LABELS.log_level}
            value={radio.value}
            onChange={(e) => {
              const v = e.target.value;
              if (v === CUSTOM_LOG_LEVEL) {
                setCustomPicked(true);
              } else {
                setCustomPicked(false);
                setValue({ ...value, log_level: v });
              }
            }}
            style={{ display: 'flex', flexWrap: 'wrap', gap: 0 }}
          >
            {LOG_LEVEL_PRESETS.map((p) => (
              <Radio.Button key={p.value} value={p.value} style={{ fontSize: 13 }}>
                {p.label}
              </Radio.Button>
            ))}
            <Radio.Button value={CUSTOM_LOG_LEVEL} style={{ fontSize: 13 }}>
              Custom
            </Radio.Button>
          </Radio.Group>
          {radio.custom && (
            <FormField
              label="Custom EnvFilter"
              helpText="Comma-separated tracing directives. See https://docs.rs/tracing-subscriber for syntax."
              examples={[
                'deltaglider_proxy=debug,tower_http=info',
                'info,deltaglider_proxy::api=trace',
              ]}
              onExampleClick={(v) => setValue({ ...value, log_level: String(v) })}
              style={{ marginTop: 12 }}
            >
              <Input
                value={value.log_level ?? ''}
                onChange={(e) => setValue({ ...value, log_level: e.target.value || undefined })}
                placeholder="deltaglider_proxy=debug,tower_http=info"
                style={{ ...inputRadius, fontFamily: 'var(--font-mono)', fontSize: 13 }}
              />
            </FormField>
          )}
        </FormField>
      </div>
    </PanelShell>
  );
}

// ───────────────────────────────────────────────────────────
// ConfigDbSyncPanel  (advanced.config_sync_bucket)
// ───────────────────────────────────────────────────────────

export function ConfigDbSyncPanel({ onSessionExpired }: PanelProps) {
  const { inputRadius } = useCardStyles();
  const cardStyle = useStackCardStyle();
  const subset = useAdvancedSubset(SYNC_INITIAL, onSessionExpired, 'system/sync');
  const { value, setValue } = subset;
  const { data: config } = useAdminConfig({ onSessionExpired });
  const health = useSyncStatus(Boolean(config?.config_sync_bucket));
  const gate = loadGate(subset);
  if (gate) return gate;

  const enabled = !!(value.config_sync_bucket && value.config_sync_bucket.length > 0);
  // Only the running bucket has a health: an unsaved edit shows "Pending restart" instead.
  const problem = enabled && !subset.isDirty ? syncProblem(health.data) : null;

  return (
    <PanelShell>
      <AdvancedApplyRail editor={subset} />
      <div style={cardStyle}>
        {/* Header + status pill on the same baseline. The pill
            (Disabled / Active / Pending restart) replaces the old
            "Multi-instance setups only" info banner — that banner
            restated the panel description without adding information.
            Who-this-is-for is covered by the lead sentence; state
            lives next to the title where the operator's eye lands
            first. */}
        <div
          style={{
            display: 'flex',
            alignItems: 'flex-start',
            justifyContent: 'space-between',
            gap: 16,
            marginBottom: 16,
          }}
        >
          <SectionHeader
            icon={<SyncOutlined />}
            title="Config DB sync"
            description="For running more than one proxy instance. Shares the user database through an S3 bucket so every instance has the same users, groups, OAuth providers, and mapping rules."
          />
          <SyncStatusPill
            enabled={enabled}
            dirty={subset.isDirty}
            bucket={value.config_sync_bucket}
            failing={problem !== null}
          />
        </div>
        {problem && <Alert type="error" showIcon style={{ marginBottom: 16 }} title={syncProblemTitle(health.data)} description={problem} />}

        <FormField
          label={
            <>
              {SYSTEM_LABELS.config_sync_bucket}
              <RestartChip reason="The ConfigDbSync background task starts at process boot and is not rebuilt on hot-reload." />
            </>
          }
          yamlPath="advanced.config_sync_bucket"
          helpText="S3 bucket on the default backend where the user database is shared between instances. Every instance must point at the same bucket. Each instance uploads the database after every change and checks the bucket every 5 minutes. Changes from different instances merge by name, field by field; when two instances change the same field, the newer change wins."
        >
          <Input
            value={value.config_sync_bucket ?? ''}
            onChange={(e) =>
              setValue({
                ...value,
                config_sync_bucket: e.target.value || undefined,
              })
            }
            placeholder="Leave empty to disable"
            style={{ ...inputRadius, fontFamily: 'var(--font-mono)', fontSize: 13 }}
          />
        </FormField>
      </div>
    </PanelShell>
  );
}

/**
 * Inline pill showing what `config_sync_bucket` currently resolves
 * to from the operator's perspective. Three states in this panel:
 *
 *   - Disabled: the field is empty, sync is off.
 *   - Pending restart: the field has a bucket, but the operator has
 *     unsaved edits — the running background task hasn't picked up
 *     the new bucket yet.
 *   - Active: the field matches the running config.
 *
 * The "active after restart vs active now" distinction mirrors the
 * RestartChip semantics on the field — hot-reload doesn't rebuild
 * this background task. The pill uses the same colour language as
 * the rest of the admin UI: teal = good/default, amber = needs
 * attention, neutral muted = off.
 */
function SyncStatusPill({
  enabled,
  dirty,
  bucket,
  failing,
}: {
  enabled: boolean;
  dirty: boolean;
  bucket?: string;
  failing: boolean;
}) {
  const { ACCENT_BLUE, ACCENT_AMBER, ACCENT_RED, TEXT_MUTED, BORDER } = useColors();

  let dotColor: string;
  let bg: string;
  let border: string;
  let label: string;

  if (dirty && enabled) {
    dotColor = ACCENT_AMBER;
    bg = tint(ACCENT_AMBER, 8);
    border = tint(ACCENT_AMBER, 28);
    label = 'Pending restart';
  } else if (enabled && failing) {
    dotColor = ACCENT_RED;
    bg = tint(ACCENT_RED, 8);
    border = tint(ACCENT_RED, 28);
    label = `Failing · ${bucket}`;
  } else if (enabled) {
    dotColor = ACCENT_BLUE;
    bg = tint(ACCENT_BLUE, 8);
    border = tint(ACCENT_BLUE, 28);
    label = `Active · ${bucket}`;
  } else {
    dotColor = TEXT_MUTED;
    bg = 'transparent';
    border = BORDER;
    label = 'Disabled';
  }

  return (
    <span
      role="status"
      aria-live="polite"
      aria-label={`Config DB sync: ${label}`}
      style={{
        display: 'inline-flex',
        alignItems: 'center',
        gap: 8,
        padding: '4px 12px',
        background: bg,
        border: `1px solid ${border}`,
        borderRadius: 999,
        fontSize: 12,
        fontFamily: 'var(--font-ui)',
        whiteSpace: 'nowrap',
        flexShrink: 0,
        marginTop: 4,
      }}
    >
      <span
        aria-hidden
        style={{
          width: 8,
          height: 8,
          borderRadius: '50%',
          background: dotColor,
          boxShadow: enabled && !dirty ? `0 0 6px ${tint(dotColor, 50)}` : 'none',
        }}
      />
      {label}
    </span>
  );
}
