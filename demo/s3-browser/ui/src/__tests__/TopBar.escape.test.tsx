import { screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { expect, test, vi } from 'vitest';
import TopBar from '../components/TopBar';
import { renderWithQuery } from '../test/render';

test('Esc in the object filter clears it, closes the box and returns focus to the Search button (R3-33)', async () => {
  const onSearchChange = vi.fn();
  const user = userEvent.setup();
  renderWithQuery(
    <TopBar bucket="releases" prefix="" onNavigate={() => {}} isMobile={false} onMenuClick={() => {}} onRefresh={() => {}} searchQuery="app" onSearchChange={onSearchChange} refreshing={false} />,
  );
  const box = await screen.findByRole('textbox', { name: 'Filter objects and folders' });
  await user.click(box);
  await user.keyboard('{Escape}');
  expect(onSearchChange).toHaveBeenCalledWith('');
  await waitFor(() => expect(screen.queryByRole('textbox', { name: 'Filter objects and folders' })).toBeNull());
  await waitFor(() => expect(screen.getByRole('button', { name: 'Search objects' })).toHaveFocus());
});
