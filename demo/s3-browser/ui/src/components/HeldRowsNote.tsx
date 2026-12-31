import { useState } from 'react';
import { Button, Typography } from 'antd';
import type { HeldRow, PlainError } from '../adminApi';
import { plainError } from '../plainError';
import { HELD_ROWS_INTRO, heldRowsBannerText } from '../heldRowsView';
import { useDiscardHeldRow, useHeldRows, useRestoreHeldRow } from '../queries/heldRows';
import { Alert } from './Alert';
import { Modal } from './Modal';
import PlainErrorAlert from './PlainErrorAlert';
import { SPACE } from './shared-styles';

/** A notice on the IAM pages when a sync kept changes aside; Review opens the list. */
export default function HeldRowsNote() {
  const held = useHeldRows();
  const [open, setOpen] = useState(false);
  const rows = held.data ?? [];
  const text = heldRowsBannerText(rows.length);
  if (!text && !open) return null;
  return (
    <>
      {text && (
        <Alert
          type="warning"
          showIcon
          style={{ marginBottom: SPACE.lg }}
          title={text}
          action={<Button size="small" onClick={() => setOpen(true)}>Review</Button>}
        />
      )}
      <Modal open={open} title="Kept-aside changes" onCancel={() => setOpen(false)} footer={<Button onClick={() => setOpen(false)}>Close</Button>}>
        <HeldRowsList rows={rows} />
      </Modal>
    </>
  );
}

function HeldRowsList({ rows }: { rows: HeldRow[] }) {
  const restore = useRestoreHeldRow();
  const discard = useDiscardHeldRow();
  const [error, setError] = useState<PlainError | null>(null);
  const busy = restore.isPending || discard.isPending;
  const onDiscard = (row: HeldRow) =>
    Modal.confirm({
      title: 'Discard this change?',
      content: `${row.label}. The change is removed on every node. It cannot be restored after this`,
      okText: 'Discard',
      okButtonProps: { danger: true },
      autoFocusButton: 'cancel',
      onOk: () => discard.mutateAsync(row.key).catch((e: unknown) => setError(plainError(e, 'The change was not discarded.'))),
    });
  return (
    <div>
      <p>{HELD_ROWS_INTRO}</p>
      {rows.length === 0 && <p>No change is kept aside.</p>}
      <ul style={{ listStyle: 'none', padding: 0, margin: 0 }}>
        {rows.map((row) => (
          <li key={row.key} style={{ display: 'flex', gap: SPACE.sm, alignItems: 'center', padding: `${SPACE.sm}px 0`, flexWrap: 'wrap' }}>
            <span style={{ flex: 1, minWidth: 0, overflowWrap: 'anywhere' }}>
              {row.label}
              {row.blocked_by && <Typography.Text type="secondary" style={{ display: 'block' }}>{row.blocked_by}</Typography.Text>}
            </span>
            {row.blocked_by === null && (
              <Button
                size="small"
                disabled={busy}
                onClick={() => {
                  setError(null);
                  restore.mutate(row.key, { onError: (e) => setError(plainError(e, 'The change was not restored.')) });
                }}
              >
                Restore
              </Button>
            )}
            <Button size="small" danger disabled={busy} onClick={() => onDiscard(row)}>
              Discard
            </Button>
          </li>
        ))}
      </ul>
      {error && <PlainErrorAlert error={error} style={{ marginTop: SPACE.sm }} />}
    </div>
  );
}
