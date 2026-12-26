import { SafetyCertificateOutlined } from '@ant-design/icons';
import type { RowAction } from '../RowActionsMenu';
import type { JobRow } from '../../jobsView';

/** The row menu item that opens the rule's Verify tab: the audit of its copies. */
export function verifyCopiesAction(row: JobRow, open: (row: JobRow) => void): RowAction {
  return { key: 'verify', icon: <SafetyCertificateOutlined />, label: 'Verify Copies…', onSelect: () => open(row) };
}
