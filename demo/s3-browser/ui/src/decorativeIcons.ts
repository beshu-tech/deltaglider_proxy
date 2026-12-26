const ICON = '.anticon[role="img"][aria-label]';
const CONTROL = 'button, a, summary, [role="button"], [role="link"], [role="menuitem"], [role="tab"], [role="option"], [role="treeitem"]';

/** An icon that still has the name the library gave it ("lock"), not one that a component chose. */
function hasLibraryName(icon: Element): boolean {
  const label = icon.getAttribute('aria-label');
  return !!label && icon.classList.contains(`anticon-${label}`) && !icon.hasAttribute('tabindex');
}

/** Does the control or the text around the icon name it already? An icon that is the only name stays, or the control has none. */
function hasOtherName(icon: Element): boolean {
  const host = icon.closest(CONTROL) ?? icon.parentElement;
  if (!host) return false;
  const named = (a: string) => !!host.getAttribute(a)?.trim();
  return named('aria-label') || named('aria-labelledby') || named('title') || !!host.textContent?.trim();
}

function fixIcon(icon: Element) {
  if (hasLibraryName(icon) && hasOtherName(icon)) icon.setAttribute('aria-hidden', 'true');
}

function sweep(root: Node) {
  if (root.nodeType !== Node.ELEMENT_NODE) return;
  const el = root as Element;
  if (el.matches(ICON)) fixIcon(el);
  el.querySelectorAll(ICON).forEach(fixIcon);
}

/**
 * R29-2: an Ant Design icon names itself ("lock") for a screen reader, and that word led the name of every control that holds one
 * ("lock Credentials & mode"). An icon beside text, or in a control with its own name, is hidden from assistive tech; an icon
 * alone in a control keeps its name. Call once at start-up; it returns its stop function.
 */
export function installDecorativeIcons(root: Node = document.body): () => void {
  sweep(root);
  const observer = new MutationObserver((records) => {
    for (const r of records) r.addedNodes.forEach(sweep);
  });
  observer.observe(root, { subtree: true, childList: true });
  return () => observer.disconnect();
}
