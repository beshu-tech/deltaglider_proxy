import { useState } from 'react';
import { useQueryClient } from '@tanstack/react-query';
import { runJobAction } from '../adminApi';
import { isSessionExpired } from '../errorHandling';
import { jobStatusLabel } from '../jobsView';
import { bucketWritesBlocked } from '../maintenanceStatus';
import { qk } from '../queries/keys';
import { useBucketMaintenance } from '../queries/maintenance';
import { ActionRow, BoxedGroup, PropertyRow } from '../kit/BoxedList';
import { Dialog } from '../kit/Dialog';
import { StatusText } from '../kit/Status';
import { jobProgressText, jobStateText, jobTitle, jobWritesText, lastJobNote, lastJobTone, staleJobText } from './bucketJobsView';
import { failureText } from './errorText';
import { stopAsk, stopVerb } from './jobRunsView';
import type { useBucketJob } from './useBucketJob';
import { fieldSentence } from './usersView';
import { formatClock } from '../dateTime';

const clock = (ms: number) => formatClock(ms);

/** The job group of the bucket page: progress and Stop of the active job, else how the last one ended. */
export function BucketJobGroup({ name, active, last, stale = false, onSessionExpired }: {
  name: string;
  stale?: boolean;
  active: ReturnType<typeof useBucketJob>['active'];
  last: ReturnType<typeof useBucketJob>['last'];
  onSessionExpired: () => void;
}) {
  const qc = useQueryClient();
  const [stopping, setStopping] = useState(false);
  // The server's write gate; until its first answer, a running job blocks writes.
  const gate = useBucketMaintenance(active ? name : null).data;
  const writesBlocked = gate === undefined ? true : bucketWritesBlocked(gate);
  if (!active) {
    if (!last) return null;
    return (
      <BoxedGroup level={2} title="Last Job">
        <PropertyRow
          label={jobTitle(last)}
          value={<StatusText tone={lastJobTone(last)}>{jobStatusLabel(last)}</StatusText>}
          below={lastJobNote(last)}
        />
      </BoxedGroup>
    );
  }
  const migrate = active.kind === 'migrate';
  const ask = stopAsk(active, { notBefore: active.not_before ?? null, nowMs: Date.now(), time: clock });
  const stop = async (): Promise<string | null> => {
    try {
      await runJobAction(active.id, 'cancel');
      setStopping(false);
      await qc.invalidateQueries({ queryKey: qk.jobs.all() });
      return null;
    } catch (e) {
      if (!isSessionExpired(e)) return fieldSentence(failureText(e, 'The proxy did not stop the job'));
      onSessionExpired();
      return null;
    }
  };
  return (
    <>
      <BoxedGroup level={2} title={jobTitle(active)} caption={jobWritesText(active, writesBlocked)}>
        <PropertyRow
          label="Status"
          value={<span role="status"><StatusText tone={stale ? 'warn' : 'neutral'}>{stale ? 'Not current' : jobStateText(active)}</StatusText></span>}
          below={stale ? `${staleJobText()}. Last known: ${jobStateText(active)}, ${jobProgressText(active)}` : jobProgressText(active)}
        />
        {!stale && <PropertyRow label="Progress" value={<progress className="next-progress" max={100} value={active.percent ?? undefined} aria-label={`${jobTitle(active)} progress`} />} />}
        {active.status !== 'cancelling' && <ActionRow label={migrate ? 'Stop Migration…' : 'Stop Job…'} destructive onPress={() => setStopping(true)} />}
      </BoxedGroup>
      <Dialog
        isOpen={stopping}
        title={ask.title}
        actionLabel={stopVerb(active)}
        busyLabel="Stopping…"
        destructive
        target={{ kind: 'Bucket', name }}
        onCancel={() => setStopping(false)}
        onAction={stop}
      >
        <p>{ask.text}</p>
      </Dialog>
    </>
  );
}
