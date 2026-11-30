/**
 * The quiet band over a folder with three or more compressed archives or
 * packages: it names them, links the formats page, and can be dismissed.
 */
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { expect, test, vi } from 'vitest';
import CompressedFilesNotice from '../components/CompressedFilesNotice';
import { NavigationContext } from '../NavigationContext';

function renderNotice(keys: string[], location: string, navigate = vi.fn()) {
  render(
    <NavigationContext.Provider value={{ navigate, subPath: '' }}>
      <CompressedFilesNotice keys={keys} location={location} />
    </NavigationContext.Provider>,
  );
  return navigate;
}

test('two compressed files show nothing', () => {
  renderNotice(['r/a.tar.gz', 'r/b.tgz', 'r/c.zip'], 'releases\0r/');
  expect(screen.queryByRole('note')).toBeNull();
});

test('three compressed files show the notice, which links the formats page', async () => {
  const navigate = renderNotice(['r/a.tar.gz', 'r/b.tar.gz', 'r/c.deb', 'r/d.zip'], 'releases\0r2/');
  const note = screen.getByRole('note', { name: 'Compressed files in this folder' });
  expect(note.textContent).toContain('3 files here are already compressed (.gz, .deb)');
  await userEvent.click(screen.getByRole('link', { name: 'Which formats work well' }));
  expect(navigate).toHaveBeenCalledWith('/_/docs/reference-file-formats');
});

test('a dismissed folder stays quiet; another folder still shows the notice', async () => {
  const keys = ['a.gz', 'b.gz', 'c.gz'];
  const { unmount } = render(
    <CompressedFilesNotice keys={keys} location={'releases\0r3/'} />,
  );
  await userEvent.click(screen.getByRole('button', { name: 'Dismiss the compressed files notice' }));
  expect(screen.queryByRole('note')).toBeNull();
  unmount();
  render(<CompressedFilesNotice keys={keys} location={'releases\0r3/'} />);
  expect(screen.queryByRole('note')).toBeNull();
  render(<CompressedFilesNotice keys={keys} location={'releases\0r4/'} />);
  expect(screen.getByRole('note')).toBeTruthy();
});
