// === Full Backup / Restore ===
//
// Since v0.8.4 the default shape is a zip containing config.yaml +
// iam.json + secrets.json + manifest.json. The legacy IAM-only JSON
// export stays addressable via `?format=json` for backwards compat,
// but every admin GUI flow uses the zip exclusively.
import { ApiError, ConfirmableRefusal, HTML_ERROR_TEXT, looksLikeHtml } from '../errorHandling';
import { confirmListsOf, confirmListsText } from '../confirmLists';
import type { EncryptionDowngrade } from '../encryptionDowngrade';
import type { OpenAccessChange } from '../openAccess';
import { storageRows, type StorageChange } from '../storageChange';
import { adminFetch, adminRequest, confirmHeaderMap, type ConfirmHeaders } from './core';

/**
 * Download the Full Backup as a zip Blob. Callers pipe this into a
 * File-Saver-style `<a download>` dance; the caller owns the saved
 * filename (typically derived from the Content-Disposition header).
 */
export async function exportBackup(): Promise<{ blob: Blob; filename: string }> {
  const res = await adminRequest('/api/admin/backup', { context: 'Export' });
  // Parse the server-suggested filename from Content-Disposition
  // (server emits `attachment; filename="dgp-backup-vX.Y.Z-<utc>.zip"`).
  const cd = res.headers.get('content-disposition') ?? '';
  const m = cd.match(/filename="?([^";]+)"?/i);
  const filename =
    m?.[1] ?? `dgp-backup-${new Date().toISOString().slice(0, 19).replace(/[:T]/g, '')}.zip`;
  const blob = await res.blob();
  return { blob, filename };
}

export interface ImportBackupResult {
  /** The parts of the backup that this restore applied: a part the zip lacks, or the mode skips, is false. */
  restored: { config: boolean; secrets: boolean; users: boolean };
  users_created: number;
  users_skipped: number;
  users_deleted?: number;
  groups_created: number;
  groups_deleted?: number;
  groups_skipped: number;
  memberships_created: number;
  external_identities_created?: number;
  external_identities_skipped?: number;
  /** Mapping rules inserted, and skipped (group or provider not imported, or an equal rule exists). */
  rules_created?: number;
  rules_skipped?: number;
  /** Backup rows skipped because another row holds their name or key, or they cannot be restored: one sentence each, with the reason. */
  other_identities?: string[];
  /** Users imported under a new name because another user had theirs: `"old -> new"`. */
  users_renamed?: string[];
  /** Users imported disabled because the backup holds no usable secret for them. */
  users_need_secret?: string[];
  /** The running config is declarative: a missing secret is set in its `access.iam_users`. */
  declarative_iam?: boolean;
  bootstrap_user?: string;
  /** Policy rules kept with a condition the proxy cannot evaluate (contained: an
   *  Allow grants nothing, a Deny applies without its condition). Absent when none. */
  contained_rules?: string[];
  /** What a full restore said of the admin password: kept (with the reason) or now the password of the backup. */
  bootstrap_password?: string;
  /** The bind settings of this node that the restore kept, one sentence each, with the value of the backup. Absent when none. */
  node_settings?: string[];
  /** A restore that applied its config: the re-encrypt jobs it queued, then its config warnings. Absent when none. */
  warnings?: string[];
}

export type ImportBackupMode = 'full' | 'preserve-bootstrap' | 'iam-only' | 'config-only';

/**
 * How a restore treats users, groups and OIDC providers that exist now:
 * `replace` (point-in-time: what the backup lacks is deleted) or `merge`
 * (what the backup lacks is kept; existing entries are not overwritten).
 */
export type ImportIamMode = 'replace' | 'merge';

/** Whether a restore keeps the listen address, TLS, thread count and config sync bucket of this node (`keep`) or takes those of the backup. */
export type ImportNodeSettings = 'keep' | 'backup';

interface ImportBackupErrorBody {
  error?: string;
  /** The admin error body (`{error: <code>, message}`) of a refusal before the import. */
  message?: string;
  stage?: string;
  context?: string;
  detail?: string;
  upstream_status?: number;
  storage_changes?: StorageChange[];
  storage_confirm_all?: string;
  encryption_downgrades?: EncryptionDowngrade[];
  open_access?: OpenAccessChange;
}

export class ImportBackupError extends ApiError {
  response?: ImportBackupErrorBody;
  rawBody?: string;

  constructor(status: number, response?: ImportBackupErrorBody, rawBody?: string) {
    const detail =
      response?.message ||
      response?.detail ||
      [response?.stage, response?.context].filter(Boolean).join(': ') ||
      response?.error ||
      rawBody ||
      'backup import failed';
    const upstream = response?.upstream_status ? ` (upstream ${response.upstream_status})` : '';
    super(`Import failed: ${status}${upstream}. ${detail.slice(0, 700)}`, status, response?.error, detail.slice(0, 700));
    this.name = 'ImportBackupError';
    this.response = response;
    this.rawBody = rawBody;
  }
}

/** What a restore says when the user does not confirm the storage rows it lists. */
export const RESTORE_NOT_CONFIRMED = 'Nothing was restored. The backup changes where stored objects are served, and the change was not confirmed.';
export const RESTORE_DOWNGRADE_NOT_CONFIRMED = 'Nothing was restored. The backup turns encryption off for new objects, and the change was not confirmed.';

/** What a restore says about a file that is no backup: a zip the server cannot unpack, or a file that is not JSON. */
export const NOT_A_BACKUP = 'This file is not a backup zip.';

/** What a restore says about a file whose name does not end in `.zip`: the backup is the zip that Download backup saves. */
export const CHOOSE_A_ZIP = 'Choose the .zip file from Download backup.';

/** A picked file whose name does not end in `.zip` and that is no IAM export (a renamed backup is a zip too: only its name is wrong). */
export class NotABackupFile extends Error {
  constructor() {
    super(CHOOSE_A_ZIP);
    this.name = 'NotABackupFile';
  }
}

/** The body of an IAM-only JSON export; any other non-zip file throws {@link NotABackupFile}. */
export async function legacyBackupBody(file: Blob): Promise<Record<string, unknown>> {
  try {
    const body: unknown = JSON.parse(await file.text());
    if (typeof body === 'object' && body !== null && !Array.isArray(body)) return body as Record<string, unknown>;
  } catch {
    // Not JSON: the same answer as a file that is not an object.
  }
  throw new NotABackupFile();
}

/** The sentence of a restore whose confirmation the user did not give: storage rows first, else downgrades. */
function restoreNotConfirmed(e: ConfirmableRefusal): string {
  return storageRows(e.refusal).length > 0 ? RESTORE_NOT_CONFIRMED : RESTORE_DOWNGRADE_NOT_CONFIRMED;
}

/** The plain sentence of a refused restore (a confirmation not given, a file that is no backup), or null when the text needs no rewrite. */
export function restoreFileSentence(e: unknown): string | null {
  if (e instanceof ConfirmableRefusal) return restoreNotConfirmed(e);
  if (e instanceof NotABackupFile) return CHOOSE_A_ZIP;
  if (!(e instanceof ImportBackupError) || e.response?.stage !== 'parse_zip') return null;
  return /not a valid zip/i.test(e.response.detail ?? '') ? NOT_A_BACKUP : null;
}

async function parseImportBackupError(res: Response): Promise<ImportBackupError> {
  const body = await res.text().catch(() => '');
  const text = looksLikeHtml(res.headers.get('content-type')?.toLowerCase() ?? '', body) ? HTML_ERROR_TEXT : body;
  try {
    const parsed = text ? (JSON.parse(text) as ImportBackupErrorBody) : undefined;
    return new ImportBackupError(res.status, parsed, text);
  } catch {
    return new ImportBackupError(res.status, undefined, text);
  }
}

/**
 * Restore from a backup file. Accepts either:
 *   - a `File` / `Blob` of a zip exported by this server (posts as
 *     `application/zip`, goes through the scoped zip import path
 *     selected by `mode`)
 *   - a plain JS object (legacy IAM-only JSON) — posts as
 *     `application/json`, routes to the v0.8.0 IAM-only path.
 */
export async function importBackup(
  data: Blob | File | Record<string, unknown>,
  mode: ImportBackupMode = 'full',
  iam: ImportIamMode = 'replace',
  node: ImportNodeSettings = 'keep',
  confirm?: ConfirmHeaders
): Promise<ImportBackupResult> {
  const isBlob = data instanceof Blob;
  const body = isBlob ? data : JSON.stringify(data);
  const contentType = isBlob ? 'application/zip' : 'application/json';
  const qs = new URLSearchParams({ mode, iam, node_settings: node });
  const res = await adminFetch(
    `/api/admin/backup?${qs.toString()}`,
    'POST',
    undefined,
    { raw: body, contentType },
    confirmHeaderMap(confirm)
  );
  if (!res.ok) {
    const err = await parseImportBackupError(res);
    // A restore that a confirmation lifts (storage rows, downgrades): the whole body, so the confirm loop reads every list.
    const refusal = err.response;
    const lists = confirmListsOf(refusal);
    if (refusal && lists) throw new ConfirmableRefusal(`Restore backup failed (${res.status}): ${confirmListsText(lists)}`, res.status, refusal);
    console.error('Backup import failed', {
      status: err.status,
      response: err.response,
      rawBody: err.rawBody,
    });
    throw err;
  }
  return res.json();
}
