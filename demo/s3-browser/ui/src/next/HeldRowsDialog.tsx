import { useState } from 'react';
import type { HeldRow } from '../adminApi';
import { HELD_ROWS_INTRO } from '../heldRowsView';
import { BoxedGroup, EmptyRow, PropertyRow } from '../kit/BoxedList';
import { Button } from '../kit/Button';
import { Dialog } from '../kit/Dialog';
import { useDiscardHeldRow, useRestoreHeldRow } from '../queries/heldRows';
import { DialogError } from './DialogParts';
import { useDialogFailure } from './dialogFailure';

/** The kept-aside rows, one named line each, with Restore and Discard. */
export function HeldRowsDialog({ isOpen, rows, onClose, onSessionExpired }: { isOpen: boolean; rows: HeldRow[]; onClose: () => void; onSessionExpired: () => void }) {
  const restore = useRestoreHeldRow();
  const discard = useDiscardHeldRow();
  const failed = useDialogFailure(onSessionExpired);
  const [error, setError] = useState<string | null>(null);
  const [discarding, setDiscarding] = useState<HeldRow | null>(null);
  const onRestore = (row: HeldRow) => {
    setError(null);
    // A row that is gone leaves the list (read again); the list dialog stays open.
    restore.mutate(row.key, { onError: (e) => setError(failed(e, 'The change was not restored.', () => undefined)) });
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
            return failed(e, 'The change was not discarded.', () => setDiscarding(null));
          }
        }}
      >
        The change is removed on every node. It cannot be restored after this.
      </Dialog>
    </>
  );
}
