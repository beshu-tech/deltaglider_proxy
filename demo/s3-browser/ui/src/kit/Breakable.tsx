import { Fragment, type ReactNode } from 'react';

const IDENTIFIER = /([A-Za-z0-9]+(?:_[A-Za-z0-9]+)+)/;

/** A string with a line-break point after each `_` of an identifier (DGP_CACHE_MB), so it never breaks inside a word. Other nodes pass through. */
export function breakable(node: ReactNode): ReactNode {
  if (typeof node !== 'string') return node;
  return node.split(IDENTIFIER).map((part, i) =>
    i % 2 === 0 ? (
      part
    ) : (
      <Fragment key={i}>
        {part.split('_').map((word, j, all) => (
          <Fragment key={j}>
            {word}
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
