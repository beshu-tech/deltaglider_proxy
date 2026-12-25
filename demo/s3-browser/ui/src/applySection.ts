/**
 * applySection — the headless half of the section apply protocol.
 *
 * One section PUT with `If-Match`, then the bookkeeping every caller needs:
 * sibling editors of the section in this tab follow the version this PUT
 * moved (sectionVersionBus), and the cached full config is invalidated.
 * useSectionEditor's confirmApply and the one-shot storage PUTs in
 * BackendsPanel (encryption change, clear legacy key) both go through it,
 * so the 409/bus/cache rules live once.
 *
 * A 409 throws `ConfigConflictError` (see `SECTION_CONFLICT_TITLE` for the
 * wording); other transport errors throw as usual.
 */
import type { QueryClient } from '@tanstack/react-query';
import type { ConfirmHeaders, SectionApplyResponse, SectionName } from './adminApi';
import { ConfigConflictError, putSection, validateSection } from './adminApi';
import { confirmLoop, withStorageConfirm, type ConfirmLoopResult } from './confirmBroker';
import { plainError } from './plainError';
import { qk } from './queries/keys';
import { sectionVersionAdvanced } from './sectionVersionBus';

/** What an operator reads when a section PUT gets a 409. */
export const SECTION_CONFLICT_TITLE = 'This section changed in another tab or by another admin';

export async function applySection<Wire>(
  queryClient: QueryClient,
  section: SectionName,
  body: Wire,
  version: string | null,
  confirm?: ConfirmHeaders,
): Promise<SectionApplyResponse & { version?: string | null }> {
  // A refusal that names storage rows asks the mounted host, then sends the same body with them confirmed.
  const resp = await withStorageConfirm((c) => putSection<Wire>(section, body, version, c), confirm);
  if (!resp.ok) return resp;
  if (version && resp.version) sectionVersionAdvanced(section, version, resp.version);
  // Other panels read the full config through the cached `qk.config()`
  // query; a section PUT changed server truth.
  void queryClient.invalidateQueries({ queryKey: qk.config() });
  // The lifecycle rules live in the storage section: a cached preview may
  // describe a rule that just changed.
  if (section === 'storage') void queryClient.invalidateQueries({ queryKey: qk.jobs.allPreviews() });
  return resp;
}

/**
 * THE dry run of a section write: storage rows and downgrades go to the confirm host, and
 * `confirm` of the answer holds what the write must send. `cancelled`: the caller writes nothing.
 */
export function dryRunSection<Wire>(section: SectionName, body: Wire, confirm?: ConfirmHeaders): Promise<ConfirmLoopResult<SectionApplyResponse>> {
  return confirmLoop((c) => validateSection<Wire>(section, body, c), confirm);
}

/**
 * What to tell the operator when a section PUT applied in memory but the
 * config file write failed (`persist_error`); null when it was saved.
 */
export function persistFailureText(resp: Pick<SectionApplyResponse, 'persist_error'>): string | null {
  const e = resp.persist_error;
  if (!e) return null;
  if (/read-only|os error 30|permission denied|os error 13/i.test(e)) {
    return 'Applied to the running proxy, but the config file is read-only, so this change is lost at the next restart. Export the YAML and update your deployment.';
  }
  return 'Applied to the running proxy, but the config file could not be written, so this change is lost at the next restart.';
}

/**
 * The error text for a failed one-shot section apply (a PUT built from a
 * fresh GET): a 409 says what happened and that a retry is safe, not the
 * caller's generic label.
 */
export function sectionApplyErrorText(e: unknown, fallback: string): string {
  if (e instanceof ConfigConflictError) {
    return `${SECTION_CONFLICT_TITLE}. Nothing is applied. Try again: the next try starts from the new version.`;
  }
  return plainError(e, fallback).text;
}
