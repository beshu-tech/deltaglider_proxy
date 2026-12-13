import { Radio, RadioGroup as RacRadioGroup } from 'react-aria-components';

/** One of two or three short options in little space (linked toggle buttons); arrow keys move. */
export function SegmentedControl<V extends string>({ labelledBy, value, onChange, options }: {
  labelledBy: string;
  value: V;
  onChange: (value: V) => void;
  options: Array<{ value: V; label: string }>;
}) {
  return (
    <RacRadioGroup aria-labelledby={labelledBy} orientation="horizontal" value={value} onChange={(v) => onChange(v as V)} className="kit-seg">
      {options.map((o) => (
        <Radio key={o.value} value={o.value} className="kit-seg__item">
          {o.label}
        </Radio>
      ))}
    </RacRadioGroup>
  );
}
