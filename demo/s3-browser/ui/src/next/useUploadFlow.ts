import { useCallback, useEffect, useRef } from 'react';
import type { ToastMessage } from '../kit/logic';
import { precheckUpload, type UploadLimits } from '../uploadPrecheck';
import { objectExists } from './objectExists';
import { uploadBatchToast, uploadQuestion } from './uploadsView';
import type { NextUploads } from './useNextUploads';

type Answer = 'cancel' | 'extra' | 'action';
type Question = (a: { title: string; body: string[]; actionLabel: string; destructive?: boolean; extraLabel?: string }) => Promise<Answer>;

/** The path a file gets under the folder (a dropped folder keeps its tree). */
function relativePath(file: File): string {
  const rel = (file as File & { webkitRelativePath?: string }).webkitRelativePath || file.name;
  return rel.replace(/^\/+/, '').replace(/\/{2,}/g, '/');
}

/** HEAD each key, at most `limit` at a time: the keys that exist. */
async function existingKeys(keys: string[], bucket: string, limit = 4): Promise<string[]> {
  const found: string[] = [];
  let next = 0;
  const worker = async () => {
    while (next < keys.length) {
      const key = keys[next++];
      if (await objectExists(key, bucket)) found.push(key);
    }
  };
  await Promise.all(Array.from({ length: Math.min(limit, keys.length) }, worker));
  return keys.filter((k) => found.includes(k));
}

/**
 * Uploads into the folder on screen: the pre-check refuses what the server
 * would, an existing key asks Skip or Replace, and the rest go out with
 * `If-None-Match: *` unless the user chose Replace. One toast per batch.
 */
export function useUploadFlow({ uploads, bucket, prefix, limits, question, toast, failed, openFolder, arrived }: {
  uploads: NextUploads | undefined;
  bucket: string;
  /** The folder on screen: '' or ends with '/'. */
  prefix: string;
  limits: UploadLimits;
  question: Question;
  toast: (t: ToastMessage) => void;
  failed: (e: unknown, fallback: string) => void;
  openFolder: (bucket: string, prefix: string) => void;
  /** Objects arrived in that folder: refresh it when it is on screen. */
  arrived: (bucket: string, prefix: string) => void;
}) {
  const batches = useRef<{ ids: string[]; bucket: string; prefix: string }[]>([]);
  const latest = useRef({ toast, openFolder, arrived });
  useEffect(() => {
    latest.current = { toast, openFolder, arrived };
  });
  const queue = uploads?.queue;

  useEffect(() => {
    if (!queue) return;
    const byId = new Map(queue.map((i) => [i.id, i]));
    batches.current = batches.current.filter((b) => {
      const items = b.ids.flatMap((id) => byId.get(id) ?? []);
      if (items.some((i) => i.status === 'queued' || i.status === 'uploading' || i.status === 'completing')) return true;
      const { toast: show, openFolder: open, arrived: refresh } = latest.current;
      const t = uploadBatchToast(items, () => open(b.bucket, b.prefix));
      if (t) show(t);
      if (items.some((i) => i.status === 'success')) refresh(b.bucket, b.prefix);
      return false;
    });
  }, [queue]);

  const start = useCallback(async (files: File[]) => {
    if (!uploads || files.length === 0) return;
    const { accepted, refused } = precheckUpload(files, limits);
    uploads.refuse(refused.map((r) => ({ id: `${Date.now()}-${Math.random().toString(36).slice(2, 8)}`, path: relativePath(r.file), reason: r.reason })));
    if (accepted.length === 0) return;
    const keyOf = (f: File) => `${prefix}${relativePath(f)}`;
    let existing: string[];
    try {
      existing = await existingKeys(accepted.map(keyOf), bucket);
    } catch (e) {
      failed(e, 'The upload cannot check the folder');
      return;
    }
    let send = accepted;
    let replace = new Set<string>();
    if (existing.length > 0) {
      const words = uploadQuestion(existing, bucket, prefix, accepted.length);
      const choice = await question({ ...words, actionLabel: 'Replace Existing', destructive: true, extraLabel: 'Skip Existing' });
      if (choice === 'cancel') return;
      if (choice === 'action') replace = new Set(existing);
      else send = accepted.filter((f) => !existing.includes(keyOf(f)));
    }
    if (send.length === 0) return;
    const ids = uploads.addFiles(send, { bucket, destination: prefix, ifNoneMatch: (key) => !replace.has(key) });
    batches.current.push({ ids, bucket, prefix });
  }, [uploads, limits, prefix, bucket, question, failed]);

  const retry = useCallback((id: string) => {
    const item = uploads?.queue.find((i) => i.id === id);
    if (!uploads || !item) return;
    uploads.retryUpload(id);
    batches.current.push({ ids: [id], bucket: item.bucket, prefix: item.destination ? `${item.destination}/` : '' });
  }, [uploads]);

  return { start, retry };
}
