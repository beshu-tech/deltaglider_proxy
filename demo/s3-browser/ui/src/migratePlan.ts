/**
 * The migrate start of one bucket, as both interfaces decide it: which
 * backends can be the target, whether the move stores the bucket as
 * plaintext, when Start is allowed, and the one request it sends.
 *
 * The source is the server's answer (origins `backend_name` and
 * `effective_encryption`); a bucket's own encryption block moves with the
 * bucket, so only an inherited encryption can be lost (encryptsAfterMigrate).
 * The server refuses an unconfirmed downgrade (start_migrate, 400) and a
 * gated target (409); this module never offers a start it would refuse.
 */
import type { BackendInfo, ConfirmHeaders, EffectiveEncryption } from './adminApi';
import type { MigrateTargetMode } from './adminApi/jobs';
import { encryptionWord, healthWord, isGated } from './backendFacts';
import { encryptsAfterMigrate } from './bucketEncryption';

/** One backend the bucket can move to, in words. */
export interface MigrateTarget {
  name: string;
  backendType: string;
  /** The backend's own encryption of new writes. */
  encryptionText: string;
  health: string;
  /** The health loop gates it: every copy would fail. */
  gated: boolean;
}

/** The backends other than the one that holds the bucket; none until the origins are loaded. */
export function migrateTargets(backends: readonly BackendInfo[], currentBackend: string | null, originsLoaded: boolean): MigrateTarget[] {
  if (!originsLoaded) return [];
  return backends
    .filter((b) => b.name !== currentBackend)
    .map((b) => ({
      name: b.name,
      backendType: b.backend_type,
      encryptionText: encryptionWord(b.encryption),
      health: healthWord(b.health),
      gated: isGated(b.health),
    }));
}

/** The picker label of a target: name, type, encryption and health. */
export function migrateTargetLabel(t: MigrateTarget): string {
  return `${t.name} (${t.backendType}) · ${t.encryptionText} · ${t.gated ? `unavailable: ${t.health}` : t.health}`;
}

/** True when the bucket encrypts now and its new writes would be plaintext on `target`. */
export function migrateDropsEncryption(source: EffectiveEncryption | null | undefined, target: BackendInfo | undefined): boolean {
  return !!target && !!source?.encrypts && !encryptsAfterMigrate(source, target.encryption);
}

/** The facts that decide whether a start is offered. */
export interface MigrateChoice {
  bucket: string | null | undefined;
  target: string | null | undefined;
  targetGated: boolean;
  dropsEncryption: boolean;
  /** The operator acknowledged the move to plaintext. */
  plaintextAck: boolean;
}

/** Start is offered only for a bucket, a target that is not gated, and an acknowledged downgrade. */
export function migrateCanStart(c: MigrateChoice): boolean {
  return !!c.bucket && !!c.target && !c.targetGated && (!c.dropsEncryption || c.plaintextAck);
}

/** The one start request: the arguments of `createMigrateJob`, the downgrade confirmation only when acknowledged. */
export function migrateStartArgs(
  c: MigrateChoice & { deleteSource: boolean; mirror: boolean },
): [bucket: string, target: string, deleteSource: boolean, mode: MigrateTargetMode, confirm: ConfirmHeaders | undefined] | null {
  if (!migrateCanStart(c) || !c.bucket || !c.target) return null;
  return [c.bucket, c.target, c.deleteSource, c.mirror ? 'mirror' : 'empty', c.dropsEncryption ? { downgrades: [c.bucket] } : undefined];
}
