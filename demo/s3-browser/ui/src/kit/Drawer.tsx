import { useEffect, useRef, type ReactNode } from 'react';

/**
 * A navigation sidebar over the view on a narrow viewport. Opening it moves
 * focus to its current row; Esc or a press on the scrim closes it, and focus
 * goes back to where it came from.
 */
export function Drawer({ onClose, children }: { onClose: () => void; children: ReactNode }) {
  const panel = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const opener = document.activeElement;
    const node = panel.current;
    const target = node?.querySelector<HTMLElement>('[aria-current="page"]') ?? node?.querySelector<HTMLElement>('a[href], button, input');
    target?.focus();
    return () => {
      // Only when focus is still in the drawer: a navigation that closed it moved focus on purpose.
      const active = document.activeElement;
      const stillHere = active === null || active === document.body || Boolean(node?.contains(active));
      if (stillHere && opener instanceof HTMLElement && opener.isConnected) opener.focus();
    };
  }, []);
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      // One layer for each press: an open menu or dialog closes first.
      if (e.key !== 'Escape' || document.querySelector('.kit-popover, .kit-scrim') !== null) return;
      e.preventDefault();
      onClose();
    };
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, [onClose]);
  return (
    <>
      <div className="kit-drawer-scrim" aria-hidden="true" onClick={onClose} />
      <div ref={panel} className="kit-drawer kit-overlay">
        {children}
      </div>
    </>
  );
}
