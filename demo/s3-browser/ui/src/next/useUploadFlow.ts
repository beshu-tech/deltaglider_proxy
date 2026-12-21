import { useCallback, useEffect, useRef } from 'react';
import type { DialogTarget } from '../kit/Dialog';
import { precheckUpload, type UploadLimits } from '../uploadPrecheck';
import { nameState, type NameState } from '../objectExists';
import { NEXT_ANSWERS } from '../overwriteWords';
import { allSkippedTitle, lostRace, SKIPPED_REASON, uploadQuestion } from './uploadsView';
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

const RUNNING = new Set(['queued', 'uploading', 'completing']);
const newId = () => `${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;

/** Check each key, at most `limit` at a time. */
async function nameStates(keys: string[], bucket: string, canList: (key: string) => boolean, canRead: (key: string) => boolean, limit = 4): Promise<Map<string, NameState>> {
  const states = new Map<string, NameState>();
  let next = 0;
  const worker = async () => {
    while (next < keys.length) {
      const key = keys[next++];
      states.set(key, await nameState(key, bucket, canList(key), canRead(key)));
    }
  };
  await Promise.all(Array.from({ length: Math.min(limit, keys.length) }, worker));
  return states;
}

/** A batch whose files went out while an account that may not look could not tell if the name was taken. */
interface Unsure {
  ids: string[];
  /** The ids whose key the name check could not look up: their write may answer 412 (the object exists). */
  unsure: Set<string>;
  bucket: string;
  folder: string;
  skipped: number;
  /** Ids the queue showed at least once (it reaches React in batches: an id not shown yet is not settled). */
  seen: Set<string>;
}

/**
 * Uploads into a folder (the one on screen unless the dialog names another): the pre-check refuses
 * what the server would, an existing key asks Skip or Replace, and the rest go out with
 * `If-None-Match: *` unless the user chose Replace. A name check that the server refuses (an account
 * that may only write) is "unknown", not "denied": that write goes out with `If-None-Match: *`, and a
 * 412 asks the same question then. NextFrame shows one toast per batch.
 */
export function useUploadFlow({ uploads, bucket, prefix, limits, canList, canRead, question, failed, told }: {
  uploads: NextUploads | undefined;
  bucket: string;
  /** The folder on screen: '' or ends with '/'. */
  prefix: string;
  limits: UploadLimits;
  /** Whether the account may list this exact name (else the check asks the object itself). */
  canList: (key: string) => boolean;
  /** Whether the account may read this exact name (else the check asks nothing: a HEAD is a sure 403). */
  canRead: (key: string) => boolean;
  question: Question;
  failed: (e: unknown, fallback: string) => void;
  /** A toast for a result that has no batch to report it (every file skipped). */
  told: (title: string) => void;
}) {
  const unsure = useRef<Unsure[]>([]);
  const asking = useRef(false);
  const latest = useRef({ uploads, question });
  useEffect(() => {
    latest.current = { uploads, question };
  });

  /** False when the user went back (Cancel in the question): nothing was sent and the files stay staged. */
  const start = useCallback(async (files: File[], folder: string = prefix): Promise<boolean> => {
    if (!uploads || files.length === 0) return true;
    const { accepted, refused } = precheckUpload(files, limits);
    const refuse = () => uploads.refuse(refused.map((r) => ({ id: newId(), path: relativePath(r.file), reason: r.reason })));
    if (accepted.length === 0) {
      refuse();
      return true;
    }
    const keyOf = (f: File) => `${folder}${relativePath(f)}`;
    let states: Map<string, NameState>;
    try {
      states = await nameStates(accepted.map(keyOf), bucket, canList, canRead);
    } catch (e) {
      failed(e, 'The upload cannot check the folder');
      return false;
    }
    const existing = accepted.map(keyOf).filter((k) => states.get(k) === 'taken');
    let send = accepted;
    let replace = new Set<string>();
    let skipped = 0;
    if (existing.length > 0) {
      const words = uploadQuestion(existing, accepted.length);
      const choice = await question({ ...words, actionLabel: NEXT_ANSWERS.replace, destructive: true, target: { kind: 'Folder', name: `${bucket}/${folder}` }, extraLabel: NEXT_ANSWERS.skip });
      if (choice === 'cancel') return false;
      if (choice === 'action') replace = new Set(existing);
      else {
        const left = accepted.filter((f) => existing.includes(keyOf(f)));
        send = accepted.filter((f) => !existing.includes(keyOf(f)));
        skipped = left.length;
        uploads.skip(left.map((f) => ({ id: newId(), path: relativePath(f), reason: SKIPPED_REASON })));
      }
    }
    refuse();
    if (send.length === 0) {
      told(allSkippedTitle(skipped));
      return true;
    }
    const ids = uploads.addFiles(send, { bucket, destination: folder, ifNoneMatch: (key) => !replace.has(key) });
    const guess = new Set(ids.filter((_, i) => states.get(keyOf(send[i])) === 'unknown'));
    if (guess.size === 0) uploads.track({ ids, bucket, prefix: folder, skipped });
    else {
      uploads.holdForAnswer(ids.filter((id) => guess.has(id)));
      unsure.current.push({ ids, unsure: guess, bucket, folder, skipped, seen: new Set() });
    }
    return true;
  }, [uploads, limits, prefix, bucket, canList, canRead, question, failed, told]);

  // A batch with names nobody could look up waits for its writes: a 412 means the object exists, so ask then.
  const queue = uploads?.queue;
  useEffect(() => {
    if (!queue || asking.current) return;
    const byId = new Map(queue.map((i) => [i.id, i]));
    for (const b of unsure.current) for (const id of b.ids) if (byId.has(id)) b.seen.add(id);
    const at = unsure.current.findIndex((b) => b.ids.every((id) => b.seen.has(id) && !RUNNING.has(byId.get(id)?.status ?? 'success')));
    if (at < 0) return;
    const batch = unsure.current[at];
    const taken = batch.ids.filter((id) => batch.unsure.has(id) && lostRace(byId.get(id)?.error));
    if (taken.length === 0) {
      unsure.current.splice(at, 1);
      latest.current.uploads?.releaseAnswer(batch.ids);
      latest.current.uploads?.trackSettled({ ids: batch.ids, bucket: batch.bucket, prefix: batch.folder, skipped: batch.skipped });
      return;
    }
    asking.current = true;
    const keys = taken.map((id) => byId.get(id)!.key);
    void (async () => {
      const words = uploadQuestion(keys, keys.length);
      const choice = await latest.current.question({ ...words, actionLabel: NEXT_ANSWERS.replace, destructive: true, target: { kind: 'Folder', name: `${batch.bucket}/${batch.folder}` }, extraLabel: NEXT_ANSWERS.skip });
      const now = latest.current.uploads;
      unsure.current = unsure.current.filter((b) => b !== batch);
      if (now) {
        now.releaseAnswer(batch.ids);
        if (choice === 'action') {
          for (const id of taken) now.retryUpload(id, { replace: true });
          now.track({ ids: batch.ids, bucket: batch.bucket, prefix: batch.folder, skipped: batch.skipped });
        } else {
          now.skip(taken.map((id) => ({ id: newId(), path: byId.get(id)!.key.slice(batch.folder.length), reason: SKIPPED_REASON })));
          for (const id of taken) now.removeUpload(id);
          const rest = batch.ids.filter((id) => !taken.includes(id));
          const skipped = batch.skipped + taken.length;
          if (rest.length > 0) now.track({ ids: rest, bucket: batch.bucket, prefix: batch.folder, skipped });
          else told(allSkippedTitle(skipped));
        }
      }
      asking.current = false;
    })();
  }, [queue, told]);

  const retry = useCallback((id: string) => {
    const item = uploads?.queue.find((i) => i.id === id);
    if (!uploads || !item) return;
    uploads.retryUpload(id);
    uploads.track({ ids: [id], bucket: item.bucket, prefix: item.destination ? `${item.destination}/` : '', skipped: 0 });
  }, [uploads]);

  return { start, retry };
}
