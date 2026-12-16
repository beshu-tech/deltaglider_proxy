// The one-step writes of the storage section (Clear Legacy Key): one read, the body built from it, the write with that version. The two-step reviews are in reviewedWrite.ts.
import type { QueryClient } from '@tanstack/react-query';
import { ConfigConflictError, getSectionVersioned, type ConfirmHeaders, type SectionApplyResponse } from '../adminApi';
import { applySection, sectionApplyErrorText } from '../applySection';
import type { StorageSectionBackends } from '../backendEncryptionPayload';
import { failureText } from './errorText';
import { fieldSentence } from './usersView';

/** The body of the change, built from the section as the server holds it now (a backend change replaces the whole `backends` list). */
export type MakeBody = (storage: StorageSectionBackends) => unknown;

/** One read and one write: If-Match with the version of this read, so another editor's change is never overwritten. */
export async function applyChange(qc: QueryClient, make: MakeBody, confirm: ConfirmHeaders | undefined): Promise<SectionApplyResponse> {
  const { body, version } = await getSectionVersioned<StorageSectionBackends>('storage');
  return applySection(qc, 'storage', make(body), version, confirm);
}

/** A failed request in one sentence: a stale version names the retry; anything else is the plain failure. */
export function writeFailure(e: unknown, fallback: string): string {
  if (e instanceof ConfigConflictError) return fieldSentence(sectionApplyErrorText(e, fallback));
  return fieldSentence(failureText(e, fallback));
}
