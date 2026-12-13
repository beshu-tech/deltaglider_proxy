/**
 * Where focus goes back to when a layer that opens now (a mode, a pane)
 * closes: the focused element, or for a menu item the button of its menu.
 */
export function focusOpener(): HTMLElement | null {
  const active = document.activeElement;
  if (!(active instanceof HTMLElement) || active === document.body) return null;
  if (active.closest('.kit-popover')) return document.querySelector<HTMLElement>('button[aria-expanded="true"]');
  return active;
}

/** Give focus back to `opener` when it is still in the page, else to `fallback`. */
export function returnFocus(opener: HTMLElement | null, fallback: HTMLElement | null) {
  (opener?.isConnected ? opener : fallback)?.focus();
}
