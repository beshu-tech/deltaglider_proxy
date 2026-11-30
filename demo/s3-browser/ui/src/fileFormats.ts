// Pure: which listed files are compressed archives or packages that the proxy
// stored whole. Mirrors the "Compressed archive" and "Compressed package" rows
// of docs/product/reference/file-formats.md (parity: fileFormats.test.ts).

/** Extensions without the dot, lowercase. Multi-part ones (`tar.gz`) are listed for parity with the docs. */
export const COMPRESSED_EXTENSIONS: readonly string[] = [
  // Compressed archives
  'gz', 'tar.gz', 'tgz', 'bz2', 'tar.bz2', 'tbz2', 'tbz', 'xz', 'tar.xz', 'txz', 'lzma', 'tlz', 'lz',
  'zst', 'zstd', 'tar.zst', 'tzst', 'lz4', 'lzo', 'br', 'sz', 'zlib', 'zz', 'z', 'taz', '7z', 'rar',
  'cab', 'arj', 'lzh', 'lha', 'sit', 'sitx', 'squashfs', 'sqfs',
  // Compressed packages
  'deb', 'udeb', 'rpm', 'pkg.tar.zst', 'pkg.tar.xz', 'ipk', 'opk', 'mender', 'raucb', 'crate', 'gem', 'conda', 'box',
  'snap', 'appimage', 'flatpak', 'msi', 'pkg',
];

/** The compressed types that the proxy tries as a delta by default (`gzip --rsyncable` deltas well). */
export const DELTA_TRIED_COMPRESSED: readonly string[] = ['gz', 'tgz'];

/** A folder with this many compressed files stored whole shows the notice. */
export const COMPRESSED_NOTICE_MIN_FILES = 3;

/** The public docs page with the full table (rewritten to the in-app viewer by callers). */
export const FILE_FORMATS_DOC_URL = 'https://deltaglider.com/docs/reference/file-formats';

// Every multi-part entry ends in a listed single extension (`tar.gz` → `gz`), so the last one decides.
const LAST_SEGMENT = new Set(COMPRESSED_EXTENSIONS.filter((e) => !e.includes('.')));

/** The compressed extension of `key` (its last one, lowercase: `gz` for `a.tar.gz`), or null. */
export function compressedExtension(key: string): string | null {
  const name = key.slice(key.lastIndexOf('/') + 1);
  const dot = name.lastIndexOf('.');
  if (dot <= 0) return null;
  const ext = name.slice(dot + 1).toLowerCase();
  return LAST_SEGMENT.has(ext) ? ext : null;
}

/** A listed object: its key and, when the listing has the facts, how the proxy stored it. */
export interface ListedObject {
  key: string;
  storageType?: string;
}

/**
 * A compressed file the proxy stored whole: listed as `passthrough`, or with no
 * listed facts and a type the proxy never tries as a delta. A `.gz` stored as a
 * delta is rsyncable (or the folder's baseline) and does not count.
 */
function storedWholeCompressed(o: ListedObject): string | null {
  const ext = compressedExtension(o.key);
  if (!ext) return null;
  if (o.storageType === 'passthrough') return ext;
  return o.storageType === undefined && !DELTA_TRIED_COMPRESSED.includes(ext) ? ext : null;
}

export interface CompressedSummary {
  /** How many objects are compressed archives or packages stored whole. */
  count: number;
  /** Their distinct extensions (`gz`, not `tar.gz`), most frequent first. */
  extensions: string[];
}

/** Count the compressed files stored whole among `objects` and name their extensions. */
export function summarizeCompressed(objects: readonly ListedObject[]): CompressedSummary {
  const byExt = new Map<string, number>();
  let count = 0;
  for (const o of objects) {
    const ext = storedWholeCompressed(o);
    if (!ext) continue;
    count++;
    byExt.set(ext, (byExt.get(ext) ?? 0) + 1);
  }
  const extensions = [...byExt.entries()].sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0])).map(([e]) => e);
  return { count, extensions };
}
