import { useCallback } from 'react';
import type { DialogTarget } from '../kit/Dialog';
import { precheckUpload, type UploadLimits } from '../uploadPrecheck';
import { objectExists } from '../objectExists';
import { uploadQuestion } from './uploadsView';
import type { NextUploads } from './useNextUploads';

type Answer = 'cancel' | 'extra' | 'action';
type Question = (
  a: { title: string; body: string[]; actionLabel: string; extraLabel?: string } & ({ destructive: true; target: DialogTarget } | { destructive?: false; target?: DialogTarget }),
) => Promise<Answer>;

/** The path a file gets under the folder (a dropped folder keeps its tree). */
function relativePath(file: File): string {
  const rel = (file as File & { webkitRelativePath?: string }).webkitRelativePath || file.name;
  return rel.replace(/^\/+/, '').replace(/\/{2,}/g, '/');
}

/** HEAD each key, at most `limit` at a time: the keys that exist. */
async function existingKeys(keys: string[], bucket: string, canList: (key: string) => boolean, limit = 4): Promise<string[]> {
  const found: string[] = [];
  let next = 0;
  const worker = async () => {
    while (next < keys.length) {
      const key = keys[next++];
      if (await objectExists(key, bucket, canList(key))) found.push(key);
    }
  };
  await Promise.all(Array.from({ length: Math.min(limit, keys.length) }, worker));
  return keys.filter((k) => found.includes(k));
}

/**
 * Uploads into a folder (the one on screen unless the dialog names another): the pre-check refuses
 * what the server would, an existing key asks Skip or Replace, and the rest go out with
 * `If-None-Match: *` unless the user chose Replace. NextFrame shows one toast per batch.
 */
export function useUploadFlow({ uploads, bucket, prefix, limits, canList, question, failed }: {
  uploads: NextUploads | undefined;
  bucket: string;
  /** The folder on screen: '' or ends with '/'. */
  prefix: string;
  limits: UploadLimits;
  /** Whether the account may list this exact name (else the check asks the object itself). */
  canList: (key: string) => boolean;
  question: Question;
  failed: (e: unknown, fallback: string) => void;
}) {
  const start = useCallback(async (files: File[], folder: string = prefix) => {
    if (!uploads || files.length === 0) return;
    const { accepted, refused } = precheckUpload(files, limits);
    uploads.refuse(refused.map((r) => ({ id: `${Date.now()}-${Math.random().toString(36).slice(2, 8)}`, path: relativePath(r.file), reason: r.reason })));
    if (accepted.length === 0) return;
    const keyOf = (f: File) => `${folder}${relativePath(f)}`;
    let existing: string[];
    try {
      existing = await existingKeys(accepted.map(keyOf), bucket, canList);
    } catch (e) {
      failed(e, 'The upload cannot check the folder');
      return;
    }
    let send = accepted;
    let replace = new Set<string>();
    if (existing.length > 0) {
      const words = uploadQuestion(existing, bucket, folder, accepted.length);
      const choice = await question({ ...words, actionLabel: 'Replace Existing', destructive: true, target: { kind: 'Folder', name: `${bucket}/${folder}` }, extraLabel: 'Skip Existing' });
      if (choice === 'cancel') return;
      if (choice === 'action') replace = new Set(existing);
      else send = accepted.filter((f) => !existing.includes(keyOf(f)));
    }
    if (send.length === 0) return;
    const ids = uploads.addFiles(send, { bucket, destination: folder, ifNoneMatch: (key) => !replace.has(key) });
    uploads.track({ ids, bucket, prefix: folder });
  }, [uploads, limits, prefix, bucket, canList, question, failed]);

  const retry = useCallback((id: string) => {
    const item = uploads?.queue.find((i) => i.id === id);
    if (!uploads || !item) return;
    uploads.retryUpload(id);
    uploads.track({ ids: [id], bucket: item.bucket, prefix: item.destination ? `${item.destination}/` : '' });
  }, [uploads]);

  return { start, retry };
}
