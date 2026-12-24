/** R20-9: the wait for a page chunk shows text and is announced as busy, in both interfaces. */
import { render, screen } from '@testing-library/react';
import type { ComponentType } from 'react';
import { expect, test } from 'vitest';
import { AdminScreen, NextFrameScreen, ObjectsScreen, SettingsScreen } from '../screens/LazyScreens';

const bare = <P extends object>(C: ComponentType<P>) => <C {...({} as P)} />;

test.each([
  ['next frame', () => bare(NextFrameScreen)],
  ['next Settings', () => bare(SettingsScreen)],
  ['next Objects', () => bare(ObjectsScreen)],
  ['classic admin', () => bare(AdminScreen)],
])('%s: the page chunk loads behind a named, busy status', (_name, screenOf) => {
  const { unmount } = render(screenOf());
  const status = screen.getByRole('status');
  expect(status).toHaveAttribute('aria-busy', 'true');
  expect(status).toHaveTextContent('Loading…');
  unmount();
});
