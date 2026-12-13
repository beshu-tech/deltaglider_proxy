import type { ReactNode } from 'react';
import { FieldError, Input, Label, Radio, RadioGroup as RacRadioGroup, Text, TextField as RacTextField } from 'react-aria-components';

/**
 * A text field with a visible label (header capitalization), an optional
 * help line and an error that the field announces (`aria-describedby`).
 */
export function TextField({ label, value, onChange, description, errorMessage, mono, type = 'text', autoComplete = 'off', placeholder, autoFocus, isDisabled, isRequired }: {
  label: string;
  value: string;
  onChange: (value: string) => void;
  description?: ReactNode;
  /** Set: the field is invalid and says why. */
  errorMessage?: string;
  /** An identifier (a key, a path, a URL). */
  mono?: boolean;
  type?: 'text' | 'password' | 'url';
  autoComplete?: string;
  placeholder?: string;
  autoFocus?: boolean;
  isDisabled?: boolean;
  isRequired?: boolean;
}) {
  return (
    <RacTextField
      className="kit-field"
      value={value}
      onChange={onChange}
      type={type}
      autoComplete={autoComplete}
      autoFocus={autoFocus}
      isDisabled={isDisabled}
      isRequired={isRequired}
      isInvalid={errorMessage !== undefined}
      validationBehavior="aria"
    >
      <Label className="kit-field__label">{label}</Label>
      <Input className={mono ? 'kit-field__control kit-mono' : 'kit-field__control'} placeholder={placeholder} spellCheck={false} />
      {description !== undefined && (
        <Text slot="description" className="kit-field__help">
          {description}
        </Text>
      )}
      <FieldError className="kit-field__error">{errorMessage}</FieldError>
    </RacTextField>
  );
}

/** One of a few options, all visible (sentence capitalization). Arrow keys move between them. */
export function RadioGroup<V extends string>({ label, value, onChange, options }: {
  label: string;
  value: V;
  onChange: (value: V) => void;
  options: Array<{ value: V; label: string }>;
}) {
  return (
    <RacRadioGroup className="kit-field" value={value} onChange={(v) => onChange(v as V)}>
      <Label className="kit-field__label">{label}</Label>
      <div className="kit-radios">
        {options.map((o) => (
          <Radio key={o.value} value={o.value} className="kit-radio">
            <span className="kit-radio__dot" aria-hidden="true" />
            {o.label}
          </Radio>
        ))}
      </div>
    </RacRadioGroup>
  );
}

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
