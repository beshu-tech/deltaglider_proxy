import { COMPRESSED_NOTICE_MIN_FILES, FILE_FORMATS_DOC_URL, type ListedObject, summarizeCompressed } from './fileFormats';
import { registerIdentityCache } from './identityCaches';
import { docsUrlToInAppHref } from './linkifyDocUrl';
import { readStorage, writeStorage } from './safeStorage';

/** The words of the notes around a folder listing, for both interfaces. */

/** `menu`: where the interface keeps its switch. */
export const onlyHiddenHint = (menu: 'account' | 'folder'): string =>
  `This folder holds only hidden system files. Turn on "Show ${menu === 'folder' ? 'System Files' : 'system files'}" in the ${menu} menu to see them.`;
export const MISSING_ON_BACKEND_HINT =
  "The bucket is in this proxy's configuration, but not on the backend it routes to. Check the bucket's backend under Settings, Storage, Buckets, or create the bucket on that backend.";
export const MISSING_ON_BACKEND_RE = /NoSuchBucket|bucket does not exist/i;

/** The proxy stores no folder markers, so an empty listing is as likely a typo in the path as an empty folder. */
export function nothingStoredHint(bucket: string, prefix: string, canUpload: boolean): string {
  return `Nothing is stored under ${bucket}/${prefix}. A folder exists only while it holds files, so check the path for a typo${canUpload ? ', or upload files to create it' : ''}.`;
}

/** The empty listing of a folder that the account may not list: say that, never "nothing is stored". */
export const CANNOT_LIST_TITLE = 'You cannot list this folder';
export function cannotListHint(bucket: string, prefix: string): string {
  return `Your account has no permission to list ${bucket}/${prefix}, so the proxy shows no objects, although it may hold some. Ask an administrator for list access.`;
}

/** An account with no visible bucket: the one sentence of both interfaces, on the browser and upload pages. */
export const NO_BUCKET_VISIBLE_HINT = 'This account cannot see any bucket. Ask an administrator for access.';

export const FILES_ONLY_TIP = {
  title: 'Signed in for files only',
  text: 'You connected with an access key, so you can browse buckets and objects, and copy, move, download or delete the ones your permissions allow. For folder sizes, metrics, and full bucket details in the inspector, open Settings and sign in as an administrator (bootstrap password or an admin IAM account, depending on your setup).',
};

const TIP_KEY = 'dg-file-browser-session-tip-dismissed';
const tipKey = (userKey: string) => `${TIP_KEY}:${userKey}`;
export const filesOnlyTipDismissed = (userKey: string): boolean => readStorage(tipKey(userKey)) === '1';
export const dismissFilesOnlyTip = (userKey: string): void => writeStorage(tipKey(userKey), '1');

// Folders whose notice the user closed in this page load; another user of the tab starts empty.
const dismissedFolders = new Set<string>();
registerIdentityCache(() => dismissedFolders.clear());
export const compressedNoticeDismissed = (location: string): boolean => dismissedFolders.has(location);
export const dismissCompressedNotice = (location: string): void => void dismissedFolders.add(location);

export interface CompressedNotice {
  headline: string;
  advice: string;
  linkLabel: string;
  /** The in-app docs path (no interface flag). */
  href: string;
}

/** The note over a folder whose compressed archives the proxy stored whole; null below the threshold. */
export function compressedNotice(objects: readonly ListedObject[]): CompressedNotice | null {
  const { count, extensions } = summarizeCompressed(objects);
  if (count < COMPRESSED_NOTICE_MIN_FILES) return null;
  const shown = extensions.slice(0, 3).map((e) => `.${e}`).join(', ') + (extensions.length > 3 ? ', …' : '');
  return {
    headline: `${count} compressed files here are stored whole (${shown}).`,
    advice:
      'A small change inside a plain gzip, xz or zstd file changes every byte after it, so its delta is as large as the file. Compress with gzip --rsyncable or use ZIP to store only what changes.',
    linkLabel: 'Which formats work well',
    href: docsUrlToInAppHref(FILE_FORMATS_DOC_URL) ?? FILE_FORMATS_DOC_URL,
  };
}
