/**
 * Folder-size wording. A folder size comes from the newest scan of the folder
 * (or of a folder above it). A scan sends a HEAD for each object whose
 * original size the listing does not tell; when such a HEAD fails, that
 * object counts its stored size, so the total is approximate. The UI says so,
 * and says how old the scan is.
 */
import { relativeTime } from './utils';

/** How exact a folder size is. */
export type FolderSizeBound = 'exact' | 'about';

export function folderSizeBound(scan: { estimated?: boolean }): FolderSizeBound {
  return scan.estimated ? 'about' : 'exact';
}

/** Cell text: `≈ 12 MiB`, or the size. */
export function folderSizeText(formattedSize: string, bound: FolderSizeBound = 'exact'): string {
  return bound === 'about' ? `≈ ${formattedSize}` : formattedSize;
}

/** Hover text for a folder size, with the age of its scan when known. */
export function folderSizeTitle(
  files: number,
  bound: FolderSizeBound = 'exact',
  scannedAt?: string,
  now?: number,
): string {
  const count = `${files.toLocaleString()} ${files === 1 ? 'file' : 'files'}`;
  const age = scannedAt ? ` Scanned ${relativeTime(scannedAt, { now })}.` : '';
  if (bound === 'about') {
    return (
      `${count}. About this size: the scan could not read the original size of some files, ` +
      `so they count their stored size, which can be smaller or larger.${age}`
    );
  }
  return `${count}. Original size of the files.${age}`;
}
