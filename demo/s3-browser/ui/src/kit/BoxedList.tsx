import type { ReactNode } from 'react';
import { Button as RacButton, Disclosure, DisclosurePanel, Heading, Link, Switch as RacSwitch } from 'react-aria-components';
import { Icon, type IconName } from './Icon';

/**
 * A group of rows in a rounded box; the caption below explains the group.
 * With no title the group is a box alone (a list, or a lone action row);
 * `captionId` lets a row point at the caption (a disabled row's reason).
 */
export function BoxedGroup({ title, caption, captionId, level = 3, children }: {
  title?: string;
  caption?: ReactNode;
  captionId?: string;
  /** The heading level under the view's own heading (a page h1: 2; a pane h2: 3). */
  level?: 2 | 3;
  children: ReactNode;
}) {
  const Title = level === 2 ? 'h2' : 'h3';
  return (
    <section className="kit-group">
      {title !== undefined && <Title className="kit-group__title">{title}</Title>}
      <div className="kit-box">{children}</div>
      {caption !== undefined && <p id={captionId} className="kit-group__caption">{caption}</p>}
    </section>
  );
}

/** The title and the quiet subtitle of a row: they differ in size and colour. */
function RowText({ title, subtitle }: { title: ReactNode; subtitle?: ReactNode }) {
  return (
    <span className="kit-row__text">
      <span className="kit-row__label kit-truncate" data-truncate="">{title}</span>
      {subtitle !== undefined && <span className="kit-row__sub kit-truncate" data-truncate="">{subtitle}</span>}
    </span>
  );
}

/** A row that opens another view: the whole row is the link, a chevron ends it. */
export function LinkRow({ href, title, subtitle, value }: { href: string; title: ReactNode; subtitle?: ReactNode; value?: ReactNode }) {
  return (
    <Link href={href} className="kit-row kit-row--link">
      <RowText title={title} subtitle={subtitle} />
      {value !== undefined && <span className="kit-row__value">{value}</span>}
      <span className="kit-row__chevron">
        <Icon name="next" />
      </span>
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
export function ActionRow({ label, icon, onPress, isDisabled, describedBy, destructive }: {
  label: string;
  icon?: IconName;
  onPress: () => void;
  isDisabled?: boolean;
  describedBy?: string;
  destructive?: boolean;
}) {
  return (
    <RacButton
      className={ACTION_ROW_CLASS[destructive ? 'destructive' : 'normal']}
      onPress={onPress}
      isDisabled={isDisabled}
      aria-describedby={describedBy}
    >
      {icon && <Icon name={icon} />}
      <span className="kit-row__label">{label}</span>
    </RacButton>
  );
}

/**
 * A setting that is on or off: the whole row is the switch's label, so a
 * press anywhere on it toggles. `status` is a quiet state before the switch
 * (Saving, Saved).
 */
export function SwitchRow({ title, subtitle, isSelected, onChange, isDisabled, status }: {
  title: string;
  subtitle?: ReactNode;
  isSelected: boolean;
  onChange: (on: boolean) => void;
  isDisabled?: boolean;
  status?: ReactNode;
}) {
  return (
    <RacSwitch className="kit-row kit-row--switch" isSelected={isSelected} onChange={onChange} isDisabled={isDisabled}>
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
  label: string;
  value?: ReactNode;
  below?: ReactNode;
  mono?: boolean;
  action?: ReactNode;
}) {
  return (
    <div className="kit-row">
      <div className="kit-row__text">
        <span className="kit-row__label">{label}</span>
        {below !== undefined && <span className={mono ? 'kit-row__below kit-mono' : 'kit-row__below'}>{below}</span>}
      </div>
      {value !== undefined && <span className={mono ? 'kit-row__value kit-mono' : 'kit-row__value'}>{value}</span>}
      {action}
    </div>
  );
}

/** A row that opens more rows below it (a disclosure). */
export function ExpanderRow({ title, value, children }: { title: string; value?: ReactNode; children: ReactNode }) {
  return (
    <Disclosure className="kit-expander">
      <Heading level={4} className="kit-expander__heading">
        <RacButton slot="trigger" className="kit-row kit-row--button">
          <span className="kit-row__text">
            <span className="kit-row__label">{title}</span>
          </span>
          {value !== undefined && <span className="kit-row__value">{value}</span>}
          <span className="kit-expander__chevron">
            <Icon name="down" />
          </span>
        </RacButton>
      </Heading>
      <DisclosurePanel className="kit-expander__panel">{children}</DisclosurePanel>
    </Disclosure>
  );
}

/** Long keys and paths break after a separator, never inside a word. */
export function Breakable({ text }: { text: string }) {
  const parts = text.match(/[^/._-]*[/._-]|[^/._-]+$/g) ?? [text];
  return <>{parts.flatMap((part, i) => (i === 0 ? [part] : [<wbr key={i} />, part]))}</>;
}
