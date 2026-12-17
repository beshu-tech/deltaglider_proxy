import { expect, test, vi } from 'vitest';
import { render } from '@testing-library/react';
import { DialogError } from '../next/DialogParts';

// An effect must return nothing or a cleanup: a browser that returns a value from scrollIntoView made React call it on unmount.
test('DialogError unmounts cleanly when scrollIntoView returns a value', () => {
  const original = Element.prototype.scrollIntoView;
  Element.prototype.scrollIntoView = (() => Promise.resolve()) as unknown as typeof original;
  const errors = vi.spyOn(console, 'error').mockImplementation(() => {});
  try {
    const view = render(<DialogError>Nope</DialogError>);
    view.unmount();
    expect(errors.mock.calls.map((c) => String(c[0]))).toEqual([]);
  } finally {
    errors.mockRestore();
    Element.prototype.scrollIntoView = original;
  }
});
