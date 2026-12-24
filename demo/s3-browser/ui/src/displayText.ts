import type { ReactNode } from 'react';

/** Controls that change how a name reads or hide in it: bidi marks, zero-width and format characters, C0/C1 controls, tags. ZWJ and ZWNJ stay (emoji and Persian words need them), and so do tab and line feed (plain whitespace). */
// eslint-disable-next-line no-control-regex -- the controls are the point
const HIDDEN = /[\u0000-\u0008\u000B-\u001F\u007F-\u009F\u00AD\u061C\u180E\u200B\u200E\u200F\u2028-\u202E\u2060-\u206F\uFEFF\uFFF9-\uFFFB\u{E0000}-\u{E007F}]/gu;

const mark = (ch: string) => `⟨U+${(ch.codePointAt(0) ?? 0).toString(16).toUpperCase().padStart(4, '0')}⟩`;

/** THE way to show a name that a user or a client supplied (an object key, a bucket, a user, a metadata value): a hidden control shows as its code point, in place. Never use it for the value that goes to the server. */
export function showText(text: string): string {
  return text.replace(HIDDEN, mark);
}

export function hasHiddenControls(text: string): boolean {
  return new RegExp(HIDDEN.source, 'u').test(text);
}

/** `showText` for a node that may be a string: a component or an element passes through. */
export function showNode(node: ReactNode): ReactNode {
  return typeof node === 'string' ? showText(node) : node;
}
