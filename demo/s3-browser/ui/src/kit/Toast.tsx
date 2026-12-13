import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { Button, IconButton } from './Button';
import { isUndoKey, toastTimeout, type ToastMessage } from './logic';
import { ToastContext } from './toastContext';



/**
 * One toast at a time, centered at the bottom. The region is always in the
 * page (role="status"), so a screen reader hears each new toast. Hover or
 * focus pauses the timer.
 */
export function ToastProvider({ children }: { children: ReactNode }) {
  const [toast, setToast] = useState<(ToastMessage & { id: number }) | null>(null);
  const [paused, setPaused] = useState(false);
  const seq = useRef(0);
  const show = useCallback((t: ToastMessage) => {
    seq.current += 1;
    setToast({ ...t, id: seq.current });
  }, []);
  const close = useCallback(() => setToast(null), []);

  useEffect(() => {
    // A deadline holds through a pause: its action stops working then.
    if (!toast || (paused && toast.until === undefined)) return;
    const timer = window.setTimeout(close, toastTimeout(toast));
    return () => window.clearTimeout(timer);
  }, [toast, paused, close]);

  // A toast is hard to reach with the keyboard: its Undo also runs on Ctrl/Cmd+Z.
  useEffect(() => {
    const action = toast?.action;
    if (!action?.undo) return;
    const onKey = (e: KeyboardEvent) => {
      const el = e.target instanceof HTMLElement ? e.target : null;
      const inText = Boolean(el?.closest('input, textarea, select, [contenteditable="true"]'));
      if (!isUndoKey(e, inText) || document.querySelector('.kit-scrim') !== null) return;
      e.preventDefault();
      action.onAction();
      close();
    };
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, [toast, close]);

  const value = useMemo(() => show, [show]);
  return (
    <ToastContext.Provider value={value}>
      {children}
      <div className="kit-toast-region" role="status" aria-live="polite">
        {toast && (
          <div
            key={toast.id}
            className="kit-toast"
            onMouseEnter={() => setPaused(true)}
            onMouseLeave={() => setPaused(false)}
            onFocus={() => setPaused(true)}
            onBlur={() => setPaused(false)}
          >
            <span className="kit-toast__title">{toast.title}</span>
            {toast.action && (
              <Button
                variant="flat"
                onPress={() => {
                  toast.action?.onAction();
                  close();
                }}
              >
                {toast.action.label}
              </Button>
            )}
            <IconButton label="Close" icon="close" onPress={close} />
          </div>
        )}
      </div>
    </ToastContext.Provider>
  );
}
