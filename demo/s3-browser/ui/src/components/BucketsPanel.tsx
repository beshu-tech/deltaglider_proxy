/**
 * BucketsPanel — per-bucket settings, redesigned per the cognitive-load
 * study (docs/plan/storage-ui-cognitive-load.md).
 *
 * The page lists EVERY real bucket (from the S3 list) as a one-line status
 * row showing its EFFECTIVE state — backend (incl. the default), encryption,
 * public access, quota, compression override — and expands to edit. The
 * "policy" is invisible vocabulary: a bucket has settings; a policy exists
 * server-side iff something is overridden. Editing a no-override bucket
 * materialises a row; resetting a bucket to defaults deletes its policy.
 *
 * Policy entries whose bucket doesn't exist (pre-provisioned or stale) are
 * still shown, flagged "bucket not found", with an editable name.
 *
 * ## Merge-patch correctness
 *
 * The storage section PUT deep-merges (RFC 7396): absent keys PRESERVE
 * server values. `buildBucketPayload` therefore receives the BASELINE
 * bucket names (captured at fetch time in `pick`) and emits `name: null`
 * for removed/reset policies, plus explicit per-field nulls — without
 * which un-publicking, un-routing, and policy deletion silently no-op.
 *
 * Uses the section-level storage Apply flow so dirty-state indicators,
 * beforeunload, and Cmd/Ctrl+S behave like the rest of Configuration.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Button, Typography } from 'antd';
import { message } from '../toast';
import { PlusOutlined, SettingOutlined } from '@ant-design/icons';
import { ErrorState, LoadingState } from './StatePlaceholders';
import PageActions from './PageActions';
import type { AdminConfig } from '../adminApi';
import { useQueryClient } from '@tanstack/react-query';
import { useAdminConfig } from '../queries/config';
import { useEncryptionWitness } from '../queries/encryptionWitness';
import { bucketMismatch, mismatchReason } from '../encryptionWitness';
import { useBackends, useBucketNames, useBucketOrigins } from '../queries/backends';
import { qk } from '../queries/keys';
import { useCardStyles, contentColumn, CONTENT_FORM } from './shared-styles';
import ApplyDialog from './ApplyDialog';
import StickyDirtyBar from './StickyDirtyBar';
import BucketCard from './BucketCard';
import CreateBucketModal from './CreateBucketModal';
import ReencryptProposalModal from './ReencryptProposalModal';
import { useApplyHandler } from '../useDirtySection';
import { useSectionEditor } from '../useSectionEditor';
import { useJobs } from '../queries/jobs';
import { rulesTouchingBucket } from '../runsView';
import { busyJobForBucket } from '../jobsView';
import type { BucketPolicyRow, BucketPolicyPatch, PrefixEntry } from './bucketPolicyPayload';
import {
  DEFAULT_ROW_FIELDS,
  buildBucketPayload,
  freshId,
  isAllDefaultRow,
  hasOwnEncryption,
  ownEncryptionMode,
  policyMustSurvive,
  policyToRow,
  bucketRowEdited,
  rebaseBucketRows,
} from './bucketPolicyPayload';
import { getSectionVersioned } from '../adminApi';
import { applySection, sectionApplyErrorText } from '../applySection';
import { bucketsWhoseEncryptionChanged, dominantTransition, manualReencryptTransition, type ReencryptTransition } from '../bucketEncryption';
import type { EffectiveEncryption } from '../adminApi';
import { listCount, numericCompare } from '../utils';
import { filterItems } from '../masterDetailFilter';
import ListFilter from './ListFilter';
import { leftoverCountText } from '../bucketLeftovers';
import { BUCKET_SETTINGS_PARAM, parseAdminQuery } from '../urlState';
import { focusWhenPresent } from '../kit/focus';

interface Props {
  onSessionExpired?: () => void;
  /** `?bucket=<name>` opens that bucket's card (`bucketSettingsUrl`). */
  search?: string;
}

type PolicyGet = NonNullable<AdminConfig['bucket_policies']>[string];
/** GET returns full policies; PUT sends the merge-patch (values may be null). */
type BucketWire = { buckets: Record<string, PolicyGet | BucketPolicyPatch | null> };

const { Text } = Typography;

export default function BucketsPanel({ onSessionExpired, search }: Props) {
  const { cardStyle, inputRadius } = useCardStyles();

  // Bucket names that had a policy on the server at fetch time — the
  // baseline `buildBucketPayload` diffs against to emit `name: null`
  // deletions. Updated inside `pick`, which runs on mount and after every
  // successful apply (the editor refreshes from server truth).
  const baselineNamesRef = useRef<string[]>([]);
  // Baseline buckets whose policy must survive every apply (the bucket's
  // own `encryption` block, or fields this panel does not model).
  const unmodeledNamesRef = useRef<string[]>([]);

  const {
    value: rows,
    setValue: setRows,
    isDirty: dirty,
    discard,
    applyOpen,
    applyResponse,
    applying,
    runApply: editorRunApply,
    cancelApply,
    confirmApply,
    loading,
    loadError,
    refresh,
    rebase,
    baseline,
  } = useSectionEditor<BucketWire, BucketPolicyRow[]>({
    section: 'storage',
    dirtyKey: 'storage/buckets',
    initial: [],
    onSessionExpired,
    noun: 'bucket policies',
    pick: (body) => {
      const policies = body.buckets || {};
      baselineNamesRef.current = Object.keys(policies);
      unmodeledNamesRef.current = Object.entries(policies)
        .filter(([, p]) => p != null && policyMustSurvive(p))
        .map(([name]) => name);
      const nextRows = Object.entries(policies)
        .filter((e): e is [string, PolicyGet] => e[1] != null)
        .map(([name, p]) => policyToRow(name, p));
      nextRows.sort((a, b) => numericCompare(a.name, b.name));
      return nextRows;
    },
    // The guarded `runApply` below blocks the apply on validation failure,
    // so this only runs for a valid set of rows; the `{}` fallback is
    // unreachable in practice but keeps the type non-null.
    toPayload: (v) => {
      const res = buildBucketPayload(v, baselineNamesRef.current, unmodeledNamesRef.current);
      return res.ok ? res.body : { buckets: {} };
    },
    // An encryption change applies at once; the staged rows of the other
    // buckets survive it, and an untouched bucket takes the server's copy.
    rebaseMerge: rebaseBucketRows,
  });

  // Config (backends + default backend + global compression) from the cache.
  const { data: cfg } = useAdminConfig({ onSessionExpired });
  // Several instances: the buckets that this instance refuses to write.
  const witnessMismatches = useEncryptionWitness().data?.mismatches ?? [];
  const queryClient = useQueryClient();
  // Backends + real bucket names from the SHARED query cache — not a per-mount
  // Promise.all. `useBucketNames` derives names from the cached origins map, so
  // this panel no longer re-fetches /buckets that other consumers already hold.
  const backendsData = useBackends().data;
  const fallbackBackends = backendsData?.backends ?? [];
  const realBuckets = useBucketNames();
  // The backend that holds each bucket now (the server resolves routes,
  // aliases and buckets that live only on a non-default backend), and the
  // server's answer to how each bucket is encrypted.
  const originsQuery = useBucketOrigins();
  const originsData = originsQuery.data;
  const originBackendByName = useMemo(
    () => new Map((originsData?.buckets ?? []).map((o) => [o.name, o.backend_name ?? null] as const)),
    [originsData]
  );
  const readOnlyByName = useMemo(
    () => new Map((originsData?.buckets ?? []).map((o) => [o.name, o.read_only ?? null] as const)),
    [originsData]
  );
  const effectiveByName = useMemo(
    () => new Map((originsData?.buckets ?? []).map((o) => [o.name, o.effective_encryption ?? null] as const)),
    [originsData]
  );
  const [createOpen, setCreateOpen] = useState(false);
  const [bucketFilter, setBucketFilter] = useState('');
  /** Expanded row: `real:<name>` for buckets, the row `_id` for drafts. */
  const [expandedKey, setExpandedKey] = useState<string | null>(null);
  // A deep link (`?bucket=`) opens its bucket's card once the bucket list
  // names it, and scrolls the card into view.
  const linkedBucket = parseAdminQuery(search ?? '')[BUCKET_SETTINGS_PARAM] ?? null;
  const linkedBucketKnown = linkedBucket !== null && realBuckets.includes(linkedBucket);
  useEffect(() => {
    if (!linkedBucket || !linkedBucketKnown) return;
    setExpandedKey(`real:${linkedBucket}`);
    document
      .querySelector(`[data-bucket-card="${CSS.escape(linkedBucket)}"]`)
      ?.scrollIntoView({ behavior: 'smooth', block: 'start' });
  }, [linkedBucket, linkedBucketKnown]);
  /** Re-encrypt proposal: the manual "Re-encrypt existing objects" action
   *  of a card, or the offer after an encryption change of a bucket. */
  const [reencrypt, setReencrypt] = useState<{ buckets: string[]; transition: ReencryptTransition } | null>(null);
  // Active jobs drive the busy chip + progress bar; the query self-polls
  // every 2s while any job is active and goes quiet otherwise.
  const maintenanceJobs = useJobs().data?.jobs ?? [];

  // Prefer the /api/admin/config `backends` array (it carries the encryption
  // summaries); fall back to /api/admin/backends while it loads.
  const backends =
    cfg?.backends && cfg.backends.length > 0 ? cfg.backends : fallbackBackends;
  // `Config::default_backend_name`: the config's `default_backend`, else the
  // first backend. The config read leaves it null on a one-backend setup,
  // and the chip then said "on default" for every bucket.
  const defaultBackend =
    cfg?.default_backend ?? backendsData?.default_backend ?? backends[0]?.name ?? null;
  const globalRatio = cfg?.max_delta_ratio ?? 0.75;
  const globalCompressionOn = globalRatio > 0;
  const defaultDeltaExtensions = cfg?.delta_extensions_default ?? [];

  // Fields whose text cannot be staged (a quota of "abc"), by card key. The
  // dirty bar counts them and refuses to apply; Discard clears them (the
  // cards remount with the staged values).
  const [fieldErrors, setFieldErrors] = useState<Record<string, string>>({});
  const fieldErrorCount = Object.keys(fieldErrors).length;
  const fieldErrorFor = useCallback(
    (key: string) => (error: string | null) =>
      setFieldErrors((cur) => {
        if ((cur[key] ?? null) === error) return cur;
        const next = { ...cur };
        if (error) next[key] = error;
        else delete next[key];
        return next;
      }),
    [],
  );
  const [cardEpoch, setCardEpoch] = useState(0);
  const discardAll = () => {
    discard();
    setFieldErrors({});
    setCardEpoch((n) => n + 1);
  };

  // Guarded apply: client-side validation first, then the editor's
  // validate → ApplyDialog → PUT flow (which re-derives the same body via
  // `toPayload`, keeping the validate/PUT body byte-identical).
  const runApply = useCallback(async () => {
    const firstFieldError = Object.entries(fieldErrors)[0];
    if (firstFieldError) {
      message.error(`Fix the field marked in red first. ${firstFieldError[1]}`);
      return;
    }
    const res = buildBucketPayload(rows, baselineNamesRef.current, unmodeledNamesRef.current);
    if (!res.ok) {
      message.error(res.error);
      return;
    }
    await editorRunApply();
  }, [rows, editorRunApply, fieldErrors]);

  useApplyHandler('storage/buckets', runApply, dirty);

  // ── Row mutation: name-keyed for real buckets (materialises the row on
  //    first edit), id-keyed for drafts. ──
  //
  // `pruneNoops` drops rows that are back to ALL-DEFAULT for a REAL bucket
  // with no server-side policy: such a row serialises to nothing, so keeping
  // it would only flip the dirty indicator for a guaranteed no-op apply
  // ("Unsaved changes" that apply to nothing erodes trust in the dot).
  // Drafts (un-named / not-real) and baseline buckets (reset-to-defaults =
  // a real deletion) are kept.
  const pruneNoops = (cur: BucketPolicyRow[]): BucketPolicyRow[] =>
    cur.filter(
      (r) =>
        !isAllDefaultRow(r) ||
        baselineNamesRef.current.includes(r.name) ||
        !r.name ||
        !realBuckets.includes(r.name)
    );
  const patchBucket = (name: string, patch: Partial<BucketPolicyRow>) => {
    setRows((cur) => {
      const existing = cur.find((r) => r.name === name);
      const next = existing
        ? cur.map((r) => (r.name === name ? { ...r, ...patch } : r))
        : [...cur, { _id: freshId(), name, ...DEFAULT_ROW_FIELDS, ...patch }];
      return pruneNoops(next);
    });
  };
  const prefixChangeFor = (name: string) => (fn: (prev: PrefixEntry[]) => PrefixEntry[]) => {
    setRows((cur) => {
      const existing = cur.find((r) => r.name === name);
      const next = existing
        ? cur.map((r) =>
            r.name === name ? { ...r, public_prefixes: fn(r.public_prefixes) } : r
          )
        : [...cur, { _id: freshId(), name, ...DEFAULT_ROW_FIELDS, public_prefixes: fn([]) }];
      return pruneNoops(next);
    });
  };
  const patchDraft = (id: string, patch: Partial<BucketPolicyRow>) => {
    setRows((cur) => cur.map((r) => (r._id === id ? { ...r, ...patch } : r)));
  };
  // Draft renaming, guarded: naming a draft after an EXISTING bucket folds
  // into that bucket's row (expand it, drop the draft) instead of creating a
  // shadow duplicate; naming it after another draft/policy row is rejected
  // (the duplicate would only surface as a cryptic validation error later).
  const handleDraftRename = (draft: BucketPolicyRow, name: string) => {
    if (name && realBuckets.includes(name)) {
      message.info(`"${name}" already exists. Edit it in the list above.`);
      if (isAllDefaultRow(draft)) {
        setRows((cur) => cur.filter((r) => r._id !== draft._id));
        setExpandedKey(`real:${name}`);
      }
      return;
    }
    if (name && rows.some((r) => r._id !== draft._id && r.name === name)) {
      message.warning(`"${name}" already has a settings row.`);
      return;
    }
    patchDraft(draft._id, { name });
  };
  const prefixChangeForDraft = (id: string) => (fn: (prev: PrefixEntry[]) => PrefixEntry[]) => {
    setRows((cur) =>
      cur.map((r) => (r._id === id ? { ...r, public_prefixes: fn(r.public_prefixes) } : r))
    );
  };

  // An encryption change of one bucket applied at once (its own section
  // PUT): re-read the section and the origins, then offer the re-encrypt
  // job when the server's answer for the bucket changed.
  const onEncryptionApplied = async (bucket: string, before: EffectiveEncryption, converting: boolean) => {
    // Rebase, not reset: staged edits (if any appeared meanwhile) survive.
    await rebase();
    const res = await originsQuery.refetch();
    // The apply started the conversion (window + job): nothing to offer.
    // The apply response says so; the refetch cannot (a small conversion
    // ends in about a second, before the refetch).
    const after = res.data?.buckets.find((o) => o.name === bucket)?.effective_encryption ?? null;
    if (converting || after?.conversion?.run) return;
    const changed = bucketsWhoseEncryptionChanged(
      [{ name: bucket, effective_encryption: before }],
      [{ name: bucket, effective_encryption: after }]
    );
    if (changed.length > 0) setReencrypt({ buckets: [bucket], transition: dominantTransition(changed) });
  };
  /** The manual action: the words follow what the job would do now. */
  const openReencrypt = (bucket: string) => {
    setReencrypt({ buckets: [bucket], transition: manualReencryptTransition(effectiveByName.get(bucket)) });
  };

  // Settings with the bucket's own encryption for a bucket that does not
  // exist: removed at once (the staged path would keep the block, see
  // `policyMustSurvive`). No bucket, so no object uses the key, and the
  // server lets it go without a key-removal confirmation. Removing a block
  // that encrypts is a confirmed downgrade (the row's confirm dialog).
  const removeSettingsWithKey = async (row: BucketPolicyRow) => {
    const mode = ownEncryptionMode(row);
    try {
      const { version } = await getSectionVersioned('storage');
      const resp = await applySection(
        queryClient,
        'storage',
        { buckets: { [row.name]: null } },
        version,
        mode && mode !== 'none' ? { downgrades: [row.name] } : undefined
      );
      if (!resp.ok) {
        message.error(resp.error || 'The proxy refused to remove the settings');
        return;
      }
      message.success(`Settings of ${row.name} removed`);
      await rebase();
    } catch (e) {
      message.error(sectionApplyErrorText(e, 'Failed to remove the settings'));
    }
  };

  const addDraft = () => {
    const id = freshId();
    setRows((cur) => [...cur, { _id: id, name: '', ...DEFAULT_ROW_FIELDS }]);
    setExpandedKey(id);
    // The draft's name is the first thing to type.
    focusWhenPresent(() => [...document.querySelectorAll<HTMLElement>('input[aria-label="Bucket name"]')].find((i) => (i as HTMLInputElement).value === '') ?? null);
  };

  // ── Display list: every real bucket (with its row when one exists), then
  //    policy rows / drafts whose bucket doesn't exist. ──
  const rowByName = new Map(rows.filter((r) => r.name).map((r) => [r.name, r]));
  const sortedReal = [...realBuckets].sort((a, b) => numericCompare(a, b));
  const orphanRows = rows.filter((r) => !r.name || !realBuckets.includes(r.name));
  const overrideCount = rows.filter((r) => r.name && realBuckets.includes(r.name)).length;
  // A draft with no name yet stays: the filter must not hide the row the user is typing.
  const shownReal = filterItems(sortedReal, bucketFilter.trim(), (n) => [n]);
  const shownOrphans = orphanRows.filter((r) => !r.name || filterItems([r.name], bucketFilter.trim(), (n) => [n]).length > 0);

  // The page's actions sit in the page header (PageActions): "New bucket"
  // is the primary; settings for a bucket that does not exist yet is the
  // secondary (it was the second item of a split button, UX harvest D36).
  const pageActions = (
    <PageActions>
      <Button icon={<SettingOutlined />} onClick={addDraft} disabled={loading}>
        Settings for a future bucket
      </Button>
      <Button type="primary" data-testid="buckets-create" icon={<PlusOutlined />} onClick={() => setCreateOpen(true)}>
        New bucket
      </Button>
    </PageActions>
  );

  // ONE state for the list: a skeleton until both the settings and the
  // bucket list are in (never rows with placeholder chips), and one error
  // with Retry (UX harvest D16, D17).
  const listError = loadError ?? (!originsData ? originsQuery.error : null);
  const listLoading = !listError && (loading || !originsData);

  // The witness mismatch that refuses writes to a bucket on this instance.
  const witnessOf = (name: string) =>
    cfg
      ? bucketMismatch(
          witnessMismatches,
          cfg,
          name,
          effectiveByName.get(name)?.backend ?? originBackendByName.get(name),
        )
      : null;

  return (
    <div style={contentColumn(CONTENT_FORM)}>
      {pageActions}
      <div style={cardStyle}>
        {listError ? (
          <ErrorState
            error={listError}
            what="the buckets"
            onRetry={() => {
              if (loadError) void refresh();
              void originsQuery.refetch();
            }}
          />
        ) : listLoading ? (
          <LoadingState variant="list" rows={4} label="Loading the buckets" />
        ) : (
          <>
        <Text type="secondary" style={{ display: 'block', fontSize: 13 }}>
          {listCount(shownReal.length, sortedReal.length, 'bucket') +
            (overrideCount > 0 ? ` · ${overrideCount} with custom settings` : ', all on defaults') +
            leftoverCountText(orphanRows.filter((r) => r.name).length) +
            '. Click a bucket to edit its settings.'}
        </Text>

        {sortedReal.length > 0 && <ListFilter label="Filter buckets" value={bucketFilter} onChange={setBucketFilter} style={{ marginTop: 12 }} />}
        {sortedReal.length > 0 && shownReal.length === 0 && (
          <Text type="secondary" style={{ display: 'block', marginTop: 12 }}>{`No bucket matches “${bucketFilter.trim()}”`}</Text>
        )}

        <div style={{ marginTop: 16, display: 'flex', flexDirection: 'column', gap: 8 }}>
          {shownReal.map((name) => {
            const row = rowByName.get(name) ?? null;
            const key = `real:${name}`;
            return (
              <BucketCard
                key={`${key}:${cardEpoch}`}
                name={name}
                onFieldError={fieldErrorFor(key)}
                row={row}
                real
                expanded={expandedKey === key}
                onToggle={() => setExpandedKey((k) => (k === key ? null : key))}
                backends={backends}
                defaultBackend={defaultBackend}
                originBackend={originBackendByName.get(name) ?? null}
                effectiveEncryption={effectiveByName.get(name) ?? null}
                readOnly={readOnlyByName.get(name) ?? null}
                // Only this bucket's own staged edits wait: the edits of
                // other buckets survive the change (`rebaseBucketRows`).
                encryptionBlockedReason={
                  bucketRowEdited(rows, baseline, name)
                    ? `Apply or discard the unsaved changes of ${name} first: an encryption change applies at once.`
                    : null
                }
                onEncryptionApplied={(before, converting) => void onEncryptionApplied(name, before, converting)}
                globalCompressionOn={globalCompressionOn}
                globalRatio={globalRatio}
                defaultDeltaExtensions={defaultDeltaExtensions}
                onPatch={(patch) => patchBucket(name, patch)}
                onPrefixesChange={prefixChangeFor(name)}
                inputRadius={inputRadius}
                maintenanceJob={busyJobForBucket(maintenanceJobs, name)}
                rules={rulesTouchingBucket(maintenanceJobs, name)}
                onReencrypt={
                  effectiveByName.get(name)?.reencrypt ? () => openReencrypt(name) : undefined
                }
                witnessRefused={witnessOf(name) !== null}
                witnessReason={mismatchReason(witnessOf(name) ?? {})}
              />
            );
          })}

          {shownOrphans.map((row) => (
            <BucketCard
              key={`${row._id}:${cardEpoch}`}
              name={row.name}
              onFieldError={fieldErrorFor(row._id)}
              row={row}
              real={false}
              expanded={expandedKey === row._id}
              onToggle={() => setExpandedKey((k) => (k === row._id ? null : row._id))}
              backends={backends}
              defaultBackend={defaultBackend}
              globalCompressionOn={globalCompressionOn}
              globalRatio={globalRatio}
                defaultDeltaExtensions={defaultDeltaExtensions}
              onPatch={(patch) => patchDraft(row._id, patch)}
              onPrefixesChange={prefixChangeForDraft(row._id)}
              // A policy with its own key keeps its name: a rename would
              // move the key to another name (the server refuses it).
              onDraftNameChange={hasOwnEncryption(row) ? undefined : (name) => handleDraftRename(row, name)}
              onRemoveDraft={
                hasOwnEncryption(row)
                  ? () => void removeSettingsWithKey(row)
                  : () => setRows((cur) => cur.filter((r) => r._id !== row._id))
              }
              availableBuckets={sortedReal.filter((b) => !rowByName.has(b))}
              inputRadius={inputRadius}
            />
          ))}

        </div>
          </>
        )}

        {/* The bar belongs to the bucket list, so it sticks to the bottom of
            THIS card: it floats over the list while the list scrolls, and
            settles under the last bucket, never over the next card's title
            (UX harvest C5: a viewport-fixed bar hid "Object size limit"). */}
        <StickyDirtyBar
          visible={dirty}
          applying={applying}
          errorCount={fieldErrorCount}
          onDiscard={discardAll}
          onApply={() => void runApply()}
        />
      </div>

      <ReencryptProposalModal
        open={reencrypt !== null}
        transition={reencrypt?.transition ?? 'encrypt'}
        buckets={reencrypt?.buckets ?? []}
        onClose={() => setReencrypt(null)}
      />
      <CreateBucketModal
        open={createOpen}
        canAdmin
        onClose={() => setCreateOpen(false)}
        onCreated={(name) => {
          // Refresh the shared origins cache so the new bucket appears in the
          // list (and everywhere else that reads useBucketOrigins).
          void queryClient.invalidateQueries({ queryKey: qk.backends.origins() });
          setExpandedKey(`real:${name}`);
        }}
      />

      <ApplyDialog
        open={applyOpen}
        section="storage"
        response={applyResponse}
        onApply={confirmApply}
        onCancel={cancelApply}
        loading={applying}
      />
    </div>
  );
}
