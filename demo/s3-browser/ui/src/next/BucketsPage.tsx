import { useEffect, useId, useMemo, useRef, useState, type KeyboardEvent, type ReactNode } from 'react';
import { Link } from 'react-aria-components';
import { useQueryClient, type QueryClient } from '@tanstack/react-query';
import { ConfigConflictError, getSectionVersioned, probeBackendCapability, type AdminConfig, type SectionRead } from '../adminApi';
import { applySection } from '../applySection';
import { atomicWrites, needsAtomicWrites } from '../atomicWrites';
import { bucketEncryptionBody, bucketsWhoseEncryptionChanged, choiceBlocked, confirmFor, describeBucketEncryption, dominantTransition, type ReencryptTransition } from '../bucketEncryption';
import { policyToRow } from '../components/bucketPolicyPayload';
import { BREAKPOINT } from '../components/shared-styles';
import { bucketMismatch, mismatchReason, reasonText } from '../encryptionWitness';
import { isSessionExpired } from '../errorHandling';
import { goneText, isGone } from '../adminFailure';
import { useSessionExpiredOn } from '../hooks/useSessionExpiredOn';
import { withParams } from '../nextUi';
import { busyJobForBucket, type JobRow } from '../jobsView';
import { useAllUsage } from '../queries/bucketScans';
import { useJobs } from '../queries/jobs';
import { useAdminConfig } from '../queries/config';
import { useBackends, useBucketOrigins } from '../queries/backends';
import { useEncryptionWitness } from '../queries/encryptionWitness';
import { qk } from '../queries/keys';
import { createBucket, deleteBucket } from '../s3client';
import { useIsNarrow } from '../useIsNarrow';
import { about, ESTIMATE_NOTE, NOT_SCANNED } from '../usageCounter';
import { formatBytes, quantity } from '../utils';
import { ActionRow, BoxedGroup, EmptyRow, EntryRow, PropertyRow, RadioRows, SelectRow } from '../kit/BoxedList';
import { Button, IconButton } from '../kit/Button';
import { DataTable, type Column } from '../kit/DataTable';
import { Dialog } from '../kit/Dialog';
import { NO_VALUE, type MenuEntry } from '../kit/logic';
import { MenuButton } from '../kit/Menu';
import { PathBar } from '../kit/PathBar';
import { Banner } from '../kit/Shell';
import { LoadingState, Placeholder } from '../kit/StatePage';
import { StatusText } from '../kit/Status';
import { useToast } from '../kit/toastContext';
import { AddPrefixDialog, DeleteBucketDialog, NewBucketDialog } from './BucketDialogs';
import { BucketJobGroup } from './BucketJobs';
import { BucketEncryptionDialog, type Applied } from './EncryptionDialogs';
import { ConversionRow, LegacyKeyGroup } from './EncryptionRows';
import { appliedText, refusalText } from './encryptionView';
import { applyChange, writeFailure } from './encryptionWrite';
import { ReencryptProposalDialog } from './JobStartDialogs';
import { MigrateDialog } from './MigrateDialog';
import { ReencryptDialog } from './ReencryptDialog';
import { useBucketJob } from './useBucketJob';
import { useScanBucket } from './useScanBucket';
import {
  bucketChangeBody,
  bucketMarks,
  bucketRows,
  bucketSortValue,
  compressionChoice,
  compressionValue,
  encryptionExtraRows,
  storedSettings,
  parseBucketsQuery,
  publicPrefixes,
  quotaInput,
  quotaText,
  quotaUseText,
  ratioInput,
  bucketsFooter,
  savingsOf,
  sizeText,
  visibleBuckets,
  type BucketChange,
  type BucketRow,
  type CompressionChoice,
  type PublicMode,
} from './bucketsView';
import { FilterField, LoadFailed } from './ListParts';
import type { ListTarget, WriteAnswer } from './settingWrite';
import { leafCaption, settingsHref } from './settingsNav';
import { useInstantSetting, usePageWrites, type PageWrites } from './useSettingWrite';
import { fieldSentence } from './usersView';
import { healthCauseSentence } from '../plainError';
import { WriteBanner } from './WriteBanner';
import TruncatedName from '../components/TruncatedName';

interface PageProps {
  navigate: (url: string, opts?: { replace?: boolean }) => void;
  onSessionExpired: () => void;
}

type Policy = NonNullable<AdminConfig['bucket_policies']>[string];
type StorageWire = { buckets?: Record<string, Policy | null> };

const LIST_HREF = settingsHref({ page: 'buckets' });
const bucketHref = (name: string) => settingsHref({ page: 'bucket', name });

/** The object count when a scan reconciled the counter: an estimate is never a count. */
const exactCount = (usage: BucketRow['usage'] | undefined) => (usage && !usage.approximate ? usage.object_count : undefined);

/** The reads of both pages: settings, buckets, counters; refetched after every write. */
function useBucketData(onSessionExpired: () => void) {
  const config = useAdminConfig({ onSessionExpired });
  const origins = useBucketOrigins();
  const usage = useAllUsage();
  useSessionExpiredOn(origins.error, onSessionExpired);
  const rows = useMemo(
    () => (config.data && origins.data ? bucketRows(origins.data.buckets, config.data.bucket_policies, usage.data) : null),
    [config.data, origins.data, usage.data],
  );
  const loading = config.isLoading || origins.isLoading;
  const error = config.error ?? origins.error;
  const retry = () => {
    void config.refetch();
    void origins.refetch();
  };
  return { config, origins, rows, loading, error, retry };
}

const refetchBuckets = (qc: QueryClient) =>
  Promise.all([
    qc.invalidateQueries({ queryKey: qk.config() }),
    qc.invalidateQueries({ queryKey: qk.backends.origins() }),
    qc.invalidateQueries({ queryKey: qk.bucketScans.usage() }),
  ]);

/**
 * One change of one bucket's settings: from a fresh read, with its version
 * (If-Match). A change elsewhere between the read and the write is read again
 * once: the change names one field, so it still means the same.
 */
async function writeBucket(qc: QueryClient, name: string, change: BucketChange): Promise<WriteAnswer> {
  for (let attempt = 0; ; attempt++) {
    const read = await getSectionVersioned<StorageWire>('storage');
    const patch = bucketChangeBody(name, read.body.buckets?.[name] ?? undefined, change);
    if (!patch) return {};
    try {
      return await applySection(qc, 'storage', patch, read);
    } catch (e) {
      if (!(e instanceof ConfigConflictError) || attempt > 0) throw e;
    }
  }
}

type PublicState = { mode: PublicMode; prefixes: string[] };

/** The public prefixes of a bucket as a list write: a fresh read must equal what the page showed, then If-Match. */
function prefixTarget(qc: QueryClient, name: string): ListTarget<PublicState> {
  let seen: SectionRead<unknown> | null = null;
  return {
    load: async () => {
      const read = await getSectionVersioned<StorageWire>('storage');
      seen = read;
      const p = read.body.buckets?.[name];
      const s = p ? policyToRow(name, p) : null;
      return { value: { mode: s?.publicMode ?? 'none', prefixes: s ? publicPrefixes(s) : [] }, version: null };
    },
    put: async (value) => {
      const read = await getSectionVersioned<StorageWire>('storage');
      if (!seen || !read.sameVersion(seen)) throw new ConfigConflictError('The storage settings changed', null);
      const patch = bucketChangeBody(name, read.body.buckets?.[name] ?? undefined, value.mode === 'prefixes' ? { field: 'prefixes', prefixes: value.prefixes } : { field: 'public', mode: value.mode });
      return patch ? applySection(qc, 'storage', patch, read) : undefined;
    },
    same: (a, b) => a.mode === b.mode && a.prefixes.join('\n') === b.prefixes.join('\n'),
  };
}

/** The marks of a row in words, joined quietly. */
function Marks({ row, job }: { row: BucketRow; job: JobRow | null }) {
  const marks = bucketMarks(row, job);
  if (marks.length === 0) return <span className="next-quiet">{NO_VALUE}</span>;
  return (
    <span className="next-marks">
      {marks.map((m) => (m.tone === 'neutral' ? <span key={m.label} className="next-quiet">{m.label}</span> : <StatusText key={m.label} tone={m.tone}>{m.label}</StatusText>))}
    </span>
  );
}

/** The work of Delete Bucket: the S3 delete, then the reads again; a refusal throws for the dialog. */
function useDeleteBucket(after: (name: string) => void) {
  const toast = useToast();
  const qc = useQueryClient();
  return async (name: string) => {
    let title = `Bucket ${name} deleted`;
    try {
      await deleteBucket(name);
    } catch (e) {
      // Deleted elsewhere: the sentence, the dialog or page closes, the row goes.
      if (!isGone(e)) throw e;
      title = goneText('bucket');
    }
    after(name);
    void refetchBuckets(qc);
    toast({ title });
  };
}

/** The New Bucket dialog with the reads it needs and the create; it shows once they are loaded, from Settings › Buckets and from the Objects sidebar. */
export function NewBucketFlow({ navigate, onClose, onSessionExpired }: Pick<PageProps, 'navigate' | 'onSessionExpired'> & { onClose: () => void }) {
  const toast = useToast();
  const qc = useQueryClient();
  const { config, rows: all } = useBucketData(onSessionExpired);
  const backends = useBackends();
  if (!all || !backends.data) return null;
  return (
    <NewBucketDialog
      existing={all.map((r) => r.name)}
      backends={backends.data.backends}
      defaultBackend={config.data?.default_backend ?? backends.data.default_backend}
      onClose={onClose}
      onSessionExpired={onSessionExpired}
      create={async (name, on) => {
        await createBucket(name, on);
        await refetchBuckets(qc);
        onClose();
        toast({ title: `Bucket ${name} created` });
        navigate(bucketHref(name));
      }}
    />
  );
}

/** Settings › Buckets: a filtered, sorted table of the buckets; New Bucket… is in the top bar. */
export function BucketsList({ search, navigate, onSessionExpired, creating, onCreatingChange }: PageProps & {
  search: string;
  creating: boolean;
  onCreatingChange: (open: boolean) => void;
}) {
  const { config, rows: all, loading, error, retry } = useBucketData(onSessionExpired);
  const phone = useIsNarrow(BREAKPOINT.phone);
  const [deleting, setDeleting] = useState<string | null>(null);
  const remove = useDeleteBucket(() => setDeleting(null));
  const { q, backend, sort, open } = parseBucketsQuery(search);
  // Active jobs hold their buckets: the list shows the busy state and the progress, as the classic list does.
  const jobs = useJobs().data?.jobs ?? [];
  const rows = useMemo(() => visibleBuckets(all ?? [], q, backend, sort), [all, q, backend, sort]);
  // An old link to a bucket's settings (`?bucket=`) opens its page.
  useEffect(() => {
    if (open && all?.some((r) => r.name === open)) navigate(bucketHref(open), { replace: true });
  }, [open, all, navigate]);

  const setQuery = (next: { q?: string; backend?: string; sort?: typeof sort }) =>
    navigate(withParams(LIST_HREF, { q: (next.q ?? q) || null, backend: (next.backend ?? backend) || null, sort: bucketSortValue(next.sort ?? sort) || null }), { replace: true });

  const columns: Column<BucketRow, 'name' | 'backend' | 'size' | 'saved' | 'marks' | 'menu'>[] = [
    {
      id: 'name',
      label: 'Name',
      sortable: true,
      grow: true,
      render: (r) => {
        const name = (
          <Link href={bucketHref(r.name)} className="next-name">
            <TruncatedName className="kit-mono" text={r.name} />
          </Link>
        );
        if (!phone) return name;
        const job = busyJobForBucket(jobs, r.name);
        const labels = bucketMarks(r, job).map((m) => m.label);
        // The busy mark comes first: the line is cut at 360 px.
        const line = (job ? [labels[0], r.backend, ...labels.slice(1)] : [r.backend, ...labels]).filter(Boolean).join(' · ') || NO_VALUE;
        return (
          <span className="next-lines">
            {name}
            <span className="next-quiet kit-truncate" data-truncate="" title={line}>{line}</span>
          </span>
        );
      },
    },
    ...(phone
      ? []
      : [
          { id: 'backend' as const, label: 'Backend', sortable: true, render: (r: BucketRow) => <span className="next-quiet kit-mono">{r.backend ?? NO_VALUE}</span> },
          { id: 'marks' as const, label: 'Status', render: (r: BucketRow) => <Marks row={r} job={busyJobForBucket(jobs, r.name)} /> },
        ]),
    { id: 'size', label: 'Size', sortable: true, align: 'end', render: (r) => (r.missing ? NO_VALUE : sizeText(r.usage)) },
    ...(phone ? [] : [{ id: 'saved' as const, label: 'Saved', align: 'end' as const, render: (r: BucketRow) => savingsOf(r) ?? NO_VALUE }]),
    {
      id: 'menu',
      label: 'Actions',
      labelHidden: true,
      control: true,
      render: (r) => {
        if (r.missing) return null;
        const sections: MenuEntry[][] = [[{ id: 'delete', label: 'Delete Bucket…', onAction: () => setDeleting(r.name) }]];
        return <MenuButton label={`${r.name} Menu`} icon="more" sections={sections} />;
      },
    },
  ];

  let content;
  if (loading) content = <LoadingState label="Loading the buckets" />;
  else if (!all) content = <LoadFailed title="Buckets Cannot Be Loaded" error={error} onRetry={retry} />;
  else if (all.length === 0)
    content = (
      <Placeholder
        icon="empty"
        title="No Buckets"
        description="A bucket holds objects, with its own public access, quota and compression"
        action={<Button variant="pill" onPress={() => onCreatingChange(true)}>New Bucket…</Button>}
      />
    );
  else
    content = (
      <>
        <FilterField label="Filter buckets" value={q} onChange={(v) => setQuery({ q: v })} />
        {backend && (
          <p className="next-caption">
            {`On backend ${backend}. `}
            <Link className="kit-link" href={withParams(LIST_HREF, { q: q || null, sort: bucketSortValue(sort) || null })}>Show All Backends</Link>
          </p>
        )}
        {rows.length === 0 && !q ? (
          // Only the backend narrows the list: the backend is empty, no filter hides a bucket.
          <Placeholder
            icon="empty"
            title="No Buckets Yet"
            description={`No bucket is stored on ${backend}`}
            action={<Button variant="pill" onPress={() => onCreatingChange(true)}>New Bucket…</Button>}
          />
        ) : rows.length === 0 ? (
          <Placeholder
            icon="search"
            title="No Buckets Match"
            description={`No bucket name contains “${q}”`}
            action={<Button onPress={() => setQuery({ q: '', backend: '' })}>Clear Filter</Button>}
          />
        ) : (
          <>
            <DataTable label="Buckets" columns={columns} rows={rows} rowKey={(r) => r.name} sort={sort} onSort={(next) => setQuery({ sort: next as typeof sort })} />
            <p className="next-caption next-caption--list">{bucketsFooter(rows, all)}</p>
          </>
        )}
      </>
    );

  return (
    <>
      <header className="next-pagehead">
        <div className="next-viewhead">
          <h1 className="next-title" tabIndex={-1}>Buckets</h1>
        </div>
        <p className="next-caption">{leafCaption('storage/buckets')}</p>
      </header>
      <div className="next-stack">{content}</div>
      {creating && <NewBucketFlow navigate={navigate} onClose={() => onCreatingChange(false)} onSessionExpired={onSessionExpired} />}
      <DeleteBucketDialog
        bucket={deleting}
        settings={deleting ? storedSettings(config.data?.bucket_policies, deleting) : undefined}
        counted={exactCount(all?.find((r) => r.name === deleting)?.usage)}
        onCancel={() => setDeleting(null)}
        remove={remove}
        onSessionExpired={onSessionExpired}
      />
    </>
  );
}

/**
 * A text setting: it applies on Enter or when the field is left, Esc puts the
 * stored text back, and a text that is not a value stays with its reason.
 */
function TextSettingRow({ label, stored, setting, check, placeholder, mono, noteId, onProblem }: {
  label: string;
  stored: string;
  setting: { value: string; status: ReactNode; set: (v: string) => Promise<boolean> };
  /** Why the text is not a value, or undefined. */
  check: (text: string) => string | undefined;
  placeholder?: string;
  mono?: boolean;
  noteId: string;
  onProblem: (problem: string | undefined) => void;
}) {
  const [draft, setDraft] = useState<string | null>(null);
  const problem = draft === null ? undefined : check(draft);
  useEffect(() => onProblem(problem), [problem, onProblem]);
  const commit = () => {
    if (draft === null || problem) return;
    const next = draft.trim();
    setDraft(null);
    if (next !== stored) void setting.set(next);
  };
  return (
    <EntryRow
      label={label}
      mono={mono}
      value={draft ?? setting.value}
      onChange={setDraft}
      onBlur={commit}
      onKeyDown={(e: KeyboardEvent<HTMLInputElement>) => {
        if (e.key === 'Enter') commit();
        else if (e.key === 'Escape' && draft !== null) {
          e.stopPropagation();
          setDraft(null);
        }
      }}
      placeholder={placeholder}
      describedBy={noteId}
      isInvalid={Boolean(problem)}
      end={<span className="kit-row__status" role="status">{setting.status}</span>}
    />
  );
}

/** A caption that says a field's problem, else its note; the status of a change is in its own live line. */
function Caption({ problem, note, status }: { problem?: string; note?: string | null; status?: ReactNode }) {
  return (
    <>
      {problem ? <StatusText tone="bad">{problem}</StatusText> : note}
      {status !== undefined && <span role="status"> {status}</span>}
    </>
  );
}

const PUBLIC_OPTIONS: Array<{ value: PublicMode; label: string; subtitle: string }> = [
  { value: 'none', label: 'Private', subtitle: 'Only signed requests can read' },
  { value: 'entire', label: 'Entire bucket', subtitle: 'Anyone can read and list every object, with no credentials' },
  { value: 'prefixes', label: 'Specific prefixes', subtitle: 'Anyone can read and list the objects below the prefixes' },
];

/** One scalar of one bucket: it applies at once; a null change sends nothing. */
function useBucketSetting<V>(name: string, page: PageWrites, stored: V, toChange: (v: V) => BucketChange | null, failText: string) {
  const qc = useQueryClient();
  return useInstantSetting<V>(stored, page, async (v) => {
    const change = toChange(v);
    if (!change) return null;
    const answer = await writeBucket(qc, name, change);
    await refetchBuckets(qc);
    return answer;
  }, failText);
}

/** Settings › Buckets › one bucket: Public Access, Storage, Compression, Delete. */
export function BucketDetail({ name, navigate, onSessionExpired }: PageProps & { name: string }) {
  const toast = useToast();
  const { config, rows, loading, error, retry } = useBucketData(onSessionExpired);
  const witness = useEncryptionWitness();
  // A deleted bucket: its page goes back to the list.
  const page = usePageWrites(onSessionExpired, () => {
    retry();
    navigate(LIST_HREF, { replace: true });
  });
  const row = rows?.find((r) => r.name === name);
  const qc = useQueryClient();
  const s = row?.settings;
  const [adding, setAdding] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [checking, setChecking] = useState(false);
  const [migrating, setMigrating] = useState(false);
  const [reencrypting, setReencrypting] = useState(false);
  const [encrypting, setEncrypting] = useState<'change' | 'rotate' | null>(null);
  const [proposal, setProposal] = useState<{ transition: ReencryptTransition } | null>(null);
  const backends = useBackends();
  const job = useBucketJob(name, () => void refetchBuckets(qc));
  const scan = useScanBucket(onSessionExpired);
  const [problems, setProblems] = useState<Record<string, string | undefined>>({});
  const notes = { pub: useId(), quota: useId(), ratio: useId(), alias: useId(), migrate: useId(), reencrypt: useId(), enc: useId(), rotate: useId() };
  const report = useMemo(() => {
    const at = (k: string) => (p: string | undefined) => setProblems((cur) => (cur[k] === p ? cur : { ...cur, [k]: p }));
    return { quota: at('quota'), ratio: at('ratio'), alias: at('alias') };
  }, []);
  const remove = useDeleteBucket(() => {
    setDeleting(false);
    // Back must not land on the page of a deleted bucket.
    navigate(LIST_HREF, { replace: true });
  });

  const stored = s?.publicMode ?? 'none';
  const [askingEntire, setAskingEntire] = useState(false);
  const entireConfirmed = useRef(false);
  const publicMode = useBucketSetting<PublicMode>(name, page, stored, (m) => {
    if (m === 'prefixes') {
      setAdding(true);
      return null;
    }
    if (m === 'entire' && !entireConfirmed.current) {
      setAskingEntire(true);
      return null;
    }
    return { field: 'public', mode: m };
  }, 'The proxy did not change public access');
  const compression = useBucketSetting<CompressionChoice>(name, page, compressionChoice(s?.compression ?? null), (c) => ({ field: 'compression', value: compressionValue(c) }), 'The proxy did not change compression');
  const quota = useBucketSetting<string>(name, page, quotaText(s?.quota_bytes ?? null), (t) => {
    const r = quotaInput(t);
    return r.ok ? { field: 'quota', value: r.bytes } : null;
  }, 'The proxy did not change the quota');
  const ratio = useBucketSetting<string>(name, page, s?.max_delta_ratio == null ? '' : String(s.max_delta_ratio), (t) => {
    const r = ratioInput(t);
    return r.ok ? { field: 'ratio', value: r.ratio } : null;
  }, 'The proxy did not change the cutoff');
  const alias = useBucketSetting<string>(name, page, s?.alias ?? '', (t) => ({ field: 'alias', value: t }), 'The proxy did not change the real name');

  if (loading) return <LoadingState label="Loading the bucket" heading={name} />;
  if (!rows) return <LoadFailed title="Buckets Cannot Be Loaded" error={error} onRetry={retry} />;
  if (!row || !s) {
    return (
      <Placeholder
        level={1}
        icon="warning"
        title={`No Bucket Named “${name}”`}
        description="It does not exist, or it was deleted"
        action={<Link className="kit-btn kit-btn--pill" href={LIST_HREF}>Show All Buckets</Link>}
      />
    );
  }

  const prefixes = publicPrefixes(s);
  const target = prefixTarget(qc, name);
  const seen = { value: { mode: s.publicMode, prefixes } as PublicState, version: null };
  const listOpts = (failText: string) => ({
    failText,
    conflictText: `This change is not saved: the public access of ${name} changed in another tab or by another admin`,
    goneText: 'The prefix changed or was removed in the meantime, so nothing was saved',
    done: () => refetchBuckets(qc),
  });
  const addPrefix = async (p: string) => {
    const ok = await page.list(target, seen, (cur): PublicState | null => (cur.prefixes.includes(p) ? null : { mode: 'prefixes', prefixes: [...cur.prefixes, p] }), { ...listOpts('The proxy did not add the prefix'), inDialog: true });
    setAdding(false);
    if (ok) toast({ title: `${p} is public` });
  };
  const removePrefix = async (p: string) => {
    const after = prefixes.filter((x) => x !== p);
    const ok = await page.list(target, seen, (cur): PublicState | null => (cur.prefixes.includes(p) ? { mode: 'prefixes', prefixes: cur.prefixes.filter((x) => x !== p) } : null), listOpts('The proxy did not remove the prefix'));
    if (!ok) return;
    toast({
      title: after.length === 0 ? `${p} removed: the bucket is private` : `${p} removed`,
      action: {
        label: 'Undo',
        undo: true,
        onAction: () =>
          void page
            .list(target, { value: { mode: after.length ? 'prefixes' : 'none', prefixes: after } as PublicState, version: null }, (cur): PublicState => ({ mode: 'prefixes', prefixes: [...cur.prefixes, p] }), listOpts('The proxy did not restore the prefix'))
            .then((back) => back && toast({ title: `${p} is public again` })),
      },
    });
  };

  const checkAgain = async () => {
    if (!row.backend) return;
    setChecking(true);
    try {
      const r = await probeBackendCapability(row.backend);
      toast({ title: fieldSentence(r.probe_result) });
      await refetchBuckets(qc);
    } catch (e) {
      if (isSessionExpired(e)) onSessionExpired();
      else toast({ title: 'The check did not run. Try again' });
    } finally {
      setChecking(false);
    }
  };

  const enc = describeBucketEncryption(row.effective);
  const eff = row.effective ?? null;
  // The verdict of the bucket's own backend wins over the backend list's.
  const capability = eff ? (eff.capability ?? backends.data?.backends.find((x) => x.name === eff.backend)?.capability) : undefined;
  const ownKey = eff !== null && eff.source === 'bucket' && eff.mode === 'aes256-gcm-proxy' && eff.has_key;
  const rotateReason = eff ? (choiceBlocked(eff, 'off') ?? needsAtomicWrites(eff.backend, atomicWrites(capability))) : null;
  const encReason = eff?.key_env ? `The bucket key comes from the environment variable ${eff.key_env}. Change it in the deployment, not here` : null;

  /** After the write: the toast, the page banner, fresh lists, then the offer of a re-encrypt when the bucket's setting changed. */
  const encryptionApplied = async (a: Applied & { converting: boolean }) => {
    const before = eff;
    setEncrypting(null);
    page.report(a.answer);
    toast({ title: appliedText(name, a.started, a.withoutJob) });
    await refetchBuckets(qc);
    const after = qc.getQueryData<{ buckets: Array<{ name: string; effective_encryption?: typeof eff }> }>(qk.backends.origins())?.buckets.find((o) => o.name === name)?.effective_encryption ?? null;
    // The apply started the conversion (window and job): nothing to offer. The answer says so; a refetch cannot, because a small conversion can end before it.
    if (a.converting || after?.conversion?.run) return;
    const changed = bucketsWhoseEncryptionChanged([{ name, effective_encryption: before }], [{ name, effective_encryption: after }]);
    if (changed.length > 0) setProposal({ transition: dominantTransition(changed) });
  };

  /** Clear Legacy Key of this bucket: null when done, else the sentence that says why not. */
  const clearLegacy = async (): Promise<string | null> => {
    if (!eff) return null;
    const change = { kind: 'clear-legacy' } as const;
    try {
      const res = await applyChange(qc, () => bucketEncryptionBody(name, eff, change), confirmFor(name, eff, change));
      if (!res.ok) return refusalText(res.error);
      page.report(res);
      qc.removeQueries({ queryKey: qk.backends.legacyKeyUsage(eff.backend, name) });
      toast({ title: `Legacy key cleared on bucket ${name}` });
      await refetchBuckets(qc);
      return null;
    } catch (e) {
      if (!isSessionExpired(e)) return writeFailure(e, 'The proxy did not clear the legacy key');
      onSessionExpired();
      return null;
    }
  };
  const witnessMismatch = config.data ? bucketMismatch(witness.data?.mismatches ?? [], config.data, name, row.effective?.backend ?? row.backend) : null;
  const globalRatio = config.data?.max_delta_ratio ?? 0.75;
  const globalOn = globalRatio > 0;
  const savings = savingsOf(row);
  // A move needs a known holder, another backend, and the job list (one active job per bucket).
  const canMigrate = !row.missing && Boolean(row.backend) && (backends.data?.backends.length ?? 0) > 1 && job.loaded;
  // The server says when a re-encrypt has objects to change (classic: the same flag, and no job on the bucket).
  const reencryptable = row.effective?.reencrypt && job.loaded ? row.effective : null;
  const sizeBelow = row.usage
    ? [`${about(row.usage)}${formatBytes(row.usage.stored_bytes)} stored`, savings, quantity(row.usage.object_count, 'object'), row.usage.approximate ? NOT_SCANNED : null].filter(Boolean).join(' · ') + (row.usage.approximate ? `. ${ESTIMATE_NOTE}` : '')
    : 'A scan measures the size and the objects of the bucket';
  const scanning = scan.isPending || row.scanning;

  return (
    <>
      <WriteBanner page={page} />
      {row.missing && <Banner>{`No bucket named ${name} exists. These settings apply when it is created`}</Banner>}
      {row.readOnly && (
        <Banner action={row.backend ? <Button onPress={() => void checkAgain()} isPending={checking}>{checking ? 'Checking…' : 'Check Again'}</Button> : undefined}>
          {fieldSentence(row.readOnly)}
        </Banner>
      )}
      {row.unavailable && <Banner>{`The backend of this bucket does not answer. ${healthCauseSentence(row.unavailable)}`}</Banner>}
      {witnessMismatch && <Banner>{`Writes are refused on this instance. ${reasonText(mismatchReason(witnessMismatch))}`}</Banner>}
      <header className="next-pagehead">
        <PathBar crumbs={[{ label: 'Buckets', href: LIST_HREF }, { label: name, href: bucketHref(name) }]} />
        <div className="next-viewhead">
          <h1 className="next-title kit-mono" tabIndex={-1}>{name}</h1>
        </div>
        {row.backend && <p className="next-caption">{`On backend ${row.backend}`}</p>}
      </header>

      <BoxedGroup level={2} title="Public Access" captionId={notes.pub} caption={<Caption note={s.publicMode === 'none' ? 'Public access needs no credentials. Use it for downloads that anyone may read' : 'Every read is anonymous here: the access rules of users do not apply to it'} status={publicMode.status} />}>
        <RadioRows label="Public Access" value={publicMode.value} onChange={(m) => void publicMode.set(m)} options={PUBLIC_OPTIONS} isPending={publicMode.isPending} />
      </BoxedGroup>

      {s.publicMode === 'prefixes' && (
        <BoxedGroup level={2} title="Public Prefixes">
          {prefixes.length === 0 && <EmptyRow>No prefixes</EmptyRow>}
          {prefixes.map((p) => (
            <PropertyRow key={p} label={p} mono action={<IconButton label={`Remove ${p}`} icon="dash" onPress={() => void removePrefix(p)} />} />
          ))}
          <ActionRow icon="add" label="Add Prefix…" onPress={() => setAdding(true)} />
        </BoxedGroup>
      )}

      <BucketJobGroup name={name} active={job.active} last={job.last} stale={job.stale} onSessionExpired={onSessionExpired} />

      <BoxedGroup level={2} title="Storage" captionId={notes.quota} caption={<Caption problem={problems.quota} note={quotaUseText(s.quota_bytes, row.usage) ?? 'With a quota, an upload that goes past it is refused'} />}>
        <PropertyRow label="Backend" mono value={row.backend ?? NO_VALUE} />
        {!row.missing && (
          <PropertyRow
            label="Size"
            value={sizeText(row.usage)}
            below={sizeBelow}
            action={
              !row.unavailable && (!row.usage || row.usage.approximate) ? (
                <Button onPress={() => scan.mutate(name)} isPending={scanning}>
                  {scanning ? 'Scanning…' : 'Scan Bucket'}
                </Button>
              ) : undefined
            }
          />
        )}
        {s.replication_target_only && <PropertyRow label="Replication Target Only" below="Only replication writes here; a client write is refused. Set it in the YAML configuration" />}
        <TextSettingRow label="Quota in GiB" stored={quotaText(s.quota_bytes)} setting={quota} check={(t) => (quotaInput(t).ok ? undefined : (quotaInput(t) as { error: string }).error)} placeholder="No quota" mono noteId={notes.quota} onProblem={report.quota} />
      </BoxedGroup>

      {/* A name with no bucket has no encryption state: the group makes no claim. */}
      {!row.missing && (
        <BoxedGroup level={2} title="Encryption" captionId={notes.enc} caption={encReason ?? (eff ? undefined : enc.tooltip)}>
          <PropertyRow label="New Writes" value={enc.label} />
          {encryptionExtraRows(row.effective).map((r) => (
            <PropertyRow key={r.label} label={r.label} value={r.value} mono={r.label !== 'ETags'} />
          ))}
          {eff?.conversion?.run && <ConversionRow bucket={name} view={eff.conversion} backend={eff.backend} capability={capability} legacyKey={Boolean(eff.legacy_key_id)} onSessionExpired={onSessionExpired} />}
          {eff && !eff.key_env && <ActionRow label="Change Encryption…" onPress={() => setEncrypting('change')} />}
          {eff && ownKey && !eff.key_env && (
            <ActionRow label="Rotate Key…" onPress={() => setEncrypting('rotate')} isDisabled={rotateReason !== null} describedBy={rotateReason ? notes.rotate : undefined} />
          )}
        </BoxedGroup>
      )}
      {eff && ownKey && !eff.key_env && rotateReason && <p id={notes.rotate} className="next-caption">{rotateReason}</p>}
      {eff && eff.source === 'bucket' && eff.legacy_key_id && (
        <LegacyKeyGroup owner={`bucket ${name}`} backend={eff.backend} bucket={name} legacyKeyId={eff.legacy_key_id} readOnly={Boolean(eff.key_env)} clear={clearLegacy} />
      )}

      {reencryptable && (
        <BoxedGroup level={2} captionId={notes.reencrypt} caption={job.active ? 'A job runs on this bucket: wait for it to end, or stop it' : 'Rewrites the stored objects that do not match the encryption setting'}>
          <ActionRow label="Re-Encrypt Bucket…" onPress={() => setReencrypting(true)} isDisabled={Boolean(job.active)} describedBy={notes.reencrypt} />
        </BoxedGroup>
      )}
      {canMigrate && (
        <BoxedGroup level={2} captionId={notes.migrate} caption={job.active ? 'A job runs on this bucket: wait for it to end, or stop it' : 'Moves the objects to another backend and switches the bucket there'}>
          <ActionRow label="Migrate Bucket…" onPress={() => setMigrating(true)} isDisabled={Boolean(job.active)} describedBy={notes.migrate} />
        </BoxedGroup>
      )}

      <BoxedGroup
        level={2}
        title="Compression"
        captionId={notes.ratio}
        caption={<Caption problem={problems.ratio} note={s.compression === false ? 'Objects are stored whole' : 'A delta is kept only when it is smaller than this part of the object; else the object is stored whole'} />}
      >
        <SelectRow
          title="Compression"
          value={compression.value}
          onChange={(c) => void compression.set(c)}
          status={<span role="status">{compression.status}</span>}
          options={[
            { value: 'inherit', label: `Default (${globalOn ? 'on' : 'off'})` },
            { value: 'on', label: 'On' },
            { value: 'off', label: 'Off' },
          ]}
        />
        {s.compression !== false && (
          <TextSettingRow
            label="Delta Size Cutoff"
            stored={s.max_delta_ratio == null ? '' : String(s.max_delta_ratio)}
            setting={ratio}
            check={(t) => (ratioInput(t).ok ? undefined : (ratioInput(t) as { error: string }).error)}
            placeholder={`${globalRatio} (the proxy default)`}
            mono
            noteId={notes.ratio}
            onProblem={report.ratio}
          />
        )}
      </BoxedGroup>

      <BoxedGroup level={2} title="Advanced" captionId={notes.alias} caption={<Caption problem={problems.alias} note="The bucket on the backend that holds the objects. A change does not move them" />}>
        <TextSettingRow label="Real Name on Backend" stored={s.alias} setting={alias} check={() => undefined} placeholder={`Same as the name (${name})`} mono noteId={notes.alias} onProblem={report.alias} />
      </BoxedGroup>

      {!row.missing && (
        <BoxedGroup level={2}>
          <ActionRow label="Delete Bucket…" destructive onPress={() => setDeleting(true)} />
        </BoxedGroup>
      )}

      {migrating && backends.data && (
        <MigrateDialog
          bucket={row}
          backends={backends.data.backends}
          onClose={() => setMigrating(false)}
          onSessionExpired={onSessionExpired}
          onStarted={async (target) => {
            await refetchBuckets(qc);
            setMigrating(false);
            toast({ title: `Migration of ${name} to ${target} started` });
          }}
        />
      )}
      {reencrypting && reencryptable && (
        <ReencryptDialog
          bucket={name}
          effective={reencryptable}
          onClose={() => setReencrypting(false)}
          onSessionExpired={onSessionExpired}
          onStarted={async () => {
            setReencrypting(false);
            toast({ title: `Re-encryption of ${name} started` });
          }}
        />
      )}
      {encrypting && eff && (
        <BucketEncryptionDialog bucket={name} eff={eff} capability={capability} intent={encrypting} onClose={() => setEncrypting(null)} onApplied={(a) => void encryptionApplied(a)} onSessionExpired={onSessionExpired} />
      )}
      {proposal && (
        <ReencryptProposalDialog buckets={[name]} transition={proposal.transition} onClose={() => setProposal(null)} onSessionExpired={onSessionExpired} />
      )}
      <Dialog
        isOpen={askingEntire}
        title={`Make ${name} Public?`}
        destructive
        target={{ kind: 'Bucket', name }}
        actionLabel="Make Bucket Public"
        busyLabel="Saving…"
        onCancel={() => setAskingEntire(false)}
        onAction={async () => {
          entireConfirmed.current = true;
          await publicMode.set('entire');
          entireConfirmed.current = false;
          setAskingEntire(false);
        }}
      >
        <p>Anyone on the internet can then read and list every object in this bucket, with no credentials.</p>
      </Dialog>
      {adding && <AddPrefixDialog bucket={name} existing={prefixes} add={addPrefix} onClose={() => setAdding(false)} onSessionExpired={onSessionExpired} />}
      <DeleteBucketDialog
        bucket={deleting ? name : null}
        settings={storedSettings(config.data?.bucket_policies, name)}
        counted={exactCount(row.usage)}
        onCancel={() => setDeleting(false)}
        remove={remove}
        onSessionExpired={onSessionExpired}
      />
    </>
  );
}
