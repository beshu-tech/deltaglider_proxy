/** R57-2 on the next interface: a refused download toasts the refusal, never "started". */
import { act, renderHook } from '@testing-library/react';
import type { ReactNode } from 'react';
import { afterEach, expect, test, vi } from 'vitest';
import { ApiError } from '../errorHandling';
import { ToastContext } from '../kit/toastContext';
import { useDownload } from '../next/useObjectActions';

const s3 = vi.hoisted(() => ({ getDownloadUrl: vi.fn() }));
vi.mock('../s3client', async (orig) => ({ ...(await orig<typeof import('../s3client')>()), getDownloadUrl: s3.getDownloadUrl }));

afterEach(() => vi.restoreAllMocks());

test('a refusal toasts its text and clicks no link', async () => {
  const clicked: string[] = [];
  vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(function (this: HTMLAnchorElement) {
    clicked.push(this.href);
  });
  const text = 'The proxy refused the download of “f3.txt” (451): Legal hold';
  s3.getDownloadUrl.mockRejectedValueOnce(new ApiError(text, 451, 'Rejected', text));
  const toasts: string[] = [];
  const wrapper = ({ children }: { children: ReactNode }) => <ToastContext.Provider value={(t) => { toasts.push(t.title); }}>{children}</ToastContext.Provider>;
  const { result } = renderHook(() => useDownload(), { wrapper });
  await act(() => result.current('dir0/f3.txt', 'r57-b'));
  expect(toasts).toEqual([`${text}.`]);
  expect(clicked).toEqual([]);
});
