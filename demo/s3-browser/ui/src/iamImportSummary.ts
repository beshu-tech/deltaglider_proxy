import type { IamImportSummary } from './adminApi';

/** Why the full-IAM import is refused while the YAML owns the users (the server answers 403 iam_declarative). */
export const DECLARATIVE_IMPORT_BLOCKED =
  'IAM is declarative (access.iam_mode: declarative): the YAML config owns users and groups. Edit the YAML config and apply it instead.';

/** Total mutating changes across all categories (mapping rules are a replace, not counted). */
export function iamChangeCount(s: IamImportSummary): number {
  return (
    s.users_created + s.users_updated + s.users_deleted +
    s.groups_created + s.groups_updated + s.groups_deleted +
    s.providers_created + s.providers_updated + s.providers_deleted +
    s.external_identities_applied
  );
}

const plural = (n: number, one: string, many: string) => `${n} ${n === 1 ? one : many}`;

/** One line per kind of change; none for a kind with no change. */
export function iamChangeLines(s: IamImportSummary): Array<{ label: string; text: string }> {
  const out: Array<{ label: string; text: string }> = [];
  const kind = (label: string, c: number, u: number, d: number) => {
    const parts = [c > 0 && `${c} created`, u > 0 && `${u} updated`, d > 0 && `${d} deleted`].filter(Boolean);
    if (parts.length > 0) out.push({ label, text: parts.join(', ') });
  };
  kind('Users', s.users_created, s.users_updated, s.users_deleted);
  kind('Groups', s.groups_created, s.groups_updated, s.groups_deleted);
  kind('Providers', s.providers_created, s.providers_updated, s.providers_deleted);
  if (s.mapping_rules_replaced > 0) out.push({ label: 'Rules', text: `${plural(s.mapping_rules_replaced, 'mapping rule', 'mapping rules')} replaced` });
  if (s.external_identities_applied > 0) out.push({ label: 'Logins', text: `${plural(s.external_identities_applied, 'OAuth login binding', 'OAuth login bindings')} added or changed` });
  return out;
}
