// Storage status: the disk-capacity answer (src/capacity.rs, GET /storage/status).
import { adminJson } from './core';

interface DiskSpot {
  path: string;
  free_bytes: number;
  total_bytes: number;
}

interface PausedBackend {
  name: string;
  path: string;
  free_bytes: number;
}

/** What the two cleanup buttons would free now (server: `Cleanup`). */
interface StorageCleanup {
  unfinished_uploads: { count: number; bytes: number };
  cached_bytes: number;
}

/** The admin view: the `state` field tells the shapes apart. */
export type AdminStorageStatus = AdminStorageState & { cleanup: StorageCleanup };

type AdminStorageState =
  | { state: 'checking' | 'healthy'; largest_file: number }
  | { state: 'filling_up'; largest_file: number; disk: DiskSpot; measured_secs_ago: number | null }
  | { state: 'large_paused'; largest_file: number; disk: DiskSpot | null; measured_secs_ago: number | null }
  | { state: 'spool_unusable'; largest_file: number; path: string }
  | {
      state: 'backend_paused';
      largest_file: number;
      backends: PausedBackend[];
      large_uploads_paused: boolean;
      measured_secs_ago: number | null;
    };

/** Every other session: no path, no backend name, no free-space figure. */
interface BrowserStorageStatus {
  largest_file: number;
  uploads_paused: boolean;
}

export type StorageStatus = AdminStorageStatus | BrowserStorageStatus;

/** Pure: the admin view has a `state`; the browser view has none. */
export function isAdminStatus(status: StorageStatus): status is AdminStorageStatus {
  return 'state' in status;
}

export function getStorageStatus(): Promise<StorageStatus> {
  return adminJson<StorageStatus>('/api/admin/storage/status');
}

/** The outcome of a cleanup request: `removed` uploads, `freed_bytes` of spool. */
export interface StorageCleanupDone {
  removed: number;
  freed_bytes: number;
}

/** Remove the unfinished uploads. The server picks them: the request names none. */
export function removeUnfinishedUploads(): Promise<StorageCleanupDone> {
  return adminJson<StorageCleanupDone>('/api/admin/storage/cleanup/uploads', {
    method: 'POST',
    context: 'Remove unfinished uploads',
  });
}

/** Drop the cached files that no download uses. */
export function clearCachedFiles(): Promise<StorageCleanupDone> {
  return adminJson<StorageCleanupDone>('/api/admin/storage/cleanup/cache', {
    method: 'POST',
    context: 'Clear cached files',
  });
}
