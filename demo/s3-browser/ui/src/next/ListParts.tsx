// Parts of the Settings list pages.
import { Icon } from '../kit/Icon';

/** The filter of a list; the label is a sentence ("Filter groups"), the placeholder adds the ellipsis. */
export function FilterField({ label, value, onChange }: { label: string; value: string; onChange: (value: string) => void }) {
  return (
    <div className="next-filter" role="search">
      <Icon name="search" />
      <input type="search" data-focus-ring="parent" aria-label={label} placeholder={`${label}…`} value={value} onChange={(e) => onChange(e.target.value)} />
    </div>
  );
}
