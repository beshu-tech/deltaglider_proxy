import { useLayoutEffect, useRef } from 'react';
import { Autocomplete, Dialog as RacDialog, Header, Input, ListBox, ListBoxItem, ListBoxSection, Modal, ModalOverlay, TextField } from 'react-aria-components';
import { ReturnFocus } from './focus';
import { Icon, type IconName } from './Icon';
import { useBackClosesOverlay } from './overlayStack';

export interface PaletteItem {
  /** Unique in the list. */
  key: string;
  label: string;
  /** Muted text after the label (the group of a page). */
  detail?: string;
  href: string;
  icon: IconName;
}

export interface PaletteSection {
  id: string;
  title: string;
  items: PaletteItem[];
}

/**
 * A search field over a list of places (Go To…): a combobox and its listbox. Arrows move,
 * Enter opens, Esc closes, focus returns to the opener. The caller filters; `status` is read aloud.
 */
export function Palette({ label, placeholder, query, onQueryChange, sections, status, empty, onOpen, onClose }: {
  /** The name of the dialog and of its field. */
  label: string;
  placeholder: string;
  query: string;
  onQueryChange: (q: string) => void;
  sections: PaletteSection[];
  /** "3 results": a live region reads it when it changes. */
  status: string;
  /** What the list says when it is empty. */
  empty: string;
  /** Called with the item that opens (before the link opens). */
  onOpen: (item: PaletteItem) => void;
  onClose: () => void;
}) {
  const body = useRef<HTMLElement>(null);
  useBackClosesOverlay(onClose);
  // An open ends in a navigation: focus goes to the new page, not back to the opener.
  const opened = useRef(false);
  // react-aria moves the active row 500 ms after typing; meanwhile the field can name a row that left the list.
  // Drop that reference (the list commits after this component, so watch the DOM); react-aria sets the new one.
  useLayoutEffect(() => {
    const root = body.current;
    if (!root) return;
    const drop = () => {
      const field = root.querySelector('input[aria-activedescendant]');
      const id = field?.getAttribute('aria-activedescendant');
      if (field && id && !document.getElementById(id)) field.removeAttribute('aria-activedescendant');
    };
    const watch = new MutationObserver(drop);
    watch.observe(root, { childList: true, subtree: true, attributes: true, attributeFilter: ['aria-activedescendant'] });
    return () => watch.disconnect();
  }, []);
  return (
    <ModalOverlay isOpen isDismissable onOpenChange={(open) => !open && onClose()} className="kit-scrim kit-scrim--palette kit-overlay">
      <Modal className="kit-dialog kit-palette">
        <RacDialog ref={body} aria-label={label} className="kit-palette__body">
          <ReturnFocus landed={() => opened.current} />
          <Autocomplete inputValue={query} onInputChange={onQueryChange}>
            <TextField aria-label={label} className="kit-palette__field" autoFocus>
              <Icon name="search" />
              {/* react-aria names the list and the active row; the role and the state are the combobox pattern's. */}
              <Input aria-label={label} className="kit-palette__input" data-focus-ring="parent" placeholder={placeholder} role="combobox" aria-expanded />
            </TextField>
            <ListBox
              aria-label={label}
              className="kit-palette__list"
              items={sections}
              renderEmptyState={() => <p className="kit-palette__empty">{empty}</p>}
            >
              {(section) => (
                <ListBoxSection id={section.id} className="kit-palette__section">
                  <Header className="kit-palette__header">{section.title}</Header>
                  {section.items.map((item) => (
                    <ListBoxItem key={item.key} id={item.key} href={item.href} textValue={item.label} onAction={() => {
                        opened.current = true;
                        onOpen(item);
                      }} className="kit-palette__item">
                      <Icon name={item.icon} />
                      <span className="kit-truncate kit-palette__label">{item.label}</span>
                      {item.detail && <span className="kit-palette__detail">{item.detail}</span>}
                    </ListBoxItem>
                  ))}
                </ListBoxSection>
              )}
            </ListBox>
          </Autocomplete>
          <p role="status" className="kit-sr-only">
            {status}
          </p>
        </RacDialog>
      </Modal>
    </ModalOverlay>
  );
}
