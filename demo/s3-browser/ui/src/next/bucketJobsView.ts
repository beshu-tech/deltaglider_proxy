// Pure words of the bucket jobs on the new interface: the Migrate Bucket dialog and the job group of the bucket page.
import type { EffectiveEncryption } from '../adminApi';
import { describeBucketEncryption, type ReencryptTransition } from '../bucketEncryption';
import { isActiveJobStatus, jobStatusLabel, kindLabel, phaseWord, progressLabel, type JobRow } from '../jobsView';
import type { MigrateTarget } from '../migratePlan';
import { formatBytes } from '../utils';
import type { BucketRow } from './bucketsView';
import { fieldSentence } from './usersView';

const plural = (n: number, one: string, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;

/** What moves, from the usage counter: "4.0 GiB in 12 objects", or null with no counter. */
export function movesText(usage: BucketRow['usage']): string | null {
  if (!usage) return null;
  return `${formatBytes(usage.logical_bytes)} in ${plural(usage.object_count, 'object')}`;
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
  if (readOnly) return `${fieldSentence(readOnly)}. Reads keep working; uploads and deletes stay refused until the switch-over. After it, writes go to the target backend`;
  return 'Reads keep working. Uploads and deletes get a temporary 503 until the switch-over, and S3 clients retry them';
}

/** The jobs of one bucket: the active one, else the newest that ended (re-encrypt and migrate). */
export function bucketJobs(rows: readonly JobRow[], bucket: string): { active: JobRow | null; last: JobRow | null } {
  const key = bucket.toLowerCase();
  const mine = rows.filter((r) => r.trigger === 'oneoff' && r.scope.bucket.toLowerCase() === key && (r.kind === 'migrate' || r.kind === 'reencrypt'));
  const active = mine.find((r) => isActiveJobStatus(r.status)) ?? null;
  const when = (r: JobRow) => r.finished_at ?? r.started_at ?? r.created_at ?? 0;
  const ended = mine.filter((r) => !isActiveJobStatus(r.status));
  const last = active ? null : ended.reduce<JobRow | null>((best, r) => (best && when(best) >= when(r) ? best : r), null);
  return { active, last };
}

/** The heading of the job group, by kind. */
export function jobTitle(row: Pick<JobRow, 'kind' | 'scope'>): string {
  if (row.kind === 'migrate') return row.scope.target ? `Migration to ${row.scope.target}` : 'Migration';
  return row.kind === 'reencrypt' ? 'Re-Encryption' : kindLabel(row.kind);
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
    ? 'Reads work. Uploads and deletes are refused for a short time until the switch-over'
    : 'Reads work. Uploads and deletes are refused for a short time while the job rewrites the bucket';
}

/** What a re-encrypt does after a setting change: new writes follow it, stored objects wait for the job. */
export function reencryptChangeText(transition: ReencryptTransition): string {
  if (transition === 'encrypt') return 'New writes are encrypted. Objects stored before stay plaintext until the job rewrites them';
  if (transition === 'rotate') return 'New writes use the current key. Objects stored before stay under the older key until the job rewrites them';
  return 'New writes are stored as plaintext. Objects stored before stay encrypted until the job rewrites them';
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
