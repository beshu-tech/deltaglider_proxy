import { useQueryClient } from '@tanstack/react-query';
import { useId, useState } from 'react';
import { Link } from 'react-aria-components';
import { LEGACY_KEY_SCAN_LIMIT, probeBackendCapability, startReencrypt, type BackendCapabilityVerdict, type ConversionView } from '../adminApi';
import { resumeBlockedReason } from '../atomicWrites';
import { isSessionExpired } from '../errorHandling';
import { usageSummary } from '../legacyKeyUsage';
import { useLegacyKeyUsage } from '../queries/backends';
import { qk } from '../queries/keys';
import { adoptedText, conversionRowState, runId } from '../conversionView';
import { withParams } from '../nextUi';
import { ActionRow, BoxedGroup, CheckRow, PropertyRow } from '../kit/BoxedList';
import { Button } from '../kit/Button';
import { Dialog } from '../kit/Dialog';
import { StatusText } from '../kit/Status';
import { useToast } from '../kit/toastContext';
import { clearLegacyAsk, conversionLine } from './encryptionView';
import { failureToast, failureText, failureSentence } from './errorText';
import { settingsHref } from './settingsNav';
import { fieldSentence } from './usersView';

const jobHref = (id: number) => withParams(settingsHref({ page: 'jobs' }), { job: runId(id) });

/** Check Again: a fresh probe of the backend; the lists refresh after it. */
export function CheckAgainButton({ backend, onSessionExpired }: { backend: string; onSessionExpired: () => void }) {
  const qc = useQueryClient();
  const toast = useToast();
  const [busy, setBusy] = useState(false);
  return (
    <Button
      isPending={busy}
      onPress={() => {
        setBusy(true);
        void probeBackendCapability(backend)
          .then(async (r) => {
            toast({ title: fieldSentence(r.probe_result) });
            await qc.invalidateQueries({ queryKey: qk.backends.list() });
          })
          .catch((e) => {
            if (isSessionExpired(e)) onSessionExpired();
            else toast(failureToast(failureText(e, `The proxy could not check ${backend}`)));
          })
          .finally(() => setBusy(false));
      }}
    >
      {busy ? 'Checking…' : 'Check Again'}
    </Button>
  );
}

/** One conversion of a bucket to encryption: its state, View Run and Resume. Resume is a job request, so it also works when an env variable sets the key. */
export function ConversionRow({ bucket, view, backend, capability, legacyKey = false, onSessionExpired }: {
  bucket: string;
  /** The backend keeps a decrypt-only legacy key: the waiting objects are under it. */
  legacyKey?: boolean;
  view: ConversionView;
  backend?: string;
  capability?: BackendCapabilityVerdict;
  onSessionExpired: () => void;
}) {
  const qc = useQueryClient();
  const toast = useToast();
  const [asking, setAsking] = useState(false);
  const [purge, setPurge] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const note = useId();
  const state = conversionRowState(view);
  if (!state) return null;
  const blocked = resumeBlockedReason(backend, capability);
  const ask = Boolean(view.versioned || view.versioning_error);

  const resume = async (purgeVersions: boolean): Promise<string | null> => {
    setBusy(true);
    setError(null);
    try {
      const r = await startReencrypt([bucket], { purgePlaintextVersions: purgeVersions, openWindow: true });
      const refused = r.errors[0]?.error;
      void qc.invalidateQueries({ queryKey: qk.jobs.all() });
      await qc.invalidateQueries({ queryKey: qk.backends.origins() });
      if (refused) {
        const text = fieldSentence(refused);
        setError(text);
        return text;
      }
      toast({ title: `Conversion of ${bucket} resumed` });
      return null;
    } catch (e) {
      if (isSessionExpired(e)) {
        onSessionExpired();
        return null;
      }
      const text = failureSentence(e, `The conversion of ${bucket} could not be resumed`);
      setError(text);
      return text;
    } finally {
      setBusy(false);
    }
  };

  const job = view.job_on_this_node;
  const below = (
    <span className="next-lines">
      <span>{conversionLine(state, legacyKey)}</span>
      {state.jobId !== null && <Link className="kit-link" href={jobHref(state.jobId)}>View Run</Link>}
      {view.adopted_after_cutoff > 0 && <span>{adoptedText(view.adopted_after_cutoff)}{job ? ' (see the run)' : ''}</span>}
      {blocked && state.kind !== 'running' && <span id={note}>{blocked}</span>}
      {error && <StatusText tone="bad">{error}</StatusText>}
    </span>
  );
  return (
    <>
      <PropertyRow
        label={bucket}
        mono
        below={below}
        action={
          state.kind === 'running' ? undefined : (
            <Button
              isDisabled={Boolean(blocked)}
              isPending={busy}
              aria-label={`Resume the conversion of ${bucket}`}
              aria-describedby={blocked ? note : undefined}
              onPress={() => {
                if (!ask) return void resume(false);
                setPurge(false);
                setAsking(true);
              }}
            >
              Resume
            </Button>
          )
        }
      />
      <Dialog
        isOpen={asking}
        title={`Resume the Conversion of ${bucket}?`}
        actionLabel="Resume"
        busyLabel="Resuming…"
        onCancel={() => {
          setAsking(false);
          setPurge(false);
        }}
        onAction={async () => {
          const text = await resume(purge);
          if (!text) setAsking(false);
          return text;
        }}
      >
        <p>
          {view.versioning_error
            ? `The proxy could not read whether the backend keeps old versions of bucket ${bucket}: ${fieldSentence(view.versioning_error)}. If it keeps them, the job encrypts the current objects, and their old unencrypted versions stay on the backend`
            : `The backend keeps old versions of bucket ${bucket}. The job encrypts the current objects; their old unencrypted versions stay on the backend`}
        </p>
        <CheckRow title="Also delete the old unencrypted versions" subtitle="This cannot be undone. Encrypted versions and current objects are kept" isSelected={purge} onChange={setPurge} />
      </Dialog>
    </>
  );
}

/**
 * The decrypt-only legacy key of a backend or of one bucket's own block:
 * Check Usage runs the server's scan, and Clear Legacy Key is on only when
 * the scan finds nothing that still needs the key.
 */
export function LegacyKeyGroup({ owner, backend, bucket, legacyKeyId, readOnly, clear }: {
  /** "backend hetzner-fsn1" or "bucket releases". */
  owner: string;
  backend: string;
  bucket?: string;
  /** The legacy key id the site holds now; a check of another id does not count. */
  legacyKeyId: string;
  readOnly: boolean;
  /** The write that drops the key: null when done, else the sentence that says why not. */
  clear: () => Promise<string | null>;
}) {
  const usage = useLegacyKeyUsage(backend, bucket);
  const [asking, setAsking] = useState(false);
  // A cached check of an older key id says nothing about the key held now.
  const u = usage.data?.legacy_key_id === legacyKeyId ? usage.data : undefined;
  const note = useId();
  const status = usage.isFetching
    ? 'Checking which objects still use the legacy key…'
    : usage.error
      ? failureSentence(usage.error, 'The proxy could not check the objects under the old key')
      : u
        ? usageSummary(u)
        : `Check Usage reads the metadata of up to ${LEGACY_KEY_SCAN_LIMIT.toLocaleString('en-US')} objects on this backend. On a local backend, 20,000 objects take about a second; a remote backend takes longer`;
  // The usage line says why a finished check keeps Clear off; with no check yet nothing does.
  const needsCheck = !u && !usage.isFetching;
  const checkFirst = needsCheck ? `. Clear Legacy Key is off until you press ${usage.error ? 'Check Again' : 'Check Usage'}` : '';
  return (
    <BoxedGroup
      level={2}
      title="Legacy Key"
      captionId={note}
      caption={`A decrypt-only legacy key is configured on ${owner}. Objects written under it still decrypt; new writes use the current setting. Clear it once no object uses it${checkFirst}`}
    >
      <PropertyRow
        label="Usage"
        below={
          <span className="next-lines">
            <span>{status}</span>
            {u && u.examples.length > 0 && <span className="kit-mono">{`For example: ${u.examples.join(', ')}`}</span>}
            {u && u.errors.length > 0 && <span className="kit-mono">{`Not readable: ${u.errors.join('; ')}`}</span>}
          </span>
        }
        action={<Button isPending={usage.isFetching} onPress={() => void usage.refetch()}>{usage.data || usage.error ? 'Check Again' : 'Check Usage'}</Button>}
      />
      {!readOnly && <ActionRow label="Clear Legacy Key…" destructive onPress={() => setAsking(true)} isDisabled={!u?.safe_to_clear || usage.isFetching} describedBy={note} />}
      <Dialog
        isOpen={asking}
        title="Clear the Legacy Key?"
        actionLabel="Clear Legacy Key"
        busyLabel="Clearing…"
        destructive
        target={bucket ? { kind: 'Bucket', name: bucket } : { kind: 'Backend', name: backend }}
        onCancel={() => setAsking(false)}
        onAction={async () => {
          const text = await clear();
          if (text === null) setAsking(false);
          return text;
        }}
      >
        <p>{clearLegacyAsk(owner, legacyKeyId)}</p>
      </Dialog>
    </BoxedGroup>
  );
}
