/**
 * The words of the Storage card and the admin banner, from the capacity
 * status. Pure: the copy is a contract (one sentence when healthy; when not,
 * what is wrong and what to do), so the whole table is unit-tested.
 */
import { formatBytes } from './utils';
import type { AdminStorageStatus } from './adminApi';

/** A size in plain words: "37 GiB", "1.5 GiB" (whole numbers from 10 up). */
export function sizeWords(bytes: number): string {
  const m = /^([\d.]+) (\w+)$/.exec(formatBytes(bytes));
  if (!m) return formatBytes(bytes);
  const n = Number(m[1]);
  return `${n >= 10 ? Math.round(n) : n} ${m[2]}`;
}

export type StorageTone = 'ACCENT_GREEN' | 'ACCENT_BLUE' | 'ACCENT_AMBER' | 'ACCENT_RED';

export interface StorageCardCopy {
  title: string;
  tone: StorageTone;
  /** One sentence per line. */
  lines: string[];
  /** The muted last line, what to do or what happens next. */
  hint?: string;
  /** The "Change the limit" link (healthy only). */
  changeLimit: boolean;
  /** Disk paths that the lines name, so the card can set them in the code face. */
  paths: string[];
}

const RESUME = 'Uploads resume by themselves when space is free.';

export function storageCardCopy(s: AdminStorageStatus): StorageCardCopy {
  const buttons = cleanupButtons(s);
  const limit = `You can upload files up to ${sizeWords(s.largest_file)}.`;
  switch (s.state) {
    case 'healthy':
      return { title: 'Disk space is healthy', tone: 'ACCENT_GREEN', lines: [limit], changeLimit: true, paths: [] };
    case 'checking':
      return { title: 'Checking the disk', tone: 'ACCENT_BLUE', lines: [limit], changeLimit: false, paths: [] };
    case 'filling_up':
      return {
        title: 'The disk is filling up',
        tone: 'ACCENT_AMBER',
        lines: [`Uploads will pause when ${s.disk.path} is full. It has ${sizeWords(s.disk.free_bytes)} left.`],
        hint: buttons.uploads || buttons.cache ? 'Free up space on that disk, or clean up here:' : 'Free up space on that disk.',
        changeLimit: false,
        paths: [s.disk.path],
      };
    case 'large_paused':
      return {
        title: 'Large uploads are paused',
        tone: 'ACCENT_RED',
        lines: [
          `${s.disk ? `The disk ${s.disk.path}` : 'The disk'} is full. Small files may still upload. Downloads still work.`,
        ],
        hint: RESUME,
        changeLimit: false,
        paths: s.disk ? [s.disk.path] : [],
      };
    case 'spool_unusable':
      return {
        title: 'The spool directory cannot be written',
        tone: 'ACCENT_RED',
        lines: [`The proxy cannot write to ${s.path}. Large uploads fail. Small files may still upload. Downloads still work.`],
        hint: 'Fix the permissions or the disk of that directory. The proxy checks again by itself.',
        changeLimit: false,
        paths: [s.path],
      };
    case 'backend_paused': {
      const lines = s.backends.map((b) => `The disk ${b.path} is full. Uploads to its buckets are paused. Downloads still work.`);
      return { title: 'Uploads are paused', tone: 'ACCENT_RED', lines, hint: RESUME, changeLimit: false, paths: s.backends.map((b) => b.path) };
    }
  }
}

const plural = (n: number, one: string, many: string) => (n === 1 ? one : many);

export interface CleanupButtons {
  /** "Remove {n} unfinished uploads ({bytes})"; absent when there is none. */
  uploads?: string;
  /** "Clear cached files ({bytes})"; absent when nothing is cached. */
  cache?: string;
}

/** The cleanup buttons of a state that is not healthy; each is hidden when its count is 0. */
export function cleanupButtons(s: AdminStorageStatus): CleanupButtons {
  if (s.state === 'healthy' || s.state === 'checking' || s.state === 'spool_unusable') return {};
  const { unfinished_uploads: u, cached_bytes } = s.cleanup;
  return {
    uploads:
      u.count > 0 ? `Remove ${u.count} unfinished ${plural(u.count, 'upload', 'uploads')} (${sizeWords(u.bytes)})` : undefined,
    cache: cached_bytes > 0 ? `Clear cached files (${sizeWords(cached_bytes)})` : undefined,
  };
}

/** The toast after "Remove unfinished uploads". */
export function uploadsRemovedToast(done: { removed: number; freed_bytes: number }): string {
  if (done.removed === 0) return 'Nothing to remove.';
  return `Removed ${done.removed} ${plural(done.removed, 'upload', 'uploads')}. ${sizeWords(done.freed_bytes)} is free.`;
}

/** The toast after "Clear cached files". */
export function cacheClearedToast(done: { freed_bytes: number }): string {
  if (done.freed_bytes === 0) return 'Nothing to remove.';
  return `Cleared ${sizeWords(done.freed_bytes)} of cached files.`;
}

/** The banner line on every admin page; null when nothing is wrong. */
export function storageBannerCopy(s: AdminStorageStatus): { text: string; tone: StorageTone } | null {
  switch (s.state) {
    case 'filling_up':
      return { text: 'The disk is filling up. Uploads will pause when it is full.', tone: 'ACCENT_AMBER' };
    case 'large_paused':
      return { text: 'Large uploads are paused: the disk is full.', tone: 'ACCENT_RED' };
    case 'backend_paused':
      return { text: 'Uploads are paused: the disk is full.', tone: 'ACCENT_RED' };
    case 'spool_unusable':
      return { text: 'Large uploads fail: the proxy cannot write to its spool directory.', tone: 'ACCENT_RED' };
    default:
      return null;
  }
}
