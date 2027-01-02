// The Duplicate User note says what the copy gets: groups from a mapping rule do not copy.
import { screen } from '@testing-library/react';
import { expect, test, vi } from 'vitest';
import CloneNameModal from '../components/CloneNameModal';
import { DuplicateDialog } from '../next/DuplicateDialog';
import { renderWithQuery } from '../test/render';

const ok = () => Promise.resolve(null);

test.each([
  ['classic', () => <CloneNameModal noun="user" source="admin-bob-1a2b3c4d5e6f" existing={[]} onConfirm={ok} onCancel={vi.fn()} />],
  ['next', () => <DuplicateDialog noun="user" source="admin-bob-1a2b3c4d5e6f" existing={[]} onConfirm={ok} onCancel={vi.fn()} />],
])('%s: the note does not promise the groups of a mapping rule', async (_ui, dialog) => {
  renderWithQuery(dialog());
  const note = await screen.findByText(/The copy is a local user with new credentials/);
  expect(note).toHaveTextContent('Groups from a mapping rule do not copy');
  expect(screen.queryByText(/same permissions and groups/)).not.toBeInTheDocument();
});
