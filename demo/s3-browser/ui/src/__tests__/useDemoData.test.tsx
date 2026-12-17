import { act, renderHook } from '@testing-library/react';
import { StrictMode } from 'react';
import { expect, test, vi } from 'vitest';
import { useDemoData } from '../hooks/useDemoData';

vi.mock('../s3client', async (importOriginal) => ({ ...(await importOriginal<typeof import('../s3client')>()), uploadObject: async () => {} }));

test('the button is free again after a run under StrictMode, which mounts twice', async () => {
  const done = vi.fn();
  const { result } = renderHook(() => useDemoData("releases", done), { wrapper: StrictMode });
  await act(() => result.current.generate());
  expect(done).toHaveBeenCalledOnce();
  expect(result.current.generating).toBe(false);
});
