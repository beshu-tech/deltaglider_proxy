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
  /** Bulk-bar actions: the permission AND a session that allows bulk requests. */
  bulk: { delete: boolean; copy: boolean; move: boolean; zip: boolean };
  /** Copy To and Move To of one row (its row menu): the bulk rules for that row alone. */
  transferOne: (rowKey: RowKey) => { copy: boolean; move: boolean };
}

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
  const every = (action: 'read' | 'delete') =>
    hasBucket && selected.length > 0 && selected.every((key) => canUse(identity, action, bucket, key));

  const canAdmin =
    identity?.mode === 'bootstrap' || identity?.mode === 'open' || identity?.user?.is_admin === true;
  const canWriteAt = (folder: string) => hasBucket && !bucketBusy && canUse(identity, 'write', bucket, folder);
  const canWriteFolder = canWriteAt(prefix);
  // The upload page opens at the folder the user is in, even a read-only
  // one: it says so there and offers the writable prefixes.
  const canUpload = hasBucket && !bucketBusy && (canWriteFolder || writablePrefixes.length > 0);
  const canReadSelected = every('read');
  const canDeleteSelected = !bucketBusy && every('delete');
  const canCopySelected = canReadSelected && canWriteFolder;
  const canMoveSelected = canCopySelected && canDeleteSelected;
  const inspected = hasBucket && inspectedKey !== null;
  const bulkOk = session.canUseBulkActions;

  return {
    canAdmin,
    canCreateBucket: canUse(identity, 'admin'),
    canReadFolder: !hasBucket || canUse(identity, 'read', bucket, prefix) || canUse(identity, 'list', bucket, prefix),
    canListFolder: !hasBucket || canUse(identity, 'list', bucket, prefix),
    canListObject: (key) => !hasBucket || canUse(identity, 'list', bucket, key),
    canWriteFolder,
    canWriteAt,
    canUpload,
    canReadInspected: inspected && canUse(identity, 'read', bucket, inspectedKey ?? ''),
    canDeleteInspected: inspected && canUse(identity, 'delete', bucket, inspectedKey ?? ''),
    canDeleteObject: (key) => hasBucket && !bucketBusy && canUse(identity, 'delete', bucket, key),
    bulk: {
      delete: canDeleteSelected && bulkOk,
      copy: canCopySelected && bulkOk,
      move: canMoveSelected && bulkOk,
      zip: canReadSelected && bulkOk,
    },
    transferOne: (rowKey) => {
      const key = permissionKey(rowKey);
      const copy = hasBucket && canUse(identity, 'read', bucket, key) && canWriteFolder && bulkOk;
      return { copy, move: copy && !bucketBusy && canUse(identity, 'delete', bucket, key) };
    },
  };
}
