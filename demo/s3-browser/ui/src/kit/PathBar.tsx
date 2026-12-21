import { Fragment, type ReactNode } from 'react';
import { Link } from 'react-aria-components';
import { Icon } from './Icon';
import { MenuButton } from './Menu';
import { collapseCrumbs } from './logic';
import TruncatedName from '../components/TruncatedName';

export interface Crumb {
  label: string;
  href: string;
}


/** A label that fits the stub width of a narrow bar whole: it needs no floor, and a floor would pad it with a gap before the chevron. */
export const isShortCrumb = (label: string): boolean => [...label].length <= 12;

/** The location of the view: every crumb is a link, the last one is the current place. No crumbs: the captions alone. */
export function PathBar({ crumbs, max = 4, keepEnd = 2, caption }: { crumbs: Crumb[]; max?: number; /** The last crumbs that stay when the middle collapses. */ keepEnd?: number; caption?: ReactNode | ReactNode[] }) {
  const captions = (Array.isArray(caption) ? caption : [caption]).filter((c) => c !== undefined && c !== null && c !== false);
  const { head, hidden, tail } = collapseCrumbs(crumbs, max, keepEnd);
  const last = crumbs[crumbs.length - 1];
  const item = (c: Crumb) => (
    <li className={isShortCrumb(c.label) ? 'kit-path__item kit-path__item--short' : 'kit-path__item'}>
      <Link href={c.href} className="kit-path__link" aria-current={c === last ? 'page' : undefined}>
        <TruncatedName text={c.label} />
      </Link>
    </li>
  );
  const sep = <li className="kit-path__sep" aria-hidden="true"><Icon name="next" /></li>;
  return (
    <div className="kit-path">
      {crumbs.length > 0 && (
        <nav aria-label="Location" className="kit-path__nav">
          <ol className="kit-path__list">
            {head.map((c, i) => (
              <Fragment key={c.href}>
                {i > 0 && sep}
                {item(c)}
              </Fragment>
            ))}
            {hidden.length > 0 && (
              <>
                {sep}
                <li className="kit-path__item kit-path__item--menu">
                  <MenuButton
                    label={hidden.length === 1 ? 'Show 1 Hidden Folder' : `Show ${hidden.length} Hidden Folders`}
                    icon="more"
                    sections={[hidden.map((c) => ({ id: c.href, label: c.label, href: c.href }))]}
                  />
                </li>
              </>
            )}
            {tail.map((c) => (
              <Fragment key={c.href}>
                {sep}
                {item(c)}
              </Fragment>
            ))}
          </ol>
        </nav>
      )}
      {captions.map((c, i) => (
        <p key={i} className="kit-path__caption">
          {c}
        </p>
      ))}
    </div>
  );
}
