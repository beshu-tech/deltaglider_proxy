import { Switch, type SwitchProps } from 'antd';

/** THE classic switch that has no text of its own: `label` is its accessible name and its tooltip, and a wrapping FormField cannot replace it. Source guard: iconButtons.test.ts. */
export default function LabelledSwitch({ label, ...props }: Omit<SwitchProps, 'aria-label' | 'aria-labelledby' | 'title'> & { label: string }) {
  return <Switch {...props} aria-label={label} aria-labelledby={undefined} title={label} />;
}
