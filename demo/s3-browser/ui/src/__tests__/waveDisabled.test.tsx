/**
 * AntD Wave starts a frame callback and a React root of its own on a click
 * (only where layout makes the target visible). cleanup() cannot reach that
 * root, so its late work ran after jsdom was gone ("window is not defined").
 * Every tree a test can render must have Wave off, with or without a provider.
 */
import { act, render } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { Button, ConfigProvider, Switch } from 'antd';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { mockLayout } from '../test/layout';
import { renderWithQuery } from '../test/render';

const WAVE_HOLDER = '[style*="position: absolute"][style*="left: 0px"][style*="top: 0px"]';

beforeEach(() => mockLayout(30));
afterEach(() => vi.restoreAllMocks());

async function clickAndWaitForFrames(container: HTMLElement) {
  const user = userEvent.setup();
  await user.click(container.querySelector('button')!);
  await user.click(container.querySelector('[role="switch"]')!);
  // Wave inserts its holder in the next animation frame (16 ms).
  await act(async () => { await new Promise((r) => setTimeout(r, 60)); });
}

const Tree = () => (
  <>
    <Button>Go</Button>
    <Switch />
  </>
);

test('a tree with no ConfigProvider starts no wave', async () => {
  const { container, unmount } = render(<Tree />);
  await clickAndWaitForFrames(container);
  expect(container.querySelectorAll(WAVE_HOLDER)).toHaveLength(0);
  unmount();
});

test('a tree under the shared test wrapper starts no wave', async () => {
  const { container, unmount } = renderWithQuery(<Tree />);
  await clickAndWaitForFrames(container);
  expect(container.querySelectorAll(WAVE_HOLDER)).toHaveLength(0);
  unmount();
});

test('a tree with its own ConfigProvider (the app root does this) starts no wave', async () => {
  const { container, unmount } = render(
    <ConfigProvider theme={{ token: { colorPrimary: '#123456' } }}>
      <Tree />
    </ConfigProvider>,
  );
  await clickAndWaitForFrames(container);
  expect(container.querySelectorAll(WAVE_HOLDER)).toHaveLength(0);
  unmount();
});
