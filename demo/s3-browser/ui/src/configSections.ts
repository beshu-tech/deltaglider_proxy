import type { SectionName } from './adminApi';

/** The four sections of the configuration, as the YAML views offer them. */
export const YAML_SECTIONS: Array<{ value: SectionName; label: string }> = [
  { value: 'admission', label: 'Admission' },
  { value: 'access', label: 'Access' },
  { value: 'storage', label: 'Storage' },
  { value: 'advanced', label: 'Advanced' },
];
