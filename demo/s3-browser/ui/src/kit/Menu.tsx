import { Fragment, useCallback, useContext, useState, type ReactNode } from 'react';
import { showText } from '../displayText';
import { createPortal } from 'react-dom';
import {
  Button as RacButton,
  Header,
  Menu,
  MenuItem,
  MenuSection,
  MenuTrigger,
  OverlayTriggerStateContext,
  Popover,
  Separator,
  Text,
  type Selection,
} from 'react-aria-components';
import { Tooltip } from './Button';
import { checkedKeys, toastLift, type MenuEntry } from './logic';
import { Icon, type IconName } from './Icon';


/** The height that the fixed bars (a phone's tab bar, an action bar) take at the bottom of the viewport. */
function barsHeight(): number {
  return toastLift([...document.querySelectorAll('.kit-switcher--bottom, .kit-actionbar')].map((b) => b.getBoundingClientRect()), window.innerHeight);
}

/** The popover of every kit menu: it keeps to the visible area above the fixed bars, flips to the side with more room and scrolls inside when neither fits. */
function MenuPopover({ placement, children }: { placement: 'bottom end' | 'bottom start' | 'top end'; children: ReactNode }) {
  const open = useContext(OverlayTriggerStateContext)?.isOpen;
  const [bounds, setBounds] = useState<HTMLDivElement | null>(null);
  // Measured when the menu opens, not on every render of a row. One object literal names the property: the flag guard of codeTokens.test.ts reads `'--x':` as a CSS property.
  const mark = useCallback((el: HTMLDivElement | null) => {
    if (el) Object.entries({ '--kit-bar-lift': `${barsHeight()}px` }).forEach(([name, value]) => el.style.setProperty(name, value));
    setBounds(el);
  }, []);
  if (!open) return null;
  return (
    <>
      {/* The boundary of the popover: the viewport without the bars, so only its bottom edge gives way to them. */}
      {createPortal(<div ref={mark} aria-hidden="true" className="kit-popover-bounds" />, document.body)}
      {bounds && (
        <Popover placement={placement} boundaryElement={bounds} className="kit-popover kit-overlay">
          {children}
        </Popover>
      )}
    </>
  );
}

function Section({ entries: all }: { entries: MenuEntry[] }) {
  const head = all.find((e) => e.header);
  const entries = all.filter((e) => !e.header);
  const isCheckSection = entries.some((e) => e.checked !== undefined);
  const onSelectionChange = (next: Selection) => {
    if (next === 'all') return;
    const before = checkedKeys(entries);
    for (const e of entries) if (before.has(e.id) !== next.has(e.id)) e.onAction?.();
  };
  return (
    <MenuSection
      className="kit-menu__section"
      selectionMode={isCheckSection ? 'multiple' : undefined}
      selectedKeys={isCheckSection ? checkedKeys(entries) : undefined}
      onSelectionChange={isCheckSection ? onSelectionChange : undefined}
    >
      {head && (
        <Header className="kit-menu__who">
          <span className="kit-menu__who-name">{showText(head.label)}</span>
          {head.header?.detail && <span className="kit-menu__who-detail">{head.header.detail}</span>}
        </Header>
      )}
      {entries.map((e) => (
        <MenuItem
          key={e.id}
          id={e.id}
          href={e.href}
          isDisabled={e.disabledReason !== undefined}
          textValue={showText(e.label)}
          onAction={isCheckSection ? undefined : e.onAction}
          className="kit-menu__item"
        >
          {({ isSelected }) => (
            <>
              {isCheckSection && (
                <span className="kit-menu__check" aria-hidden="true">
                  {isSelected && <Icon name="check" />}
                </span>
              )}
              {e.disabledReason !== undefined ? (
                <span className="kit-menu__text">
                  <Text slot="label">{showText(e.label)}</Text>
                  <Text slot="description" className="kit-menu__reason">{e.disabledReason}</Text>
                </span>
              ) : (
                <span>{showText(e.label)}</span>
              )}
            </>
          )}
        </MenuItem>
      ))}
    </MenuSection>
  );
}

/** What a row's menu column holds while its rows are selected: an invisible button of the same size, so no column moves. */
export function MenuGap() {
  return <span className="kit-btn kit-btn--icon kit-menu-gap" aria-hidden="true" />;
}

/**
 * An icon button that opens a menu of 3–12 items in groups. Arrow keys move,
 * Esc closes, focus returns to the button.
 */
export function MenuButton({ label: rawLabel, icon, text, sections, placement = 'bottom end' }: {
  /** The accessible name and the tooltip: "Main Menu", "fw-1.4.1.tar Menu". */
  label: string;
  icon: IconName;
  /** A visible label (a dropdown button: "Share" + chevron); it is the name, with no tooltip. */
  text?: string;
  sections: MenuEntry[][];
  placement?: 'bottom end' | 'bottom start' | 'top end';
}) {
  const shown = sections.filter((s) => s.length > 0);
  const label = showText(rawLabel);
  return (
    <MenuTrigger>
      {text !== undefined ? (
        <RacButton className="kit-btn kit-btn--normal">
          <span>{text}</span>
          <Icon name={icon} />
        </RacButton>
      ) : (
        <Tooltip label={label}>
          <RacButton aria-label={label} className="kit-btn kit-btn--flat kit-btn--icon">
            <Icon name={icon} />
          </RacButton>
        </Tooltip>
      )}
      <MenuPopover placement={placement}>
        <Menu className="kit-menu" aria-label={label}>
          {shown.map((s, i) => (
            <Fragment key={s[0].id}>
              {i > 0 && <Separator className="kit-menu__sep" />}
              <Section entries={s} />
            </Fragment>
          ))}
        </Menu>
      </MenuPopover>
    </MenuTrigger>
  );
}
