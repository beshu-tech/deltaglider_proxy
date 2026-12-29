// THE confirm loop of a config write that the server refuses until its storage rows, downgrades or open access are confirmed. No React: a mounted host answers.
import type { ConfirmHeaders } from './adminApi/core';
import { confirmListsOf, type ConfirmLists } from './confirmLists';
import { ConfirmableRefusal } from './errorHandling';

/** What the host shows: every row of one refusal (with their `all`) and every downgrade. */
export type StorageAsk = ConfirmLists;

/** The user's answer: `all@` of the rows (none without rows), the downgrades ticked and the open-access token ticked; null = cancelled. */
export type StorageAnswer = { storageAll: string | undefined; downgrades: string[]; openAccess?: string } | null;

type Asker = (ask: StorageAsk) => Promise<StorageAnswer>;

let asker: Asker | null = null;

/** The mounted host registers here; the returned function takes it back. */
export function registerStorageAsker(fn: Asker): () => void {
  asker = fn;
  return () => {
    if (asker === fn) asker = null;
  };
}

/** The lists of a refusal: a returned body or a thrown ConfirmableRefusal; null when there are none. */
function askOf(value: unknown): StorageAsk | null {
  return confirmListsOf(value instanceof ConfirmableRefusal ? value.refusal : value);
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

/** What a confirm loop answers: the last answer, the confirmations it sent, and whether the user cancelled the ask of a returned refusal. */
export interface ConfirmLoopResult<R> {
  answer: R;
  confirm: ConfirmHeaders | undefined;
  /** True when the user closed the ask: the answer is the refusal, and the caller sends nothing more. */
  cancelled: boolean;
}

function confirmed(base: ConfirmHeaders | undefined, said: NonNullable<StorageAnswer>): ConfirmHeaders {
  return { ...base, ...(said.storageAll ? { storageAll: said.storageAll } : {}), ...(said.openAccess ? { openAccess: said.openAccess } : {}), downgrades: [...(base?.downgrades ?? []), ...said.downgrades] };
}

/**
 * Send `send(confirm)`; while the server lists storage rows or downgrades (a returned refusal body or a thrown
 * ConfirmableRefusal), ask the host and send again with them confirmed. Without a host the refusal is the answer.
 * A cancel of a thrown refusal throws StorageAskCancelled; of a returned one, it answers `cancelled: true`.
 */
export async function confirmLoop<R>(send: (confirm: ConfirmHeaders | undefined) => Promise<R>, base?: ConfirmHeaders): Promise<ConfirmLoopResult<R>> {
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
      confirm = confirmed(base, said);
      continue;
    }
    if (!ask || round >= ROUNDS || !asker) return { answer, confirm, cancelled: false };
    const said = await asker(ask);
    if (!said) return { answer, confirm, cancelled: true };
    confirm = confirmed(base, said);
  }
}

/** [`confirmLoop`] for a write that needs only the answer: a cancel of a thrown refusal throws StorageAskCancelled, of a returned one answers the refusal. */
export async function withStorageConfirm<R>(send: (confirm: ConfirmHeaders | undefined) => Promise<R>, base?: ConfirmHeaders): Promise<R> {
  return (await confirmLoop(send, base)).answer;
}

/** The ticks of a refusal the page already holds (a dry run's), asked before the write so its first request carries them. Undefined: nothing to ask; null: cancelled. */
export async function confirmFirst(refusal: unknown): Promise<ConfirmHeaders | undefined | null> {
  const ask = askOf(refusal);
  if (!ask || !asker) return undefined;
  const said = await asker(ask);
  return said ? confirmed(undefined, said) : null;
}
