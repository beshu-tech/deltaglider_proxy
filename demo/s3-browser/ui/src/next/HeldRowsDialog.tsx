import { useState } from 'react';
import type { HeldRow } from '../adminApi';
import { HELD_ROWS_INTRO } from '../heldRowsView';
import { BoxedGroup, EmptyRow, PropertyRow } from '../kit/BoxedList';
import { Button } from '../kit/Button';
import { Dialog } from '../kit/Dialog';
import { useDiscardHeldRow, useRestoreHeldRow } from '../queries/heldRows';
import { DialogError } from './DialogParts';
import { failureText } from './errorText';

/** The kept-aside rows, one named line each, with Restore and Discard. */
export function HeldRowsDialog({ isOpen, rows, onClose }: { isOpen: boolean; rows: HeldRow[]; onClose: () => void }) {
  const restore = useRestoreHeldRow();
  const discard = useDiscardHeldRow();
  const [error, setError] = useState<string | null>(null);
  const [discarding, setDiscarding] = useState<HeldRow | null>(null);
  const onRestore = (row: HeldRow) => {
    setError(null);
    restore.mutate(row.key, { onError: (e) => setError(failureText(e, 'The change was not restored.')) });
  };
  return (
    <>
      <Dialog isOpen={isOpen && !discarding} onCancel={onClose} title="Kept-Aside Changes">
        <BoxedGroup intro={HELD_ROWS_INTRO}>
          {rows.length === 0 && <EmptyRow>No change is kept aside.</EmptyRow>}
          {rows.map((row) => (
            <PropertyRow
              key={row.key}
              label={row.label}
              below={row.blocked_by ?? undefined}
              action={
                <>
                  {row.blocked_by === null && (
                    <Button variant="normal" onPress={() => onRestore(row)} isPending={restore.isPending && restore.variables === row.key}>
                      Restore
                    </Button>
                  )}
                  <Button variant="flat" onPress={() => setDiscarding(row)}>
                    Discard…
                  </Button>
                </>
              }
            />
          ))}
        </BoxedGroup>
        {error && <DialogError>{error}</DialogError>}
      </Dialog>
      <Dialog
        isOpen={discarding !== null}
        onCancel={() => setDiscarding(null)}
        title="Discard Change?"
        destructive
        target={{ kind: 'Change', name: discarding?.label ?? '' }}
        actionLabel="Discard"
        busyLabel="Discarding…"
        onAction={async () => {
          if (!discarding) return;
          try {
            await discard.mutateAsync(discarding.key);
            setDiscarding(null);
          } catch (e) {
            return failureText(e, 'The change was not discarded.');
          }
        }}
      >
        The change is removed on every node. It cannot be restored after this.
      </Dialog>
    </>
  );
}
