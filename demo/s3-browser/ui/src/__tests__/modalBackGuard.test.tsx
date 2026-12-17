/**
 * Back on a modal with typed input: the modal's own history entry has the page's URL, so the router
 * leaves it alone and the modal hook asks once (R2-02).
 */
import { act, render, screen, waitFor } from '@testing-library/react';
import { useCallback, useState } from 'react';
import { describe, expect, test, vi } from 'vitest';
import { useBackClosesModal } from '../hooks/useOverlayClose';
import { useLeaveGuard } from '../leaveGuard';
import { useUrlRouter } from '../useUrlRouter';

function Harness({ ask }: { ask: () => Promise<boolean> }) {
  useUrlRouter();
  const [open, setOpen] = useState(true);
  const close = useCallback(() => setOpen(false), []);
  useBackClosesModal(open, close);
  useLeaveGuard(open ? ask : null);
  return <p>{open ? 'modal open' : 'modal closed'}</p>;
}

const back = () => act(async () => { window.history.back(); await new Promise((r) => setTimeout(r, 30)); });

describe('Back on a modal with typed input', () => {
  test('asks once; Keep leaves the modal open and a second Back asks again', async () => {
    const ask = vi.fn<() => Promise<boolean>>().mockResolvedValue(false);
    render(<Harness ask={ask} />);
    await back();
    expect(ask).toHaveBeenCalledTimes(1);
    expect(screen.getByText('modal open')).toBeInTheDocument();
    await back();
    expect(ask).toHaveBeenCalledTimes(2);
    expect(screen.getByText('modal open')).toBeInTheDocument();
  });

  test('Discard closes the modal', async () => {
    const ask = vi.fn<() => Promise<boolean>>().mockResolvedValue(true);
    render(<Harness ask={ask} />);
    await back();
    await waitFor(() => expect(screen.getByText('modal closed')).toBeInTheDocument());
    expect(ask).toHaveBeenCalledTimes(1);
  });
});
