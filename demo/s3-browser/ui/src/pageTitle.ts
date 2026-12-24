import { useSyncExternalStore } from 'react';
import { showText } from './displayText';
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
  return showText(titleOf(view, bucket, adminPageLabel, detail));
}

function titleOf(view: View, bucket: string, adminPageLabel: string | undefined, detail: PageDetail): string {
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

/** The Settings page that a tab names: the open thing, the item, the setup wizard, "not found", else the page label (every page has a name). Pure. */
export function adminTabLabel(target: { kind: 'page'; route: { page: string } } | { kind: 'missing' } | null | undefined, subject: string | undefined, itemName: string | null | undefined, label: string | undefined, words: (fixed: string) => string = (fixed) => fixed): string | undefined {
  // `words` styles the words of the product (the new interface writes them in title case); a subject or an item is data.
  if (target?.kind === 'missing') return words('Page not found');
  if (target?.kind === 'page' && target.route.page === 'setup') return words('Setup wizard');
  if (subject) return subject;
  return itemName ?? (label === undefined ? label : words(label));
}

/** The level-1 heading of a view: the tab title without the product name, so the two never repeat each other. Pure. */
export function pageHeading(view: View, bucket: string, detail: PageDetail = {}): string {
  return showText(headingOf(view, bucket, detail));
}

function headingOf(view: View, bucket: string, detail: PageDetail): string {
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
    // The page's own visible heading (level 2) names the page: the h1 names the area, so a reader does not hear it twice.
    case 'admin':
      return 'Settings';
  }
}

/** A title that a page reports about itself (the open document, the open job); App reads it for the tab title. */
function titleSlot() {
  let value: string | undefined;
  const listeners = new Set<() => void>();
  return {
    set(title: string | undefined): void {
      if (value === title) return;
      value = title;
      listeners.forEach((l) => l());
    },
    use(): string | undefined {
      return useSyncExternalStore(
        (l) => {
          listeners.add(l);
          return () => listeners.delete(l);
        },
        () => value,
      );
    },
  };
}

const docSlot = titleSlot();
const subjectSlot = titleSlot();

/** The docs viewer reports the title of the open document here; App puts it in the tab title and the heading. */
export const setOpenDocTitle = docSlot.set;
export const useOpenDocTitle = docSlot.use;

/** A Settings page that shows one thing (a job, a run) reports its name here; App puts it in the tab title. */
export const setPageSubject = subjectSlot.set;
export const usePageSubject = subjectSlot.use;
