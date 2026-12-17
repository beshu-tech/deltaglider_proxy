/** One rule for "what do these rules grant overall": both IAM UIs summarise through it. */

export interface AccessRule {
  effect?: string;
  actions: string[];
  resources: string[];
  conditions?: Record<string, unknown> | null;
}

export type AccessState = 'full' | 'denied' | 'partial';

const isDeny = (r: AccessRule) => (r.effect ?? 'Allow').toLowerCase() === 'deny';
const coversAll = (r: AccessRule) =>
  r.actions.includes('*') && r.resources.includes('*') && Object.keys(r.conditions ?? {}).length === 0;

/** Deny wins: one unconditional Deny of everything is "denied"; "full" needs an Allow of everything and no Deny at all. */
export function accessState(rules: AccessRule[]): AccessState {
  if (rules.some((r) => isDeny(r) && coversAll(r))) return 'denied';
  if (!rules.some(isDeny) && rules.some((r) => coversAll(r))) return 'full';
  return 'partial';
}
