import { useSyncExternalStore } from 'react';
import type { View } from './urlState';

const APP = 'DeltaGlider Proxy';

/** What a view shows beyond its name: the open folder, or the open document of the docs. */
export interface PageDetail {
  /** The folder path below the bucket, "" at the bucket root. */
  folder?: string;
  /** The title of the open document. */
  doc?: string;
}

/**
 * The browser-tab title for a view. Pure so the unit test can pin
 * it: the old inline table read the bucket once per view change, so a fresh
 * load (no bucket yet) showed "— DeltaGlider Proxy" and a bucket switch
 * never updated the tab.
 */
export function pageTitle(view: View, bucket: string, adminPageLabel?: string, detail: PageDetail = {}): string {
  switch (view) {
    case 'browser': {
      if (!bucket) return `Browse — ${APP}`;
      const folder = detail.folder?.replace(/\/+$/, '');
      return folder ? `${folder} · ${bucket} — ${APP}` : `${bucket} — ${APP}`;
    }
    case 'upload':
      return bucket ? `Upload to ${bucket} — ${APP}` : `Upload — ${APP}`;
    case 'docs':
      return detail.doc ? `${detail.doc} · Docs — ${APP}` : `Docs — ${APP}`;
    case 'admin':
      return adminPageLabel ? `${adminPageLabel} · Settings — ${APP}` : `Settings — ${APP}`;
  }
}

/** The level-1 heading of a view: the tab title without the product name, so the two never repeat each other. Pure. */
export function pageHeading(view: View, bucket: string, adminPageLabel?: string, detail: PageDetail = {}): string {
  switch (view) {
    case 'browser': {
      if (!bucket) return 'Browse buckets';
      const folder = detail.folder?.replace(/\/+$/, '');
      return `Objects in ${folder ? `${bucket}/${folder}` : bucket}`;
    }
    case 'upload':
      return bucket ? `Upload to ${bucket}` : 'Upload';
    case 'docs':
      return detail.doc ?? 'Documentation';
    case 'admin':
      return adminPageLabel ?? 'Settings';
  }
}

let openDoc: string | undefined;
const listeners = new Set<() => void>();

/** The docs viewer reports the title of the open document here; App puts it in the tab title and the heading. */
export function setOpenDocTitle(title: string | undefined): void {
  if (openDoc === title) return;
  openDoc = title;
  listeners.forEach((l) => l());
}

export function useOpenDocTitle(): string | undefined {
  return useSyncExternalStore(
    (l) => {
      listeners.add(l);
      return () => listeners.delete(l);
    },
    () => openDoc,
  );
}
