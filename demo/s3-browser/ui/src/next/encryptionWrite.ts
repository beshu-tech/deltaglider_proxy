// The two requests of an encryption change: validate it (the review) and apply it with If-Match, each from a fresh read of the storage section.
import type { QueryClient } from '@tanstack/react-query';
import { ConfigConflictError, getSectionVersioned, validateSection, type ConfirmHeaders, type SectionApplyResponse } from '../adminApi';
import { applySection, sectionApplyErrorText } from '../applySection';
import type { StorageSectionBackends } from '../backendEncryptionPayload';
import { failureText } from './errorText';
import { fieldSentence } from './usersView';

/** The body of the change, built from the section as the server holds it now (a backend change replaces the whole `backends` list). */
export type MakeBody = (storage: StorageSectionBackends) => unknown;

/** The server's plan for the change: what it converts, what it warns about. Nothing is written. */
export async function reviewChange(make: MakeBody, confirm: ConfirmHeaders | undefined): Promise<SectionApplyResponse> {
  const { body } = await getSectionVersioned<StorageSectionBackends>('storage');
  return validateSection('storage', make(body), confirm);
}

/** The write: If-Match with the version of this read, so another editor's change is never overwritten. */
export async function applyChange(qc: QueryClient, make: MakeBody, confirm: ConfirmHeaders | undefined): Promise<SectionApplyResponse> {
  const { body, version } = await getSectionVersioned<StorageSectionBackends>('storage');
  return applySection(qc, 'storage', make(body), version, confirm);
}

/** A failed request in one sentence: a stale version names the retry; anything else is the plain failure. */
export function writeFailure(e: unknown, fallback: string): string {
  if (e instanceof ConfigConflictError) return fieldSentence(sectionApplyErrorText(e, fallback));
  return fieldSentence(failureText(e, fallback));
}
