// A name with a bidi override or another hidden control, and the scan that finds one left in the page.
import { hasHiddenControls } from '../displayText';

export const EVIL_BASE = 'report \u202Eexe.txt\u202C.txt';
export const EVIL_KEY = `rtl/${EVIL_BASE}`;
export const EVIL_FOLDER = 'dir\u202Ex\u202C';

// The attributes that carry a real value to the server or the router, not display text.
const VALUE_ATTRS = /^(data-.*|href|src|id|for|value|name|class|style|key|action|srcset|list|form)$/;

/** Every text node and display attribute under `root` that still holds a hidden control, as `where: text`. */
export function leftoverControls(root: ParentNode = document.body): string[] {
  const found: string[] = [];
  const walker = document.createTreeWalker(root as Node, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT);
  for (let n = walker.nextNode(); n; n = walker.nextNode()) {
    if (n.nodeType === Node.TEXT_NODE) {
      const at = n.parentElement;
      if (hasHiddenControls(n.textContent ?? '')) found.push(`text in <${at?.tagName.toLowerCase()} class="${at?.className ?? ''}">: ${JSON.stringify(n.textContent)}`);
      continue;
    }
    const el = n as Element;
    if (el.tagName === 'SCRIPT' || el.tagName === 'STYLE') continue;
    for (const a of Array.from(el.attributes)) {
      if (!VALUE_ATTRS.test(a.name) && hasHiddenControls(a.value)) found.push(`<${el.tagName.toLowerCase()} ${a.name}>: ${JSON.stringify(a.value)}`);
    }
  }
  return found;
}
