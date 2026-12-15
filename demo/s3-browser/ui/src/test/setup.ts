// jsdom lacks the layout APIs AntD 6 calls on mount; stub them so components
// render. The stubs report "no match / no size", which is what a test wants.
import '@testing-library/jest-dom/vitest';
import { act, cleanup, configure } from '@testing-library/react';
import { ConfigProvider, Modal, message, notification } from 'antd';
import { createElement } from 'react';
import { takeUnmatchedRequests } from './fetchMock';
import { ASYNC_WAIT_MS, TEST_ANTD } from './render';
import { afterEach, vi } from 'vitest';

configure({ asyncUtilTimeout: ASYNC_WAIT_MS });

// jsdom never fires animation/transition end, so AntD motion would leave
// closed dialogs mounted and fire timers after the test. Static
// Modal.confirm / message render outside the tree: give them the same settings.
ConfigProvider.config({
  holderRender: (children) => createElement(ConfigProvider, TEST_ANTD, children),
});

// The default context also gets them: a tree with no provider, or one with its own
// (the app root), inherits Wave off from it.
Object.assign((ConfigProvider.ConfigContext as unknown as { _currentValue: object })._currentValue, { wave: TEST_ANTD.wave });

afterEach(async () => {
  cleanup();
  // Static Modal.confirm / message / notification render outside the test's
  // root, so cleanup() does not reach them. Close them inside act() and let
  // React finish: work left on the scheduler would run after jsdom is torn
  // down ("window is not defined").
  await act(async () => {
    Modal.destroyAll();
    message.destroy();
    notification.destroy();
    await new Promise((r) => setTimeout(r, 0));
  });
  const unmatched = takeUnmatchedRequests();
  if (unmatched.length > 0) throw new Error(`requests with no mock route (a component may have caught the error): ${[...new Set(unmatched)].join(', ')}`);
});

// The test browser asks for reduced motion: a count-up (useTweenedCount)
// then shows its final value at once. Its requestAnimationFrame tween took
// 450 ms of frames, and a loaded host stretched that past the wait of a
// findByText (the VerifyTab progress line read "0 of 40" for seconds).
const REDUCED_MOTION_QUERY = '(prefers-reduced-motion: reduce)';

if (!window.matchMedia) {
  Object.defineProperty(window, 'matchMedia', {
    writable: true,
    value: (query: string) => ({
      matches: query === REDUCED_MOTION_QUERY,
      media: query,
      onchange: null,
      addListener: vi.fn(),
      removeListener: vi.fn(),
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      dispatchEvent: vi.fn(),
    }),
  });
}

class ResizeObserverStub {
  observe() {}
  unobserve() {}
  disconnect() {}
}
if (!('ResizeObserver' in window)) {
  Object.defineProperty(window, 'ResizeObserver', { writable: true, value: ResizeObserverStub });
  Object.defineProperty(globalThis, 'ResizeObserver', { writable: true, value: ResizeObserverStub });
}

// rc-util measures scrollbars through getComputedStyle with a pseudo element,
// which jsdom does not implement; drop the pseudo argument.
const realGetComputedStyle = window.getComputedStyle.bind(window);
window.getComputedStyle = (elt: Element) => realGetComputedStyle(elt);

if (!Element.prototype.scrollIntoView) {
  Element.prototype.scrollIntoView = () => {};
}
