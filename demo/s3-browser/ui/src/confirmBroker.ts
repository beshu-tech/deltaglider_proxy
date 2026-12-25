// THE confirm loop of a config write that the server refuses until its storage rows are confirmed. No React: a mounted host answers.
import type { ConfirmHeaders } from './adminApi/core';
import type { EncryptionDowngrade } from './encryptionDowngrade';
import { ConfirmableRefusal } from './errorHandling';
import { storageRows, type StorageChange, type StorageRefusal } from './storageChange';

/** What the host shows: every row of one refusal, and the downgrades that ride with it. */
export interface StorageAsk {
  rows: StorageChange[];
  all: string;
  downgrades: EncryptionDowngrade[];
}

/** The user's answer: every row ticked (`storageAll`) and the downgrades ticked; null = cancelled. */
export type StorageAnswer = { storageAll: string; downgrades: string[] } | null;

type Asker = (ask: StorageAsk) => Promise<StorageAnswer>;

let asker: Asker | null = null;

/** The mounted host registers here; the returned function takes it back. */
export function registerStorageAsker(fn: Asker): () => void {
  asker = fn;
  return () => {
    if (asker === fn) asker = null;
  };
}

/** The rows of a refusal: a returned body or a thrown ConfirmableRefusal; null when there are none. */
function askOf(value: unknown): StorageAsk | null {
  const body = (value instanceof ConfirmableRefusal ? value.refusal : value) as (StorageRefusal & { encryption_downgrades?: EncryptionDowngrade[] }) | null;
  const rows = storageRows(body);
  if (rows.length === 0 || !body?.storage_confirm_all) return null;
  return { rows, all: body.storage_confirm_all, downgrades: body.encryption_downgrades ?? [] };
}

/** The user closed the tick dialog: the refusal stands, and it is no failure to show. A caller that shows errors checks for it first. */
export class StorageAskCancelled extends ConfirmableRefusal {
  constructor(refusal: ConfirmableRefusal) {
    super(refusal.message, refusal.status, refusal.refusal);
    this.name = 'StorageAskCancelled';
  }
}

/** At most this many refusal rounds: a change that another admin keeps moving stops asking. */
const ROUNDS = 3;

/**
 * Send `send(confirm)`; while the server names storage rows (a returned refusal body or a thrown
 * ConfirmableRefusal), ask the host and send again with them confirmed. Without a host, or when
 * the user cancels, the refusal is the answer. Returns the answer and the confirmations it sent.
 */
export async function confirmLoop<R>(send: (confirm: ConfirmHeaders | undefined) => Promise<R>, base?: ConfirmHeaders): Promise<{ answer: R; confirm: ConfirmHeaders | undefined }> {
  let confirm = base;
  for (let round = 0; ; round++) {
    let answer: R;
    let ask: StorageAsk | null;
    try {
      answer = await send(confirm);
      ask = askOf(answer);
    } catch (e) {
      ask = askOf(e);
      if (!ask || round >= ROUNDS || !asker) throw e;
      const said = await asker(ask);
      if (!said) throw e instanceof ConfirmableRefusal ? new StorageAskCancelled(e) : e;
      confirm = { ...base, storageAll: said.storageAll, downgrades: [...(base?.downgrades ?? []), ...said.downgrades] };
      continue;
    }
    if (!ask || round >= ROUNDS || !asker) return { answer, confirm };
    const said = await asker(ask);
    if (!said) return { answer, confirm };
    confirm = { ...base, storageAll: said.storageAll, downgrades: [...(base?.downgrades ?? []), ...said.downgrades] };
  }
}

/** [`confirmLoop`] for a caller that needs only the answer. */
export async function withStorageConfirm<R>(send: (confirm: ConfirmHeaders | undefined) => Promise<R>, base?: ConfirmHeaders): Promise<R> {
  return (await confirmLoop(send, base)).answer;
}
