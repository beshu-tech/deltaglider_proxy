import type { ReactNode } from 'react';
import { Button as RacButton, Disclosure, DisclosurePanel, Heading } from 'react-aria-components';
import { Icon } from './Icon';

/** A titled group of rows in a rounded box; the caption below explains the group. */
export function BoxedGroup({ title, caption, children }: { title: string; caption?: ReactNode; children: ReactNode }) {
  return (
    <section className="kit-group">
      <h3 className="kit-group__title">{title}</h3>
      <div className="kit-box">{children}</div>
      {caption !== undefined && <p className="kit-group__caption">{caption}</p>}
    </section>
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
