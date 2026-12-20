import { useEffect, useMemo, useRef, useState } from 'react';
import { verifyDeltaEfficiency, type DeltaEfficiencyResponse, type VerifyDeltaEfficiencyResponse } from '../adminApi';
import { efficiencyLabel, folderUri, isActionable, noFolderHint, regressionsOf, scanningText, summarizeEfficiency, VERDICT_ORDER, efficiencyHeadline } from '../deltaEfficiencyView';
import { isSessionExpired } from '../errorHandling';
import { useSessionExpiredOn } from '../hooks/useSessionExpiredOn';
import { ActionRow, BoxedGroup, CheckRow, EmptyRow, EntryRow, PropertyRow, SelectRow } from '../kit/BoxedList';
import { Button } from '../kit/Button';
import { MeterRows } from '../kit/Chart';
import { LoadingState, Placeholder } from '../kit/StatePage';
import { StatusText } from '../kit/Status';
import { useToast } from '../kit/toastContext';
import { useTouched } from '../kit/useTouched';
import { useBucketNames } from '../queries/backends';
import { useDeltaEfficiency, useTriggerDeltaEfficiencyScan, type ScanProgress } from '../queries/deltaEfficiency';
import { writeClipboard } from '../useCopyToClipboard';
import {
  distributionText,
  EXPLAINER,
  folderLines,
  INTRO,
  MIN_DELTAS_HELP,
  minDeltasError,
  parseCompressionQuery,
  SCALE_NOTE,
  VERDICT_TONE,
  VERIFY_COST,
  verifiedLines,
} from './compressionView';
import { failureText } from './errorText';
import { withParams } from '../nextUi';
import { leafCaption, settingsHref } from './settingsNav';
import { fieldSentence } from './usersView';
import { formatDateTime } from '../dateTime';

const HREF = settingsHref({ page: 'compression' });
const PATH = 'diagnostics/delta-efficiency';

type VerifyState = { status: 'loading' } | { status: 'ok'; result: VerifyDeltaEfficiencyResponse } | { status: 'error'; message: string };

interface PageProps {
  search: string;
  navigate: (url: string, opts?: { replace?: boolean }) => void;
  onSessionExpired: () => void;
}

/** Settings › Compression Health: scan one bucket, read the verdict of each folder, verify one for its true saving. */
export function CompressionView({ search, navigate, onSessionExpired }: PageProps) {
  const names = useBucketNames();
  const buckets = useMemo(() => [...names].sort(), [names]);
  const query = parseCompressionQuery(search);
  // The first bucket is the choice until the URL names one.
  const bucket = query.bucket || buckets[0] || '';
  const [minText, setMinText] = useState(String(query.min));
  const touched = useTouched<'min'>();
  const minError = minDeltasError(minText);
  const shownMinError = touched.shown('min', minError);
  // The scan uses the last valid minimum while the field is invalid.
  const [min, setMin] = useState(query.min);
  const [requested, setRequested] = useState<{ bucket: string; min: number } | null>(null);
  const active = requested !== null && requested.bucket === bucket && requested.min === min;
  const progress = useRef<ScanProgress>({ keys: 0, at: 0 });
  const scan = useDeltaEfficiency(bucket || undefined, min, { enabled: active, progress: () => progress.current });
  const trigger = useTriggerDeltaEfficiencyScan();

  const data = active && !trigger.isPending ? scan.data : undefined;
  const response: DeltaEfficiencyResponse | null = data && !('scanning' in data) ? data : null;
  const rawError = active && !trigger.isPending ? (trigger.error ?? scan.error) : null;
  useSessionExpiredOn(rawError, onSessionExpired);
  const scanning = !rawError && !!data && 'scanning' in data;
  const listedKeys = data && 'scanning' in data && data.scanning ? data.listed_keys : 0;
  const loading = active && (scan.isFetching || trigger.isPending);

  const setUrl = (next: { bucket?: string; min?: number }) =>
    navigate(withParams(HREF, { bucket: (next.bucket ?? bucket) || null, min: (next.min ?? min) === 3 ? null : String(next.min ?? min) }), { replace: true });

  // A valid typed minimum becomes the scan's minimum, and the URL's.
  useEffect(() => {
    if (minError) return;
    const n = Number(minText);
    if (n !== min) setMin(n);
  }, [minText, minError, min]);

  const runScan = (force: boolean) => {
    if (!bucket || minError) return;
    progress.current = { keys: 0, at: Date.now() };
    const wasActive = active;
    setRequested({ bucket, min });
    setUrl({ bucket, min });
    if (force) {
      trigger.reset();
      trigger.mutate({ bucket, minDeltas: min });
    } else if (wasActive) {
      void scan.refetch();
    }
  };

  const heading = (
    <header className="next-pagehead">
      <div className="next-viewhead">
        <h1 className="next-title" tabIndex={-1}>Compression Health</h1>
      </div>
      <p className="next-caption">{leafCaption(PATH)}</p>
    </header>
  );

  return (
    <>
      {heading}
      <BoxedGroup level={2} title="Scan" captionId="compression-intro" caption={`${INTRO}. ${MIN_DELTAS_HELP}`}>
        <SelectRow
          title="Bucket"
          value={bucket}
          onChange={(b) => setUrl({ bucket: b })}
          options={buckets.length ? buckets.map((b) => ({ value: b, label: b })) : [{ value: '', label: 'No bucket' }]}
          isDisabled={buckets.length === 0}
        />
        <EntryRow
          label="Minimum Deltas per Folder"
          value={minText}
          onChange={setMinText}
          onBlur={() => touched.touch('min')}
          mono
          isInvalid={shownMinError !== undefined}
          describedBy={shownMinError ? 'compression-min-error' : 'compression-intro'}
        />
        <ActionRow
          label={response ? 'Re-Scan' : 'Scan'}
          icon="objects"
          isDisabled={!bucket || minError !== undefined || loading}
          onPress={() => {
            touched.touch('min');
            runScan(response !== null || rawError !== null);
          }}
        />
        {scanning && <PropertyRow label="Scan" below={<span role="status">{scanningText(listedKeys)}</span>} />}
      </BoxedGroup>
      {shownMinError && <p id="compression-min-error" className="next-dialog-note" role="alert">{shownMinError}</p>}

      {!response && !rawError && !loading && !scanning && (
        <Placeholder icon="objects" title="No Scan Yet" description="Select a bucket and press Scan to see how well each folder compresses." />
      )}
      {loading && !response && !rawError && !scanning && <LoadingState label="Loading the scan result" />}
      {rawError && (
        <Placeholder
          icon="warning"
          title="The Scan Result Cannot Be Loaded"
          description={fieldSentence(failureText(rawError, 'The scan result did not load'))}
          action={<Button variant="pill" onPress={() => runScan(true)}>Retry</Button>}
        />
      )}
      {response &&
        (response.reports.length === 0 ? (
          <Placeholder icon="empty" title="No Folder to Report" description={noFolderHint(response)} />
        ) : (
          <Results key={response.bucket} response={response} onSessionExpired={onSessionExpired} />
        ))}
    </>
  );
}

function Results({ response, onSessionExpired }: { response: DeltaEfficiencyResponse; onSessionExpired: () => void }) {
  const toast = useToast();
  const [regressionsOnly, setRegressionsOnly] = useState(false);
  const [verify, setVerify] = useState<Map<string, VerifyState>>(() => new Map());
  const summary = useMemo(() => summarizeEfficiency(response.reports), [response.reports]);
  const headline = efficiencyHeadline({ actionable: summary.actionable, reported: response.reported_deltaspaces, recoverableBytes: summary.recoverableBytes, minDeltas: response.min_deltas });
  const shown = regressionsOnly ? regressionsOf(response.reports) : response.reports;
  const total = response.reported_deltaspaces;

  const runVerify = async (bucket: string, prefix: string) => {
    const key = `${bucket}/${prefix}`;
    setVerify((prev) => new Map(prev).set(key, { status: 'loading' }));
    try {
      const result = await verifyDeltaEfficiency(bucket, prefix);
      setVerify((prev) => new Map(prev).set(key, { status: 'ok', result }));
    } catch (e) {
      if (isSessionExpired(e)) {
        setVerify((prev) => new Map(prev).set(key, { status: 'error', message: 'Your session ended.' }));
        onSessionExpired();
        return;
      }
      const message = fieldSentence(failureText(e, 'The proxy could not verify this folder'));
      setVerify((prev) => new Map(prev).set(key, { status: 'error', message }));
    }
  };

  const copy = async (uri: string) => {
    try {
      await writeClipboard(uri);
      toast({ title: 'URI copied' });
    } catch {
      toast({ title: 'The URI was not copied. Select it and copy it by hand' });
    }
  };

  return (
    <>
      <BoxedGroup level={2} title="Result">
        <PropertyRow
          label={headline.text}
          value={<StatusText tone={headline.healthy ? 'ok' : 'bad'}>{headline.healthy ? 'Healthy' : 'Needs action'}</StatusText>}
          below={
            <span className="next-lines">
              <span>{headline.sub}</span>
              {response.cached && <span className="next-quiet">{`Scan finished ${formatDateTime(response.computed_at)}. The result is kept for 1 hour. Press Re-Scan for fresh data`}</span>}
            </span>
          }
        />
      </BoxedGroup>

      <BoxedGroup level={2} title="Verdicts">
        <MeterRows
          max={total}
          rows={VERDICT_ORDER.filter((e) => summary.counts[e] > 0).map((e) => ({
            name: efficiencyLabel(e),
            value: summary.counts[e],
            text: distributionText(summary.counts[e], total),
            tone: VERDICT_TONE[e] === 'ok' ? undefined : VERDICT_TONE[e],
          }))}
        />
      </BoxedGroup>

      <BoxedGroup level={2} title="Folders" caption={`Showing ${shown.length.toLocaleString()} of ${total.toLocaleString()} folders. ${SCALE_NOTE}`}>
        <CheckRow title="Regressions only" subtitle="Poor, Fair and No reference" isSelected={regressionsOnly} onChange={setRegressionsOnly} />
        {shown.length === 0 && <EmptyRow>No folder matches the filter</EmptyRow>}
        {shown.map((r) => {
          const key = `${r.bucket}/${r.prefix}`;
          const state = verify.get(key);
          const name = r.prefix || '(root)';
          return (
            <PropertyRow
              key={key}
              label={name}
              below={
                <span className="next-lines">
                  <span><StatusText tone={VERDICT_TONE[r.efficiency]}>{isActionable(r.efficiency) ? `${efficiencyLabel(r.efficiency)}: re-upload` : efficiencyLabel(r.efficiency)}</StatusText></span>
                  {folderLines(r).map((l) => <span key={l}>{l}</span>)}
                  {state?.status === 'loading' && <span role="status">Verifying…</span>}
                  {state?.status === 'error' && <span role="alert"><StatusText tone="bad">{`Verify failed. ${state.message}`}</StatusText></span>}
                  {state?.status === 'ok' && verifiedLines(state.result, r.ratio_median).map((l) => <span key={l}>{l}</span>)}
                  <span className="next-quiet kit-mono">{folderUri(r)}</span>
                  <span className="next-marks">
                    <Button onPress={() => void runVerify(r.bucket, r.prefix)} isPending={state?.status === 'loading'} aria-label={`${state?.status === 'ok' ? 'Verify again' : 'Verify'} ${name}. ${VERIFY_COST(r.deltas)}`}>
                      {state?.status === 'ok' ? 'Verify Again' : 'Verify'}
                    </Button>
                    <Button onPress={() => void copy(folderUri(r))} aria-label={`Copy URI of ${name}`}>Copy URI</Button>
                  </span>
                </span>
              }
            />
          );
        })}
      </BoxedGroup>

      <BoxedGroup level={2} title="About the Numbers">
        {EXPLAINER.map((t) => <PropertyRow key={t} label={t} />)}
      </BoxedGroup>
    </>
  );
}
