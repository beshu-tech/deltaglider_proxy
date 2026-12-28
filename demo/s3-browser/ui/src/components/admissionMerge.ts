import type { AdmissionBlock } from '../adminApi';
import type { MergeSpec, Rec } from '../draftMerge';
import { ADMISSION_LABELS, labelsOf } from '../fieldLabels';

/** First match wins: the ordered set of blocks is one leaf, and the fields of a block merge. */
export const ADMISSION_MERGE: MergeSpec<AdmissionBlock[]> = {
  split: (blocks) => ({ list: blocks as unknown as Rec[] }),
  join: (_mine, parts) => (parts.list ?? []) as unknown as AdmissionBlock[],
  orderIsLeaf: true,
  recordLabel: (_key, rec) => `Request rule ${typeof rec?.name === 'string' ? rec.name : ''}`,
  fieldLabel: labelsOf(ADMISSION_LABELS),
};
