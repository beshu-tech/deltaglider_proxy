import { Fragment } from 'react';
import { BoxedGroup, PropertyRow } from '../kit/BoxedList';
import { Dialog } from '../kit/Dialog';
import { metaKeyLabel } from '../platform';
import { shortcutGroups, type NextScreenName } from './shortcuts';

/** The keys that work on this screen of the new interface, one group per scope. */
export default function ShortcutsDialog({ screen, canAdmin, onClose }: { screen: NextScreenName; canAdmin: boolean; onClose: () => void }) {
  return (
    <Dialog isOpen onCancel={onClose} title="Keyboard Shortcuts">
      {shortcutGroups(screen, metaKeyLabel(), canAdmin).map((g) => (
        <BoxedGroup key={g.title} title={g.title}>
          {g.rows.map((r) => (
            <PropertyRow
              key={r.what}
              label={r.what}
              value={
                <span className="kit-keys">
                  {r.keys.map((k, i) => (
                    <Fragment key={k}>
                      {i > 0 && (r.keys[0] === metaKeyLabel() ? '+' : ' ')}
                      <kbd className="kit-kbd">{k}</kbd>
                    </Fragment>
                  ))}
                </span>
              }
            />
          ))}
        </BoxedGroup>
      ))}
    </Dialog>
  );
}
