import { useQueryClient } from '@tanstack/react-query';
import { useId, useMemo, useRef, useState, type ReactNode } from 'react';
import { startBackfillMetadata, startReencrypt } from '../adminApi';
import { isSessionExpired } from '../errorHandling';
import { healRows, keepFailed, reencryptRows, searchRows, type PickRow } from '../jobPick';
import { useBucketOrigins } from '../queries/backends';
import { qk } from '../queries/keys';
import { ActionDialog } from '../kit/ActionDialog';
import { BoxedGroup, CheckRow, CheckRows, EmptyRow, EntryRow } from '../kit/BoxedList';
import { LoadingState } from '../kit/StatePage';
import { Paragraphs } from '../kit/Paragraphs';
import { useToast } from '../kit/toastContext';
import type { ReencryptTransition } from '../bucketEncryption';
import { Callout, DialogStatus, LinkedText, Note } from './DialogParts';
import { proposalExplain, PROPOSAL_TITLE, proposalWhile } from './jobStartView';
import { failureSentence } from './errorText';
import {
  actionLabel,
  emptyListText,
  HEAL_EXPLAIN,
  HEAL_REFERENCE_NOTE,
  HEAL_REFRESH_NOTE,
  HEAL_REFRESH_TITLE,
  HEAL_WHILE,
  REENCRYPT_PICK_EXPLAIN,
  REENCRYPT_PICK_WHILE,
  refusalLine,
  skippedText,
  startedText,
} from './jobStartView';

type Job = 'heal' | 'reencrypt';
interface Refusal {
  bucket: string;
  error: string;
}

/** The buckets a job can start on: a search and the checked list. Enter in the search never starts the job. */
function BucketPicker({ rows, job, selected, onChange, note, searchable = true }: {
  rows: PickRow[];
  searchable?: boolean;
  job: Job;
  selected: string[];
  onChange: (next: string[]) => void;
  note?: string | null;
}) {
  const label = useId();
  const [search, setSearch] = useState('');
  const visible = searchRows(rows, search);
  return (
    <BoxedGroup title="Buckets" captionId={label} caption={[selected.length === 0 ? 'Nothing is selected until you choose it' : `${selected.length} of ${rows.length} selected`, note].filter(Boolean).join('. ')}>
      {searchable && rows.length > 0 && (
        <EntryRow
          label="Search Buckets"
          value={search}
          onChange={setSearch}
          placeholder="A bucket or a backend"
          onKeyDown={(e) => {
            if (e.key === 'Enter') e.preventDefault();
          }}
        />
      )}
      {visible.length === 0 ? (
        <EmptyRow>{emptyListText(rows.length, job)}</EmptyRow>
      ) : (
        <CheckRows
          labelledBy={label}
          value={selected}
          onChange={onChange}
          options={visible.map((r) => ({ value: r.bucket, label: r.bucket, subtitle: r.setting ? `on ${r.backend} · ${r.setting}` : r.backend ? `on ${r.backend}` : undefined }))}
        />
      )}
    </BoxedGroup>
  );
}

/** What a start answered: toast the started buckets, keep the failed ones selected, show every refusal in the dialog. */
function useStart(job: Job, onClose: () => void, onSessionExpired: () => void) {
  const qc = useQueryClient();
  const toast = useToast();
  const [busy, setBusy] = useState(false);
  const [refusals, setRefusals] = useState<Refusal[]>([]);
  const [error, setError] = useState<string | null>(null);
  // A second Enter or press while the request runs sends nothing.
  const sending = useRef(false);
  const run = async (send: () => Promise<{ started: Array<{ bucket: string }>; errors: Refusal[] }>, selected: string[], keep: (next: string[]) => void) => {
    if (sending.current || selected.length === 0) return;
    sending.current = true;
    setBusy(true);
    setError(null);
    setRefusals([]);
    try {
      const res = await send();
      await qc.invalidateQueries({ queryKey: qk.jobs.all() });
      if (res.started.length > 0) toast({ title: startedText(job, res.started.map((s) => s.bucket)) });
      if (res.errors.length === 0) {
        onClose();
        return;
      }
      setRefusals(res.errors);
      keep(keepFailed(selected, res.errors));
    } catch (e) {
      if (isSessionExpired(e)) onSessionExpired();
      else setError(failureSentence(e, job === 'heal' ? 'The proxy did not start the metadata job' : 'The proxy did not start the re-encryption'));
    }
    sending.current = false;
    setBusy(false);
  };
  return { busy, refusals, error, run };
}

function Refusals({ list, job }: { list: Refusal[]; job: Job }) {
  if (list.length === 0) return null;
  return (
    <div role="alert" className="next-dialog-note kit-dialog__error">
      <p>{job === 'heal' ? 'The job did not start for:' : 'The re-encryption did not start for:'}</p>
      <ul>
        {list.map((e) => (
          <li key={e.bucket}>
            <LinkedText text={refusalLine(e)} />
          </li>
        ))}
      </ul>
    </div>
  );
}

function Listing({ loading, failed, children }: { loading: boolean; failed: unknown; children: ReactNode }) {
  if (loading) return <LoadingState label="Loading the buckets" />;
  if (failed) return <Note role="alert" error>{failureSentence(failed, 'The proxy did not list the buckets')}</Note>;
  return <>{children}</>;
}

/** Heal Metadata: the classic dialog's request (startBackfillMetadata) for the checked buckets. */
export function HealMetadataDialog({ onClose, onSessionExpired }: { onClose: () => void; onSessionExpired: () => void }) {
  const origins = useBucketOrigins();
  const rows = useMemo(() => healRows(origins.data?.buckets ?? []), [origins.data]);
  const [selected, setSelected] = useState<string[]>([]);
  const [refresh, setRefresh] = useState(false);
  const { busy, refusals, error, run } = useStart('heal', onClose, onSessionExpired);
  return (
    <ActionDialog
      title="Heal Metadata"
      onEscape={onClose}
      cancel={{ label: 'Cancel', onPress: onClose }}
      action={{ label: actionLabel('heal', selected.length), isDisabled: selected.length === 0, isPending: busy, onPress: () => void run(() => startBackfillMetadata(selected, refresh), selected, setSelected) }}
    >
      <Paragraphs className="next-dialog-note" text={HEAL_EXPLAIN} />
      <Note>{HEAL_REFERENCE_NOTE}</Note>
      <Callout>{HEAL_WHILE}</Callout>
      <BoxedGroup>
        <CheckRow title={HEAL_REFRESH_TITLE} subtitle={HEAL_REFRESH_NOTE} isSelected={refresh} onChange={setRefresh} />
      </BoxedGroup>
      <Listing loading={origins.isLoading} failed={origins.error}>
        <BucketPicker rows={rows} job="heal" selected={selected} onChange={setSelected} />
      </Listing>
      <Refusals list={refusals} job="heal" />
      <DialogStatus busy={busy} busyText="Starting the metadata job…" error={error} />
    </ActionDialog>
  );
}

/** Re-Encrypt Buckets: the classic Jobs-page dialog (startReencrypt, no options) for the checked buckets. */
export function ReencryptBucketsDialog({ onClose, onSessionExpired }: { onClose: () => void; onSessionExpired: () => void }) {
  const origins = useBucketOrigins();
  const { rows, skipped } = useMemo(() => reencryptRows(origins.data?.buckets ?? []), [origins.data]);
  const [selected, setSelected] = useState<string[]>([]);
  const { busy, refusals, error, run } = useStart('reencrypt', onClose, onSessionExpired);
  return (
    <ActionDialog
      title="Re-Encrypt Buckets"
      onEscape={onClose}
      cancel={{ label: 'Cancel', onPress: onClose }}
      action={{ label: actionLabel('reencrypt', selected.length), isDisabled: selected.length === 0, isPending: busy, onPress: () => void run(() => startReencrypt(selected), selected, setSelected) }}
    >
      <Paragraphs className="next-dialog-note" text={REENCRYPT_PICK_EXPLAIN} />
      <Callout>{REENCRYPT_PICK_WHILE}</Callout>
      <Listing loading={origins.isLoading} failed={origins.error}>
        <BucketPicker rows={rows} job="reencrypt" selected={selected} onChange={setSelected} note={skippedText(skipped)} />
      </Listing>
      <Refusals list={refusals} job="reencrypt" />
      <DialogStatus busy={busy} busyText="Starting the re-encryption…" error={error} />
    </ActionDialog>
  );
}

/**
 * The offer after an encryption change: a re-encrypt of the buckets whose
 * setting changed, preselected. Later closes it; the manual action stays on
 * the bucket page and on the Jobs page.
 */
export function ReencryptProposalDialog({ buckets, transition, backendName, onClose, onSessionExpired }: {
  buckets: string[];
  transition: ReencryptTransition;
  backendName?: string;
  onClose: () => void;
  onSessionExpired: () => void;
}) {
  const rows = useMemo(() => buckets.map((bucket) => ({ bucket, backend: '' })), [buckets]);
  const [selected, setSelected] = useState<string[]>(buckets);
  const { busy, refusals, error, run } = useStart('reencrypt', onClose, onSessionExpired);
  return (
    <ActionDialog
      title={PROPOSAL_TITLE[transition]}
      onEscape={onClose}
      cancel={{ label: 'Later', onPress: onClose }}
      action={{ label: actionLabel('reencrypt', selected.length), isDisabled: selected.length === 0, isPending: busy, onPress: () => void run(() => startReencrypt(selected), selected, setSelected) }}
    >
      <Note>{proposalExplain(transition, backendName)}</Note>
      <Callout>{proposalWhile(transition)}</Callout>
      <BucketPicker rows={rows} job="reencrypt" selected={selected} onChange={setSelected} searchable={false} />
      <Refusals list={refusals} job="reencrypt" />
      <DialogStatus busy={busy} busyText="Starting the re-encryption…" error={error} />
    </ActionDialog>
  );
}
