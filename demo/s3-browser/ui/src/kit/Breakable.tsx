import { showText } from '../displayText';
import { closeSentences } from '../closeSentences';
import { Children, cloneElement, Fragment, isValidElement, type ReactElement, type ReactNode } from 'react';

const IDENTIFIER = /([A-Za-z0-9]+(?:[_-][A-Za-z0-9]+)+)/;

/** A hyphenated word stays whole on a line (a bucket or rule name: `releases-mirror`); it breaks inside only when it alone is wider than the line. */
const whole = (word: string) => <span className="kit-nobreak">{word}</span>;

function split(text: string, keepHyphenWords: boolean): ReactNode {
  return showText(text).split(IDENTIFIER).map((part, i) =>
    i % 2 === 0 ? (
      part
    ) : (
      <Fragment key={i}>
        {part.split('_').map((word, j, all) => (
          <Fragment key={j}>
            {keepHyphenWords && word.includes('-') ? whole(word) : word}
            {j < all.length - 1 && (
              <>
                _<wbr />
              </>
            )}
          </Fragment>
        ))}
      </Fragment>
    ),
  );
}

/** A string with a line-break point after each `_` of an identifier (DGP_CACHE_MB), so it never breaks inside a word. Other nodes pass through. */
export function breakable(node: ReactNode): ReactNode {
  return typeof node === 'string' ? split(node, false) : node;
}

const TEXT_TAGS = new Set(['p', 'span', 'div', 'li', 'ul', 'ol', 'strong', 'em', 'b', 'i', 'small']);

/**
 * The text of a dialog body: `breakable`, and a hyphenated word (a bucket or rule name) kept whole, in a tree of text
 * elements. A component, a form control or a `code` is left as it is.
 */
export function breakableTree(node: ReactNode): ReactNode {
  if (typeof node === 'string') return split(node, true);
  if (!isValidElement(node)) return Array.isArray(node) ? Children.map(node, breakableTree) : node;
  const el = node as ReactElement<{ children?: ReactNode }>;
  if (el.type !== Fragment && (typeof el.type !== 'string' || !TEXT_TAGS.has(el.type))) return node;
  if (el.props.children === undefined) return node;
  return cloneElement(el, undefined, Children.map(el.props.children, breakableTree));
}

/** THE text of a dialog body (a message, a note, a warning): full stops closed, `breakableTree` applied. */
export function dialogBody(node: ReactNode): ReactNode {
  return breakableTree(closeSentences(node));
}
