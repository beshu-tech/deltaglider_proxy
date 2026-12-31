// R54-2: a failure toast stays until closed; a later toast waits behind it and shows after it.
import { act, render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { expect, test } from 'vitest';
import { ToastProvider } from '../kit/Toast';
import { useToast } from '../kit/toastContext';
import { failureToast } from '../next/errorText';

function Raise() {
  const toast = useToast();
  return (
    <>
      <button onClick={() => toast(failureToast('The proxy does not answer', { label: 'Retry', onAction: () => undefined }))}>fail</button>
      <button onClick={() => toast({ title: 'Member removed' })}>info</button>
    </>
  );
}

test('a toast that comes while a failure toast shows waits; the failure keeps its Retry, and the next toast shows after Close', async () => {
  const user = userEvent.setup();
  render(
    <ToastProvider>
      <Raise />
    </ToastProvider>,
  );
  await user.click(screen.getByRole('button', { name: 'fail' }));
  await user.click(screen.getByRole('button', { name: 'info' }));
  expect(screen.getByText('The proxy does not answer')).toBeInTheDocument();
  expect(screen.getByRole('button', { name: 'Retry' })).toBeInTheDocument();
  expect(screen.queryByText('Member removed')).toBeNull();
  await act(async () => {
    await new Promise((r) => setTimeout(r, 50));
  });
  expect(screen.getByText('The proxy does not answer')).toBeInTheDocument();
  await user.click(screen.getByRole('button', { name: 'Close' }));
  expect(await screen.findByText('Member removed')).toBeInTheDocument();
  expect(screen.queryByText('The proxy does not answer')).toBeNull();
});

test('a second failure toast waits behind the first one', async () => {
  const user = userEvent.setup();
  function Two() {
    const toast = useToast();
    return <button onClick={() => { toast(failureToast('First failure')); toast(failureToast('Second failure')); }}>both</button>;
  }
  render(
    <ToastProvider>
      <Two />
    </ToastProvider>,
  );
  await user.click(screen.getByRole('button', { name: 'both' }));
  expect(screen.getByText('First failure')).toBeInTheDocument();
  expect(screen.queryByText('Second failure')).toBeNull();
  await user.click(screen.getByRole('button', { name: 'Close' }));
  expect(await screen.findByText('Second failure')).toBeInTheDocument();
});

test('R58-6: a failure toast is in the alert region, any other toast in the polite status region', async () => {
  const user = userEvent.setup();
  render(
    <ToastProvider>
      <Raise />
    </ToastProvider>,
  );
  await user.click(screen.getByRole('button', { name: 'info' }));
  expect(within(screen.getByRole('status')).getByText('Member removed')).toBeInTheDocument();
  expect(screen.queryByRole('alert')).toBeNull();
  await user.click(screen.getByRole('button', { name: 'Close' }));
  await user.click(screen.getByRole('button', { name: 'fail' }));
  expect(within(screen.getByRole('alert')).getByText('The proxy does not answer')).toBeInTheDocument();
  expect(within(screen.getByRole('status')).queryByText('The proxy does not answer')).toBeNull();
});
