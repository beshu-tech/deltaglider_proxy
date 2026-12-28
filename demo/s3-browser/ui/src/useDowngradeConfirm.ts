// The explicit confirm of a refused downgrade, storage or open-access change: each subject needs its own tick, and only ticked subjects go in the request.
import { useCallback, useState } from 'react';
import type { EncryptionDowngrade } from './encryptionDowngrade';
import type { OpenAccessChange } from './openAccess';
import { storageRows, type StorageChange, type StorageRefusal } from './storageChange';

export interface DowngradeConfirm {
  /** Every subject that the server listed for this text, in the order of the first listing. */
  rows: EncryptionDowngrade[];
  /** The subjects the user ticked: the only ones a request may confirm. */
  ticked: string[];
  isTicked: (subject: string) => boolean;
  toggle: (subject: string, on: boolean) => void;
  /** The server listed these: they join the rows, ticked or not (a tick is never set here). */
  listed: (list: EncryptionDowngrade[]) => void;
  /** The storage rows of the newest refusal of this text. */
  storage: StorageChange[];
  isStorageTicked: (token: string) => boolean;
  toggleStorage: (token: string, on: boolean) => void;
  /** The server refused with storage rows: they replace the old ones, nothing ticked. */
  storageListed: (refusal: StorageRefusal) => void;
  /** `all@<digest>` once every storage row is ticked, else undefined. */
  storageAll: string | undefined;
  /** True when there is no storage row or every one is ticked. */
  allStorageTicked: boolean;
  /** The open-access change of the newest refusal of this text; null when it names none. */
  openAccess: OpenAccessChange | null;
  isOpenAccessTicked: boolean;
  toggleOpenAccess: (on: boolean) => void;
  /** The server refused with an open-access change: it replaces the old one, not ticked. */
  openAccessListed: (change: OpenAccessChange) => void;
  /** The token once the change is ticked, else undefined. */
  openAccessToken: string | undefined;
  /** The text changed or the dialog stepped back: nothing stays ticked. */
  reset: () => void;
}

/** One state for both UIs. */
export function useDowngradeConfirm(): DowngradeConfirm {
  const [rows, setRows] = useState<EncryptionDowngrade[]>([]);
  const [ticked, setTicked] = useState<string[]>([]);
  const [storage, setStorage] = useState<{ rows: StorageChange[]; all: string | undefined }>({ rows: [], all: undefined });
  const [storageTicked, setStorageTicked] = useState<string[]>([]);
  const [openAccess, setOpenAccess] = useState<OpenAccessChange | null>(null);
  const [openTicked, setOpenTicked] = useState(false);
  // Stable: a caller may list them in an effect's dependencies.
  const toggle = useCallback((s: string, on: boolean) => setTicked((t) => flip(t, s, on)), []);
  const listed = useCallback((list: EncryptionDowngrade[]) => setRows((r) => [...r, ...list.filter((d) => !r.some((x) => x.subject === d.subject))]), []);
  const toggleStorage = useCallback((s: string, on: boolean) => setStorageTicked((t) => flip(t, s, on)), []);
  const storageListed = useCallback((refusal: StorageRefusal) => {
    setStorage({ rows: storageRows(refusal), all: refusal.storage_confirm_all });
    setStorageTicked([]);
  }, []);
  const openAccessListed = useCallback((change: OpenAccessChange) => {
    setOpenAccess(change);
    setOpenTicked(false);
  }, []);
  const reset = useCallback(() => {
    setOpenAccess(null);
    setOpenTicked(false);
    setRows([]);
    setTicked([]);
    setStorage({ rows: [], all: undefined });
    setStorageTicked([]);
  }, []);
  const allStorageTicked = storage.rows.every((r) => storageTicked.includes(r.token));
  return {
    rows,
    ticked,
    isTicked: (s) => ticked.includes(s),
    toggle,
    listed,
    storage: storage.rows,
    isStorageTicked: (s) => storageTicked.includes(s),
    toggleStorage,
    storageListed,
    storageAll: storage.rows.length > 0 && allStorageTicked ? storage.all : undefined,
    allStorageTicked,
    openAccess,
    isOpenAccessTicked: openTicked,
    toggleOpenAccess: setOpenTicked,
    openAccessListed,
    openAccessToken: openAccess && openTicked ? openAccess.token : undefined,
    reset,
  };
}

function flip(list: string[], key: string, on: boolean): string[] {
  return on ? (list.includes(key) ? list : [...list, key]) : list.filter((x) => x !== key);
}
