import { Children, cloneElement, Fragment, isValidElement, type ReactElement, type ReactNode } from 'react';

const TERMINAL = /[.!?:;)\]"'”’…]$/;
const wordsOf = (text: string) => text.trim().split(/\s+/).filter(Boolean).length;

function plainText(node: ReactNode): string {
  if (typeof node === 'string' || typeof node === 'number') return String(node);
  if (Array.isArray(node)) return node.map(plainText).join('');
  if (isValidElement(node)) return plainText((node as ReactElement<{ children?: ReactNode }>).props.children);
  return '';
}

/** Pure: a sentence of three words or more that does not end in a stop gets a full stop (a lone name is left alone). */
export function endSentence(text: string): string {
  const t = text.trimEnd();
  return wordsOf(t) < 3 || TERMINAL.test(t) ? text : `${t}.`;
}

function closeLast(children: ReactNode): ReactNode {
  const list = Children.toArray(children);
  const last = list[list.length - 1];
  if (typeof last !== 'string' || wordsOf(plainText(list)) < 3) return children;
  return [...list.slice(0, -1), endSentence(last)];
}

/** THE full-stop rule of every dialog body, in both interfaces: a bare string and a `p` end in a full stop when their last part is a string. A `p` of class `target` is a name and stays as it is. A `div` is a label or a heading as often as a sentence, so it only holds paragraphs. */
export function closeSentences(node: ReactNode, top = true): ReactNode {
  if (typeof node === 'string') return top ? endSentence(node) : node;
  if (Array.isArray(node)) return Children.map(node, (n) => closeSentences(n, false));
  if (!isValidElement(node)) return node;
  const el = node as ReactElement<{ children?: ReactNode }>;
  if (el.props.children === undefined) return node;
  if (el.type === 'p') return /\btarget\b/.test((el.props as { className?: string }).className ?? '') ? node : cloneElement(el, undefined, closeLast(el.props.children));
  if (el.type !== Fragment && el.type !== 'div') return node;
  return cloneElement(el, undefined, Children.map(el.props.children, (n) => closeSentences(n, false)));
}
