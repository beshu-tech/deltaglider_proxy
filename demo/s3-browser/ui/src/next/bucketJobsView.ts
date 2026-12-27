// Pure words of the bucket jobs on the new interface: the Migrate Bucket dialog and the job group of the bucket page.
import type { EffectiveEncryption } from '../adminApi';
import { describeBucketEncryption, type ReencryptTransition } from '../bucketEncryption';
import { REENCRYPT_CHANGE } from '../reencryptWords';
import { MIRROR_OPTION_LABEL, migrateErrorInModalWords } from '../backendFacts';
import { failureReason } from '../failureReason';
import { MIGRATE_PROGRESS_HINT } from '../maintenanceStatus';
import { busyJobForBucket, isActiveJobStatus, jobStatusLabel, kindLabel, phaseWord, progressLabel, type JobRow } from '../jobsView';
import type { MigrateTarget } from '../migratePlan';
import { about } from '../usageCounter';
import { formatBytes, quantity as plural } from '../utils';
import type { BucketRow } from './bucketsView';
import { fieldSentence } from './usersView';


/** What moves, from the usage counter: "4.0 GiB in 12 objects" ("≈ " before an estimate), or null when unknown. */
export function movesText(usage: BucketRow['usage']): string | null {
  if (!usage) return null;
  return `${about(usage)}${formatBytes(usage.logical_bytes)} in ${plural(usage.object_count, 'object')}`;
}

/** The subtitle of a target: type, encryption and health; a gated one says why it cannot be chosen. */
export function targetSubtitle(t: MigrateTarget): string {
  return t.gated ? `Unavailable: ${t.health}. Every copy to it would fail` : `${t.backendType} · ${t.encryptionText} · ${t.health}`;
}

/** What the move means for the encryption of the data: one sentence per case. Pure. */
export function migrateEncryptionText(source: EffectiveEncryption | null, target: MigrateTarget | undefined, drops: boolean): string {
  if (!target) return 'Choose the backend that stores the bucket after the move';
  if (source?.source === 'bucket') return `The bucket’s own encryption moves with it: every copy on ${target.name} is written with it (${describeBucketEncryption(source).label})`;
  if (drops) return `Every copy on ${target.name} is written as plaintext: the bucket takes its encryption from its backend, and ${target.name} does not encrypt`;
  return `Every copy on ${target.name} takes the encryption of that backend: ${target.encryptionText}`;
}

/** What clients see while the job runs; a read-only bucket keeps its reason. Pure. */
export function whileMigratingText(readOnly: string | null): string {
  if (readOnly) return `${fieldSentence(readOnly)}. Reads keep working; uploads and deletes stay refused until the switch-over. After it, writes go to the target backend. ${MIGRATE_PROGRESS_HINT}`;
  return `Reads keep working. Uploads and deletes get a 503 until the migration ends, and a large bucket can take hours. ${MIGRATE_PROGRESS_HINT}`;
}

/** The one-off jobs of one bucket: the active one (the classic rule, busyJobForBucket), else the newest that ended. */
export function bucketJobs(rows: readonly JobRow[], bucket: string): { active: JobRow | null; last: JobRow | null } {
  const key = bucket.toLowerCase();
  const mine = rows.filter((r) => r.trigger === 'oneoff' && r.scope.bucket.toLowerCase() === key);
  const active = busyJobForBucket([...rows], bucket);
  const when = (r: JobRow) => r.finished_at ?? r.started_at ?? r.created_at ?? 0;
  const ended = mine.filter((r) => !isActiveJobStatus(r.status));
  const last = active ? null : ended.reduce<JobRow | null>((best, r) => (best && when(best) >= when(r) ? best : r), null);
  return { active, last };
}

/** The heading of the job group, by kind. */
export function jobTitle(row: Pick<JobRow, 'kind' | 'scope'>): string {
  if (row.kind === 'migrate') return row.scope.target ? `Migration to ${row.scope.target}` : 'Migration';
  if (row.kind === 'reencrypt') return 'Re-Encryption';
  return kindLabel(row.kind).replace(/\b\w/g, (c) => c.toUpperCase());
}

/** The status of a job in words: its status, then its phase. */
export function jobStateText(row: JobRow): string {
  const status = jobStatusLabel(row);
  const phase = isActiveJobStatus(row.status) ? phaseWord(row.kind, row.phase) : null;
  const text = phase ? `${status}: ${phase}` : status;
  return text.charAt(0).toUpperCase() + text.slice(1);
}

/** The progress of an active job in words ("120 / 1500 objects"). */
export function jobProgressText(row: JobRow): string {
  return progressLabel(row).replace(/…$/, '');
}

/** The tone of a job's status: an ended job that failed is bad, a cancelled one is a warning. */
export function jobTone(row: Pick<JobRow, 'status'>): 'ok' | 'warn' | 'bad' | 'neutral' {
  if (row.status === 'failed') return 'bad';
  if (row.status === 'cancelled') return 'warn';
  if (row.status === 'completed') return 'ok';
  return 'neutral';
}

/** What a running job means for writes, from the server's write gate. */
export function jobWritesText(row: Pick<JobRow, 'kind'>, writesBlocked: boolean): string {
  if (!writesBlocked) return 'The job is finishing. Reads, uploads and deletes work';
  return row.kind === 'migrate'
    ? 'Reads work. Uploads and deletes are refused until the migration ends, and a large bucket can take hours. The progress is below'
    : 'Reads work. Uploads and deletes are refused until the job ends. The progress is below';
}

/** What a re-encrypt does after a setting change: the classic dialog's words (reencryptWords.ts). */
export function reencryptChangeText(transition: ReencryptTransition): string {
  return REENCRYPT_CHANGE[transition];
}

/** Writes during a re-encrypt: only a decrypt on a backend without atomic writes holds the write gate. */
export function reencryptWhileText(transition: ReencryptTransition): string {
  const kept = 'Rewritten objects keep their content and their Last-Modified time, so sync tools do not download them again';
  return transition === 'decrypt'
    ? `Reads keep working. On a backend without atomic writes, uploads and deletes get a temporary 503 while the job runs; S3 clients try again. ${kept}`
    : `Reads, uploads and deletes keep working: a rewrite never replaces a client write. ${kept}`;
}

/** A refused re-encrypt in one sentence; the server's reason may start in lower case ("bucket not found"). */
export function reencryptRefusalText(reason: string | undefined): string {
  const why = fieldSentence(reason?.trim() || 'The proxy gave no reason. Try again');
  return `The re-encryption did not start. ${why.charAt(0).toUpperCase()}${why.slice(1)}`;
}

/** The acknowledgement of a move to plaintext; the originals stay only while Delete is off. */
export function downgradeAckText({ target, source, sourceEncryption, deleteSource }: { target: string; source: string; sourceEncryption: string; deleteSource: boolean }): { title: string; subtitle: string } {
  const title = `I understand that the copies on ${target} are stored unencrypted`;
  const subtitle = deleteSource
    ? `The bucket is encrypted at rest now (${sourceEncryption}). After the switch-over the job deletes the encrypted originals on ${source}: only the plaintext copies stay`
    : `The bucket is encrypted at rest now (${sourceEncryption}). The encrypted originals stay on ${source} as a safety copy until you delete them`;
  return { title, subtitle };
}

/** What a stop and a failure leave on the target (migrate.rs: a transient failure keeps the copies). */
export function migrateStopText(): string {
  return 'A stop before the switch-over deletes the copies on the target, and the bucket stays where it is. After a failure the copies can stay on the target; the error of the job says so';
}

const HOLDS = /^destination bucket '(.+?)' on backend '(.+?)' already holds (at least )?(\d+) object\(s\)/;

/** A refused start in the dialog's words; a destination that holds objects gets the next steps. */
export function migrateRefusalText(detail: string): string {
  const m = HOLDS.exec(detail);
  if (!m) return `The migration did not start. ${fieldSentence(migrateErrorInModalWords(detail))}`;
  const [, bucket, backend, atLeast, n] = m;
  const count = `${atLeast ? 'at least ' : ''}${n} ${n === '1' ? 'object' : 'objects'}`;
  return `The migration did not start. Bucket ${bucket} on ${backend} already holds ${count}, for example the safety copy of an earlier move. A copy on top of them brings back objects deleted since. To go on, turn on “${MIRROR_OPTION_LABEL}” in Options, which deletes the extra objects there, or empty bucket ${bucket} on ${backend}`;
}

/** A failed jobs poll: the progress on the page is not live. */
export function staleJobText(): string {
  return 'This status is not current: the proxy did not answer. The page tries again';
}

const capital = (t: string) => t.charAt(0).toUpperCase() + t.slice(1);

/** Under the last job: the server's error, else the objects it could not process (a re-encrypt can complete with some). */
export function lastJobNote(row: Pick<JobRow, 'last_error' | 'progress'>): string | undefined {
  if (row.last_error) return capital(fieldSentence(failureReason(row.last_error)));
  const n = row.progress.failed;
  if (n > 0) return `${plural(n, 'object')} ${n === 1 ? 'was' : 'were'} not processed. Start the job again to retry ${n === 1 ? 'it' : 'them'}`;
  return undefined;
}

/** The tone of the last job: a completed job with failed objects is a warning. */
export function lastJobTone(row: Pick<JobRow, 'status' | 'progress'>): 'ok' | 'warn' | 'bad' | 'neutral' {
  return row.status === 'completed' && row.progress.failed > 0 ? 'warn' : jobTone(row);
}
