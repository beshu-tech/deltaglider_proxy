import type { ReactNode } from 'react';
import { Checkbox as RacCheckbox } from 'react-aria-components';
import { showText } from '../displayText';
import { Icon } from './Icon';

export interface CheckboxProps {
  isSelected: boolean;
  isIndeterminate?: boolean;
  onChange: (selected: boolean) => void;
  isDisabled?: boolean;
  /** Sentence capitalization; with no visible label, `aria-label` names it. */
  children?: ReactNode;
  'aria-label'?: string;
}

export function Checkbox({ children, 'aria-label': ariaLabel, ...props }: CheckboxProps) {
  return (
    <RacCheckbox {...props} aria-label={ariaLabel === undefined ? undefined : showText(ariaLabel)} className="kit-checkbox">
      {({ isSelected, isIndeterminate }) => (
        <>
          <span className="kit-checkbox__box" aria-hidden="true">
            {isIndeterminate ? <Icon name="dash" /> : isSelected ? <Icon name="check" /> : null}
          </span>
          {children}
        </>
      )}
    </RacCheckbox>
  );
}
