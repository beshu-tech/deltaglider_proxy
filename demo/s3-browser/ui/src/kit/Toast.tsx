import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { Button, IconButton } from './Button';
import { toastTimeout, type ToastMessage } from './logic';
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
    if (!toast || paused) return;
    const timer = window.setTimeout(close, toastTimeout(toast));
    return () => window.clearTimeout(timer);
  }, [toast, paused, close]);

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
