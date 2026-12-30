/**
 * What the file browser lets the user do here and now: one pure decision
 * from the identity, the session and where the user is. App and the screens
 * read the flags; nothing else re-derives them.
 */
import type { WhoamiResponse } from './adminApi';
import { canUse } from './permissions';
import type { SessionCapabilities } from './sessionCapabilities';
import { type RowKey, parseRowKey } from './rowKey';

export interface BrowserCapabilityInput {
  identity: WhoamiResponse | null;
  session: SessionCapabilities;
  /** The active bucket ('' before one is chosen). */
  bucket: string;
  /** The folder the user is in. */
  prefix: string;
  /** A maintenance job holds the bucket's write gate. */
  bucketBusy: boolean;
  /** Writable folder roots in the bucket (`writablePrefixesForBucket`). */
  writablePrefixes: readonly string[];
  /** Checked rows (see `rowKey.ts`). */
  selectedKeys: Iterable<RowKey>;
  /** The object open in the inspector, or null. */
  inspectedKey: string | null;
}

export interface BrowserCapabilities {
  /** Settings, setup wizard, any job: admin/open/bootstrap authority. */
  canAdmin: boolean;
  canCreateBucket: boolean;
  /** Refresh: read or list the current folder (true before a bucket). */
  canReadFolder: boolean;
  /** List the current folder: an empty listing of a folder that is not listable is no proof that it is empty. */
  canListFolder: boolean;
  /** List this exact name: a listing of a name that the account may not list is empty, so it proves nothing. */
  canListObject: (key: string) => boolean;
  /** Read this exact name: a HEAD of a name the account may not read is a sure 403. */
  canReadObject: (key: string) => boolean;
  /** Write into the current folder (drop zone). */
  canWriteFolder: boolean;
  /** Write into any folder of the bucket (the upload dialog's destination): the permission, and no job holds the bucket. */
  canWriteAt: (prefix: string) => boolean;
  /** Open the upload page: the current folder or any writable prefix. */
  canUpload: boolean;
  /** The inspector's download and delete. */
  canReadInspected: boolean;
  canDeleteInspected: boolean;
  /** One object's own Delete (a row menu): the permission, and no job holds the bucket. */
  canDeleteObject: (key: string) => boolean;
  /** The admin bucket origins may be read: only an administrator sign-in reaches them (a files-only user gets a 403). */
  bucketOrigins: boolean;
  /** Bulk-bar actions: the permission AND a session that allows bulk requests. */
  bulk: { delete: boolean; copy: boolean; move: boolean; zip: boolean };
  /** Copy To and Move To of one row (its row menu): the bulk rules for that row alone. */
  transferOne: (rowKey: RowKey) => { copy: boolean; move: boolean };
  /** Why each action above is off, in words for the user (null: it is on). The flags are these reasons being null. */
  why: {
    readFolder: string | null;
    writeFolder: string | null;
    deleteObject: (key: string) => string | null;
    bulk: { delete: string | null; copy: string | null; move: string | null; zip: string | null };
    transferOne: (rowKey: RowKey) => { copy: string | null; move: string | null };
    /** Search Bucket… (the Folder Menu and Go To…). */
    search: string | null;
  };
}

const NO_BUCKET = 'Open a bucket first';
const NO_SELECTION = 'Select an object first';
const NO_READ = 'This account cannot read here';
const NO_WRITE = 'This account cannot write to this folder';
const NO_LIST = 'This account cannot list here';
const NO_DELETE = 'This account cannot delete here';
const BUSY = 'A job holds this bucket until it ends';
const NO_BULK = 'Sign in again to use this';

/** Why Search Bucket… is off for a folder: the account cannot list it. Null: it is on. */
export function searchBlock(identity: WhoamiResponse | null, bucket: string, prefix: string): string | null {
  if (!bucket) return NO_BUCKET;
  return canUse(identity, 'list', bucket, prefix) ? null : NO_LIST;
}

/** The first reason that applies; null when none does. */
const first = (...reasons: (string | null)[]): string | null => reasons.find((r) => r !== null) ?? null;

/** A checked row as a permission key: a folder row → its prefix, an object row → its key. */
function permissionKey(rowKey: RowKey): string {
  const id = parseRowKey(rowKey);
  return id.kind === 'folder' ? id.prefix : id.key;
}

/**
 * Whether "Upload files" is offered on `view`: in the browser only for a folder the user may write
 * into (the new interface hides it there too); on the upload page itself while any upload is possible.
 */
export function uploadEntryOffered(view: string, caps: Pick<BrowserCapabilities, 'canUpload' | 'canWriteFolder'>): boolean {
  return view === 'browser' ? caps.canWriteFolder : caps.canUpload;
}

export function deriveBrowserCapabilities(input: BrowserCapabilityInput): BrowserCapabilities {
  const { identity, session, bucket, prefix, bucketBusy, writablePrefixes, inspectedKey } = input;
  const selected = Array.from(input.selectedKeys, permissionKey);
  const hasBucket = Boolean(bucket);
  const may = (action: 'read' | 'write' | 'delete', key: string) => canUse(identity, action, bucket, key);
  const bulkOk = session.canUseBulkActions;

  // Each rule is written once, as its reason; every flag below is "no reason".
  const readBlock = (key: string) => (!hasBucket ? NO_BUCKET : may('read', key) ? null : NO_READ);
  const writeBlockAt = (folder: string) => (!hasBucket ? NO_BUCKET : !may('write', folder) ? NO_WRITE : bucketBusy ? BUSY : null);
  const deleteBlock = (key: string) => (!hasBucket ? NO_BUCKET : !may('delete', key) ? NO_DELETE : bucketBusy ? BUSY : null);
  const bulkBlock = bulkOk ? null : NO_BULK;
  const everyBlock = (block: (key: string) => string | null) => (selected.length === 0 ? NO_SELECTION : first(...selected.map(block)));
  const selectedRead = everyBlock(readBlock);
  const selectedDelete = everyBlock(deleteBlock);
  const writeFolder = writeBlockAt(prefix);
  const readFolderBlock = !hasBucket || canUse(identity, 'read', bucket, prefix) || canUse(identity, 'list', bucket, prefix) ? null : NO_READ;
  const copySelected = first(selectedRead, writeFolder);
  const bulkWhy = {
    delete: first(selectedDelete, bulkBlock),
    copy: first(copySelected, bulkBlock),
    move: first(copySelected, selectedDelete, bulkBlock),
    zip: first(selectedRead, bulkBlock),
  };
  const transferWhy = (rowKey: RowKey) => {
    const key = permissionKey(rowKey);
    const copy = first(readBlock(key), writeFolder, bulkBlock);
    return { copy, move: first(copy, deleteBlock(key)) };
  };

  const canAdmin =
    identity?.mode === 'bootstrap' || identity?.mode === 'open' || identity?.user?.is_admin === true;
  const canWriteFolder = writeFolder === null;
  // The upload page opens at the folder the user is in, even a read-only
  // one: it says so there and offers the writable prefixes.
  const canUpload = hasBucket && !bucketBusy && (canWriteFolder || writablePrefixes.length > 0);
  const inspected = hasBucket && inspectedKey !== null;

  return {
    canAdmin,
    canCreateBucket: canUse(identity, 'admin'),
    bucketOrigins: session.canLoadBucketOrigins,
    canReadFolder: readFolderBlock === null,
    canListFolder: !hasBucket || canUse(identity, 'list', bucket, prefix),
    canListObject: (key) => !hasBucket || canUse(identity, 'list', bucket, key),
    canReadObject: (key) => !hasBucket || may('read', key),
    canWriteFolder,
    canWriteAt: (folder) => writeBlockAt(folder) === null,
    canUpload,
    canReadInspected: inspected && may('read', inspectedKey ?? ''),
    canDeleteInspected: inspected && may('delete', inspectedKey ?? ''),
    canDeleteObject: (key) => deleteBlock(key) === null,
    bulk: {
      delete: bulkWhy.delete === null,
      copy: bulkWhy.copy === null,
      move: bulkWhy.move === null,
      zip: bulkWhy.zip === null,
    },
    transferOne: (rowKey) => {
      const why = transferWhy(rowKey);
      return { copy: why.copy === null, move: why.move === null };
    },
    why: { readFolder: readFolderBlock, writeFolder, deleteObject: deleteBlock, bulk: bulkWhy, transferOne: transferWhy, search: searchBlock(identity, bucket, prefix) },
  };
}
