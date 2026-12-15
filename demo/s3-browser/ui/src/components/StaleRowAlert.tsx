import { Alert, Button } from 'antd';
import { SPACE } from './shared-styles';

/** The save was refused because the row changed after the form opened: the one way on is the stored row. */
export default function StaleRowAlert({ what, onReload }: { what: string; onReload?: () => void }) {
  return (
    <Alert
      type="warning"
      showIcon
      title={`The ${what} changed after you opened it, so nothing was saved`}
      description="Load the current values, and then make your change again. Your edits in this form are lost."
      action={onReload && <Button size="small" onClick={onReload}>Load current values</Button>}
      style={{ marginBottom: SPACE.md }}
    />
  );
}
