/** AntD mounts menus, lists and dialogs in a portal; this labelled region is that portal, so none sits outside a landmark (axe `region`). */
const ID = 'dg-popups';

export function popupContainer(): HTMLElement {
  let root = document.getElementById(ID);
  if (!root) {
    root = document.createElement('div');
    root.id = ID;
    root.setAttribute('role', 'region');
    root.setAttribute('aria-label', 'Pop-ups');
    document.body.appendChild(root);
  }
  return root;
}

/** The ConfigProvider props that send every AntD popup to the region. */
export const POPUP_CONFIG = { getPopupContainer: popupContainer };
