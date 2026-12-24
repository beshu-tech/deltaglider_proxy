import { showText } from './displayText';

/** The attributes that carry text for a person (a tooltip, a name for a screen reader), not a value for the server or the router. */
const DISPLAY_ATTRS = ['title', 'aria-label', 'aria-description', 'aria-valuetext', 'alt'] as const;
/** A value to edit, a code or YAML view (`pre`, Monaco) or a value marked `data-raw` (a key, a secret, a snippet): left as it is. */
const SKIP = 'textarea, input, select, script, style, pre, [data-raw], [contenteditable=""], [contenteditable="true"], .monaco-editor';

function fixText(node: Text) {
  const text = node.nodeValue ?? '';
  const shown = showText(text);
  if (shown !== text && !node.parentElement?.closest(SKIP)) node.nodeValue = shown;
}

function fixElement(el: Element) {
  if (el.closest(SKIP)) return;
  for (const name of DISPLAY_ATTRS) {
    const v = el.getAttribute(name);
    const shown = v === null ? null : showText(v);
    if (v !== null && shown !== v) el.setAttribute(name, shown!);
  }
}

function sweep(root: Node) {
  if (root.nodeType === Node.TEXT_NODE) return fixText(root as Text);
  if (root.nodeType !== Node.ELEMENT_NODE) return;
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT);
  if ((root as Element).matches(SKIP) || (root as Element).closest(SKIP)) return;
  fixElement(root as Element);
  for (let n = walker.nextNode(); n; n = walker.nextNode()) {
    if (n.nodeType === Node.TEXT_NODE) fixText(n as Text);
    else fixElement(n as Element);
  }
}

/**
 * The last line of defence for hidden controls in a name (R22-3, R23-2): every text node and display attribute that the page
 * draws shows them as code points, whatever component drew it. Components still call `showText`; this covers the ones that do not.
 * Call once at start-up; it returns its stop function.
 */
export function installHiddenTextNet(root: Node = document.body): () => void {
  sweep(root);
  const observer = new MutationObserver((records) => {
    for (const r of records) {
      if (r.type === 'childList') r.addedNodes.forEach(sweep);
      else if (r.type === 'characterData') sweep(r.target);
      else if (r.target instanceof Element) fixElement(r.target);
    }
  });
  observer.observe(root, { subtree: true, childList: true, characterData: true, attributes: true, attributeFilter: [...DISPLAY_ATTRS] });
  return () => observer.disconnect();
}
