/** The help card of the classic Trace page states what the test does not check, with the text of the new page. */
import { screen } from '@testing-library/react';
import { afterEach, expect, test, vi } from 'vitest';
import TracePanel from '../components/TracePanel';
import { NOT_CHECKED } from '../next/traceView';
import { mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

afterEach(() => vi.unstubAllGlobals());

test('the help card names the signature, and claims no rules equal to real traffic', () => {
  mockFetch();
  const view = renderWithQuery(<TracePanel />);
  const note = NOT_CHECKED.find((c) => c.title === 'Signature')?.text;
  expect(note).toMatch(/cannot verify a signature/);
  expect(screen.getByText(new RegExp(`${note}\\.`))).toBeInTheDocument();
  expect(screen.queryByText(/same request rules as real traffic/)).toBeNull();
  view.unmount();
});
