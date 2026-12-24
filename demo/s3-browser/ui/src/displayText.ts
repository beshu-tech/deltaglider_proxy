import { cloneElement, isValidElement, type ReactElement, type ReactNode } from 'react';

/**
 * Characters that change how a name reads, or hide in it: bidi marks, zero-width and format characters, C0/C1 controls, tags,
 * and fillers that draw nothing. The spaces that look like U+0020 stay: the app's own sentences use U+00A0 ("2m ago"), and a date may hold U+202F.
 * ZWJ and ZWNJ stay (emoji and Persian words need them), and so do tab and line feed (plain whitespace).
 */
// eslint-disable-next-line no-control-regex, no-misleading-character-class -- the controls and the combining characters are the point
const HIDDEN = /[\u0000-\u0008\u000B-\u001F\u007F-\u009F\u00AD\u061C\u180E\u200B\u200E\u200F\u2028-\u202E\u2060-\u206F\uFEFF\uFFF9-\uFFFB\u{E0000}-\u{E007F}\u034F\u115F\u1160\u17B4\u17B5\u180B-\u180D\u180F\u2800\u3164\uFFA0\u{1BCA0}-\u{1BCA3}\u{E0100}-\u{E01EF}]/gu;

/** A variation selector shows as it is after an emoji base (`❤️`) or in a keycap (`1️⃣`); anywhere else it is a mark. */
const VARIATION = /[\uFE00-\uFE0F]/u;
// eslint-disable-next-line no-misleading-character-class -- the variation selectors are the point
const ANY = new RegExp(`${HIDDEN.source}|${VARIATION.source}`, 'gu');
const EMOJI_BASE = /^\p{Extended_Pictographic}$/u;

function bareVariation(text: string, at: number): boolean {
  if (text.startsWith('\u20E3', at + 1)) return false;
  const before = Array.from(text.slice(Math.max(0, at - 2), at)).pop() ?? '';
  return !EMOJI_BASE.test(before);
}

const mark = (ch: string) => `⟨U+${(ch.codePointAt(0) ?? 0).toString(16).toUpperCase().padStart(4, '0')}⟩`;

/** THE way to show a name that a user or a client supplied (an object key, a bucket, a user, a metadata value): a hidden control shows as its code point, in place. Never use it for the value that goes to the server. */
export function showText(text: string): string {
  return text.replace(ANY, (ch, at: number) => (VARIATION.test(ch) && !bareVariation(text, at) ? ch : mark(ch)));
}

export function hasHiddenControls(text: string): boolean {
  return showText(text) !== text;
}

/** `showText` for a node that may be a string: a component or an element passes through. */
export function showNode(node: ReactNode): ReactNode {
  return typeof node === 'string' ? showText(node) : node;
}

/** `showText` through a node tree: every string, in an array or in the children of an element, is shown; props other than `children` are left as they are. */
export function showTree(node: ReactNode): ReactNode {
  if (typeof node === 'string') return showText(node);
  if (Array.isArray(node)) return node.map(showTree);
  if (isValidElement(node)) {
    const children = (node as ReactElement<{ children?: unknown }>).props.children;
    if (typeof children === 'function' || children === undefined || children === null) return node;
    return cloneElement(node, undefined, showTree(children as ReactNode));
  }
  return node;
}
