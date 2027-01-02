import { createContext, useContext, useEffect, useId, useRef, useState, type KeyboardEvent, type ReactNode } from 'react';
import {
  Button as RacButton,
  Checkbox as RacCheckbox,
  CheckboxGroup,
  Disclosure,
  DisclosurePanel,
  Heading,
  Link,
  Radio,
  RadioGroup,
  Switch as RacSwitch,
} from 'react-aria-components';
import { IconButton } from './Button';
import { Icon, LeaveMark, type IconName } from './Icon';
import { showNode, showText } from '../displayText';
import { breakable } from './Breakable';
import { Paragraphs } from './Paragraphs';
import { FIELD, focusWhenPresent } from './focus';
import { isLongChoice } from './logic';

/**
 * A group of rows in a rounded box; the caption below explains the group.
 * With no title the group is a box alone (a list, or a lone action row);
 * `captionId` lets a row point at the caption (a disabled row's reason).
 */
/** The id of the caption of the group a row is in: an invalid row points at it, because the caption holds the reason. */
const CaptionIdContext = createContext<string | undefined>(undefined);

export function BoxedGroup({ title, intro, caption, captionId, level = 3, children }: {
  title?: string;
  /** What the whole group is, above its box. A group of two or more fields takes this, never a `caption`: the text below a box belongs to its last row. */
  intro?: ReactNode;
  caption?: ReactNode;
  captionId?: string;
  /** The heading level under the view's own heading (a page h1: 2; a pane h2: 3). */
  level?: 2 | 3;
  children: ReactNode;
}) {
  const Title = level === 2 ? 'h2' : 'h3';
  const ownId = useId();
  const id = captionId ?? ownId;
  return (
    <section className="kit-group">
      {title !== undefined && <Title className="kit-group__title">{title}</Title>}
      {intro !== undefined && (typeof intro === 'string' ? <Paragraphs text={intro} className="kit-group__intro" /> : <p className="kit-group__intro">{intro}</p>)}
      <CaptionIdContext.Provider value={caption !== undefined ? id : undefined}>
        <div className="kit-box">{children}</div>
      </CaptionIdContext.Provider>
      {caption !== undefined && (typeof caption === 'string' ? <Paragraphs text={caption} id={id} className="kit-group__caption" /> : <p id={id} className="kit-group__caption">{caption}</p>)}
    </section>
  );
}

/** The title and the quiet subtitle of a row: they differ in size and colour, and wrap, never truncate. */
function RowText({ title, subtitle }: { title: ReactNode; subtitle?: ReactNode }) {
  return (
    <span className="kit-row__text">
      <span className="kit-row__label">{showNode(title)}</span>
      {subtitle !== undefined && <span className="kit-row__sub">{breakable(subtitle)}</span>}
    </span>
  );
}

/** A row that opens another view: the whole row is the link, a chevron ends it (`leaves`: the leave mark; `external`: a new tab). */
export function LinkRow({ href, title, subtitle, value, leaves, external }: { href: string; title: ReactNode; subtitle?: ReactNode; value?: ReactNode; leaves?: string; external?: boolean }) {
  return (
    <Link href={href} className="kit-row kit-row--link" {...(external ? { target: '_blank', rel: 'noopener noreferrer' } : {})}>
      <RowText title={title} subtitle={subtitle} />
      {value !== undefined && <span className="kit-row__value">{showNode(value)}</span>}
      <span className="kit-row__chevron">{leaves === undefined ? <Icon name="next" /> : <LeaveMark note={leaves} />}</span>
    </Link>
  );
}

const ACTION_ROW_CLASS = {
  normal: 'kit-row kit-row--button kit-row--action',
  destructive: 'kit-row kit-row--button kit-row--action kit-row--destructive',
} as const;

/**
 * A row that runs an action (Add, Remove…). A disabled row names its reason
 * in visible text: pass the id of that text as `describedBy`.
 */
export function ActionRow({ label, icon, onPress, isDisabled, reason, describedBy, destructive, adds }: {
  label: string;
  icon?: IconName;
  onPress: () => void;
  isDisabled?: boolean;
  /** Why the action is off: shown under the label while it is disabled. */
  reason?: string;
  describedBy?: string;
  destructive?: boolean;
  /** The action adds a row of fields to this box: focus goes to the first new field. */
  adds?: boolean;
}) {
  const button = useRef<HTMLButtonElement>(null);
  const press = () => {
    const box = button.current?.closest('.kit-box') ?? null;
    const before = box ? box.querySelectorAll(FIELD).length : 0;
    onPress();
    if (adds) focusWhenPresent(() => (box?.querySelectorAll<HTMLElement>(FIELD)[before]) ?? null);
  };
  return (
    <RacButton
      ref={button}
      className={ACTION_ROW_CLASS[destructive ? 'destructive' : 'normal']}
      onPress={press}
      isDisabled={isDisabled}
      aria-describedby={describedBy}
    >
      {icon && <Icon name={icon} />}
      {isDisabled && reason ? <RowText title={label} subtitle={reason} /> : <span className="kit-row__label">{showNode(label)}</span>}
    </RacButton>
  );
}

/**
 * A setting that is on or off: the whole row is the switch's label, so a
 * press anywhere on it toggles. `status` is a quiet state before the switch
 * (Saving, Saved).
 */
export function SwitchRow({ title, subtitle, isSelected, onChange, isDisabled, isPending, status }: {
  title: string;
  subtitle?: ReactNode;
  isSelected: boolean;
  onChange: (on: boolean) => void;
  isDisabled?: boolean;
  /** A change saves: the switch keeps focus but does not move (a disabled one drops focus). */
  isPending?: boolean;
  status?: ReactNode;
}) {
  return (
    <RacSwitch className="kit-row kit-row--switch" isSelected={isSelected} onChange={onChange} isDisabled={isDisabled} isReadOnly={isPending} aria-busy={isPending || undefined}>
      <RowText title={title} subtitle={subtitle} />
      {status !== undefined && <span className="kit-row__status">{status}</span>}
      <span className="kit-switch" aria-hidden="true">
        <span className="kit-switch__knob" />
      </span>
    </RacSwitch>
  );
}

/**
 * A property row: a name and its value. `below` puts a long value (a key, a
 * path) under the name, where it wraps at its separators.
 */
export function PropertyRow({ label, value, below, mono, action }: {
  label: ReactNode;
  value?: ReactNode;
  below?: ReactNode;
  mono?: boolean;
  action?: ReactNode;
}) {
  return (
    <div className={action !== undefined && value !== undefined ? 'kit-row kit-row--acted' : 'kit-row'}>
      <div className="kit-row__text">
        <span className="kit-row__label">{showNode(label)}</span>
        {below !== undefined && <span className={mono ? 'kit-row__below kit-mono' : 'kit-row__below'}>{breakable(below)}</span>}
      </div>
      {value !== undefined && <span className={mono ? 'kit-row__value kit-mono' : 'kit-row__value'}>{showNode(value)}</span>}
      {action !== undefined && <span className="kit-row__action">{action}</span>}
    </div>
  );
}

/** The one row of an empty list: a quiet sentence that says so. */
export function EmptyRow({ children }: { children: string }) {
  return (
    <div className="kit-row">
      <span className="kit-row__text kit-row__empty">{showText(children)}</span>
    </div>
  );
}

/**
 * A row that opens a dialog for its item (a rule): a leading badge, a title
 * and a quiet subtitle, and a chevron. Its visible text is its accessible name.
 */
export function ButtonRow({ leading, title, subtitle, onPress, isDisabled }: {
  leading?: ReactNode;
  title: ReactNode;
  subtitle?: ReactNode;
  onPress: () => void;
  isDisabled?: boolean;
}) {
  return (
    <RacButton className="kit-row kit-row--button" onPress={onPress} isDisabled={isDisabled}>
      {leading}
      <RowText title={title} subtitle={subtitle} />
      <span className="kit-row__chevron">
        <Icon name="next" />
      </span>
    </RacButton>
  );
}

/** The ids that describe a control, space-separated; undefined when there is none. */
function describedByOf(...ids: (string | undefined)[]): string | undefined {
  const list = ids.filter((i): i is string => i !== undefined);
  return list.length > 0 ? list.join(' ') : undefined;
}

const hasHelp = (n: ReactNode) => n !== undefined && n !== null && n !== false && n !== '';

/** The help or error line of a field, inside its own row. */
function FieldHelp({ id, children }: { id: string; children: ReactNode }) {
  if (!hasHelp(children)) return null;
  return <span id={id} className="kit-erow__help">{breakable(children)}</span>;
}

/**
 * A text field as a row: a small label above the value. The message below
 * the box (validation, help) names its id in `describedBy`. `reveal` gives a
 * password field a Show button.
 */
export function EntryRow({ label, help, value, onChange, onBlur, onKeyDown, mono, describedBy, isInvalid, isRequired, autoFocus, initialSelection, password, isDisabled, placeholder, suggestions, end }: {
  label: string;
  /** The help or the error of this field, under its input and read with it. A box of two or more fields has no caption: each field says its own. */
  help?: ReactNode;
  value: string;
  onChange: (value: string) => void;
  /** The user left the field (it counts as touched). */
  onBlur?: () => void;
  /** Enter applies and Esc restores a field that applies at once. */
  onKeyDown?: (e: KeyboardEvent<HTMLInputElement>) => void;
  mono?: boolean;
  describedBy?: string;
  isInvalid?: boolean;
  /** The form cannot be sent while it is empty. */
  isRequired?: boolean;
  autoFocus?: boolean;
  /** The text selected when the row mounts (a file name's stem, so typing keeps the extension). */
  initialSelection?: [number, number];
  /** A secret: masked, with a Show button. `current`: the password in use (autocomplete current-password). */
  password?: { showLabel: string; hideLabel: string; current?: boolean };
  isDisabled?: boolean;
  /** An example of the value, shown while the field is empty; the title stays above it (never replaces the title). */
  placeholder?: string;
  /** Values to pick from while typing (a native list; the field is a combobox even when the list is empty); any text is still allowed. */
  suggestions?: readonly string[];
  /** A control at the end of the row (a Remove button). */
  end?: ReactNode;
}) {
  const id = useId();
  const listId = useId();
  const helpId = useId();
  const caption = useContext(CaptionIdContext);
  const [shown, setShown] = useState(false);
  const input = useRef<HTMLInputElement>(null);
  const [start, end_] = initialSelection ?? [];
  useEffect(() => {
    if (start !== undefined && end_ !== undefined) input.current?.setSelectionRange(start, end_);
  }, [start, end_]);
  return (
    <div className="kit-row kit-erow">
      <span className="kit-erow__field">
        <label htmlFor={id} className="kit-erow__label">{label}</label>
        <input
          ref={input}
          id={id}
          className={mono ? 'kit-erow__input kit-mono' : 'kit-erow__input'}
          data-focus-ring="parent"
          type={password && !shown ? 'password' : 'text'}
          value={value}
          onChange={(e) => onChange(e.target.value)}
          onBlur={onBlur}
          onKeyDown={onKeyDown}
          aria-describedby={describedByOf(hasHelp(help) ? helpId : undefined, describedBy ?? (isInvalid ? caption : undefined))}
          aria-invalid={isInvalid || undefined}
          aria-required={isRequired || undefined}
          autoComplete={password ? (password.current ? 'current-password' : 'new-password') : 'off'}
          spellCheck={false}
          autoFocus={autoFocus}
          disabled={isDisabled}
          placeholder={placeholder}
          list={suggestions ? listId : undefined}
        />
        {suggestions ? (
          <datalist id={listId}>
            {suggestions.map((v) => (
              <option key={v} value={v} />
            ))}
          </datalist>
        ) : null}
        <FieldHelp id={helpId}>{help}</FieldHelp>
      </span>
      {password && (
        <IconButton
          label={shown ? password.hideLabel : password.showLabel}
          icon={shown ? 'eyeOff' : 'eye'}
          aria-pressed={shown}
          onPress={() => setShown((v) => !v)}
        />
      )}
      {end}
    </div>
  );
}

/** A text field of several lines as a row (a list, one entry per line); the message below the box names its id in `describedBy`. */
export function TextAreaRow({ label, help, value, onChange, onBlur, mono, describedBy, isInvalid, placeholder, rows = 3 }: {
  label: string;
  /** The help or the error of this field, under its input and read with it. */
  help?: ReactNode;
  value: string;
  onChange: (value: string) => void;
  onBlur?: () => void;
  mono?: boolean;
  describedBy?: string;
  isInvalid?: boolean;
  placeholder?: string;
  rows?: number;
}) {
  const id = useId();
  const helpId = useId();
  const caption = useContext(CaptionIdContext);
  return (
    <div className="kit-row kit-erow">
      <span className="kit-erow__field">
        <label htmlFor={id} className="kit-erow__label">{label}</label>
        <textarea
          id={id}
          className={mono ? 'kit-erow__input kit-erow__input--lines kit-mono' : 'kit-erow__input kit-erow__input--lines'}
          data-focus-ring="parent"
          value={value}
          rows={rows}
          onChange={(e) => onChange(e.target.value)}
          onBlur={onBlur}
          aria-describedby={describedByOf(hasHelp(help) ? helpId : undefined, describedBy ?? (isInvalid ? caption : undefined))}
          aria-invalid={isInvalid || undefined}
          autoComplete="off"
          spellCheck={false}
          placeholder={placeholder}
        />
        <FieldHelp id={helpId}>{help}</FieldHelp>
      </span>
    </div>
  );
}

/** One of 3 or more options as a row: title and subtitle, a native dropdown at the end; `status` is a quiet state before it (Saving, Saved). */
export function SelectRow<V extends string>({ title, subtitle, value, onChange, options, isDisabled, isRequired, autoFocus, status }: {
  title: string;
  subtitle?: ReactNode;
  value: V;
  onChange: (value: V) => void;
  options: Array<{ value: V; label: string }>;
  isDisabled?: boolean;
  /** An empty value ('') counts as a field to fill in (the dialog names it). */
  isRequired?: boolean;
  autoFocus?: boolean;
  status?: ReactNode;
}) {
  const id = useId();
  return (
    <div className="kit-row kit-srow" data-long-choice={isLongChoice(options.find((o) => o.value === value)?.label ?? '') || undefined}>
      <span className="kit-row__text">
        <label htmlFor={id} className="kit-row__label">{title}</label>
        {subtitle !== undefined && <span className="kit-row__sub">{breakable(subtitle)}</span>}
      </span>
      {status !== undefined && <span className="kit-row__status">{status}</span>}
      <select id={id} className="kit-select" data-focus-ring="parent" value={value} onChange={(e) => onChange(e.target.value as V)} disabled={isDisabled} aria-required={isRequired || undefined} autoFocus={autoFocus}>
        {options.map((o) => (
          <option key={o.value} value={o.value}>
            {o.label}
          </option>
        ))}
      </select>
    </div>
  );
}

/** A few options as rows of a box (sentence capitalization); arrow keys move between them. */
export function RadioRows<V extends string>({ label, value, onChange, options, autoFocus, isPending }: {
  label: string;
  value: V;
  onChange: (value: V) => void;
  /** A disabled option says why in its subtitle. */
  options: Array<{ value: V; label: string; subtitle?: string; isDisabled?: boolean }>;
  /** The selected option takes focus when the dialog opens. */
  autoFocus?: boolean;
  /** A change saves: the group keeps focus but does not move. */
  isPending?: boolean;
}) {
  return (
    <RadioGroup aria-label={label} value={value} onChange={(v) => onChange(v as V)} isReadOnly={isPending} aria-busy={isPending || undefined} className="kit-box">
      {options.map((o) => (
        <Radio key={o.value} value={o.value} isDisabled={o.isDisabled} autoFocus={autoFocus && o.value === value} className="kit-row kit-row--choice">
          <span className="kit-radio__dot" aria-hidden="true" />
          <RowText title={o.label} subtitle={o.subtitle} />
        </Radio>
      ))}
    </RadioGroup>
  );
}

/** One on/off option of a form as a row: a checkbox, because a switch would apply at once. */
export function CheckRow({ title, subtitle, isSelected, onChange, isDisabled, autoFocus }: {
  title: string;
  subtitle?: ReactNode;
  isSelected: boolean;
  onChange: (on: boolean) => void;
  isDisabled?: boolean;
  /** Focus goes here when the row appears: a list that replaces the control that was pressed. */
  autoFocus?: boolean;
}) {
  return (
    <RacCheckbox isSelected={isSelected} onChange={onChange} isDisabled={isDisabled} autoFocus={autoFocus} className="kit-row kit-row--choice">
      {({ isSelected: on }) => (
        <>
          <span className="kit-checkbox__box" aria-hidden="true">
            {on && <Icon name="check" />}
          </span>
          <RowText title={title} subtitle={subtitle} />
        </>
      )}
    </RacCheckbox>
  );
}

/** Several on/off options as a grid of rows (two columns, one on a phone). */
export function CheckRows<V extends string>({ labelledBy, value, onChange, options }: {
  labelledBy: string;
  value: V[];
  onChange: (value: V[]) => void;
  options: Array<{ value: V; label: string; subtitle?: string; isDisabled?: boolean }>;
}) {
  return (
    <CheckboxGroup aria-labelledby={labelledBy} value={value} onChange={(v) => onChange(v as V[])} className="kit-box kit-checks">
      {options.map((o) => (
        <RacCheckbox key={o.value} value={o.value} isDisabled={o.isDisabled} className="kit-row kit-row--choice">
          {({ isSelected }) => (
            <>
              <span className="kit-checkbox__box" aria-hidden="true">
                {isSelected && <Icon name="check" />}
              </span>
              <RowText title={o.label} subtitle={o.subtitle} />
            </>
          )}
        </RacCheckbox>
      ))}
    </CheckboxGroup>
  );
}

/** A row that opens more rows below it (a disclosure). */
export function ExpanderRow({ title, value, children }: { title: string; value?: ReactNode; children: ReactNode }) {
  return (
    <Disclosure className="kit-expander">
      <Heading level={4} className="kit-expander__heading">
        <RacButton slot="trigger" className="kit-row kit-row--button">
          <span className="kit-row__text">
            <span className="kit-row__label">{showNode(title)}</span>
          </span>
          {value !== undefined && <span className="kit-row__value">{showNode(value)}</span>}
          <span className="kit-expander__chevron">
            <Icon name="down" />
          </span>
        </RacButton>
      </Heading>
      <DisclosurePanel className="kit-expander__panel">{children}</DisclosurePanel>
    </Disclosure>
  );
}

/** Long keys and paths break after a separator, never inside a word. `raw`: a value to copy (a key, a URL), shown as it is. */
export function Breakable({ text, raw = false }: { text: string; raw?: boolean }) {
  const shown = raw ? text : showText(text);
  const parts = shown.match(/[^/._-]*[/._-]|[^/._-]+$/g) ?? [shown];
  const broken = parts.flatMap((part, i) => (i === 0 ? [part] : [<wbr key={i} />, part]));
  return raw ? <span data-raw="">{broken}</span> : <>{broken}</>;
}
