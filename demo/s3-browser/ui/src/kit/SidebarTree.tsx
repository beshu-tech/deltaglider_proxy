import { useId, type ReactNode } from 'react';
import { Link } from 'react-aria-components';
import { Icon, LeaveMark } from './Icon';

interface TreeRow {
  id: string;
  label: string;
  href: string;
  /** Quiet text or an icon at the end of the row (a state, a count). */
  meta?: ReactNode;
  /** The row leaves this interface: a trailing mark, and this note for assistive technology. */
  leaves?: string;
}

export interface TreeGroup {
  /** The parent that owns the rows (a backend), or null for rows with no parent. */
  parent: string | null;
  /** With no parent: a category heading ("Storage") above rows that are not indented. */
  category?: string;
  rows: TreeRow[];
}

/**
 * A navigation sidebar of locations. A parent row has an icon and its child
 * rows are indented to its text, so the two levels differ in icon, indent,
 * size and colour.
 */
export function SidebarTree({ label, groups, current, before, after }: {
  label: string;
  groups: TreeGroup[];
  current: string | null;
  /** Controls that change the list (a filter): above the list. */
  before?: ReactNode;
  after?: ReactNode;
}) {
  const idBase = useId();
  return (
    <nav aria-label={label} className="kit-tree">
      {before}
      {groups.map((g, i) => {
        const headingId = `${idBase}-g${i}`;
        return (
          <div key={g.parent ?? g.category ?? `none-${i}`} className="kit-tree__group">
            {g.parent !== null ? (
              <h2 id={headingId} className="kit-tree__parent">
                <Icon name="server" />
                <span className="kit-truncate" data-truncate="" title={g.parent}>{g.parent}</span>
              </h2>
            ) : (
              g.category !== undefined && (
                <h2 id={headingId} className="kit-tree__category">
                  {g.category}
                </h2>
              )
            )}
            <ul className="kit-tree__list" aria-labelledby={g.parent !== null || g.category !== undefined ? headingId : undefined}>
              {g.rows.map((r) => (
                <li key={r.id}>
                  <Link
                    href={r.href}
                    className={g.parent !== null ? 'kit-tree__row kit-tree__row--child' : 'kit-tree__row'}
                    aria-current={r.id === current ? 'page' : undefined}
                  >
                    <span className="kit-tree__name kit-truncate" data-truncate="" title={r.label}>{r.label}</span>
                    {r.meta !== undefined && <span className="kit-tree__meta">{r.meta}</span>}
                    {r.leaves !== undefined && (
                      <span className="kit-tree__meta">
                        <LeaveMark note={r.leaves} />
                      </span>
                    )}
                  </Link>
                </li>
              ))}
            </ul>
          </div>
        );
      })}
      {after}
    </nav>
  );
}
