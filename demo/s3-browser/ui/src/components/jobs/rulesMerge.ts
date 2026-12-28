import type { MergeSpec, Rec } from '../../draftMerge';
import { labelsOf, PAGE_TITLES, type FieldLabels } from '../../fieldLabels';
import { ruleUid } from '../../ruleUid';

/** Rules merge by uid against the base and by name against the server; the other fields are flat. */
export function rulesMerge<C extends { rules: R[] }, R extends { name: string }>(what: 'replication' | 'lifecycle', labels: { settings: FieldLabels; rule: FieldLabels }): MergeSpec<C> {
  return {
    split: (c) => {
      const { rules, ...top } = c;
      return { top: top as unknown as Rec, list: rules as unknown as Rec[] };
    },
    join: (_mine, parts) => ({ ...(parts.top ?? {}), rules: parts.list ?? [] }) as unknown as C,
    identity: (r) => ruleUid(r),
    recordLabel: (key, rec) => (key === null ? PAGE_TITLES[what] : `Rule ${typeof rec?.name === 'string' ? rec.name : ''}`),
    fieldLabel: (field, key) => labelsOf(key === null ? labels.settings : labels.rule)(field),
  };
}
