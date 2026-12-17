// The classic pages say what a stop does with the words of the new Jobs page (src/next/jobRunsView.ts, jobStop.ts).
import type { RunEntry } from '../../adminApi';
import type { JobRow } from '../../jobsView';
import { cancelTitle } from '../../jobsView';
import { removeAsk, stopAsk } from '../../next/jobRunsView';
import { stepStop, stopLine } from '../../next/jobStop';
import { formatClock } from '../../dateTime';

const sentence = (t: string) => (/[.!?]$/.test(t) ? t : `${t}.`);
const time = (ms: number) => formatClock(ms);

/** A one-off row as the run record that stopAsk reads. */
function asRun(row: JobRow): RunEntry {
  return { job_id: row.id, origin: '', ...row };
}

/** The confirmation of Cancel for a one-off (title as the classic pages name the action). */
export function cancelConfirm(row: JobRow, nowMs: number = Date.now()): { title: string; content: string } {
  const ask = stopAsk(asRun(row), { notBefore: row.not_before ?? null, nowMs, time });
  return { title: cancelTitle(row), content: sentence(ask.text) };
}

/** The confirmation of Remove for an ended one-off. */
export function removeConfirm(row: JobRow): string {
  return sentence(removeAsk(asRun(row)).text);
}

/** What the proxy answered to a cancel (`cancelled`: a job that waited ended at once) or a kill, as the toast says it. */
export function stopDoneText(answer: unknown, noun: 'job' | 'run'): string {
  const accepted = stepStop({ phase: 'sending' }, { type: 'answer', body: answer });
  return sentence(stopLine(accepted, noun, (s) => s) ?? 'The proxy took the stop');
}
