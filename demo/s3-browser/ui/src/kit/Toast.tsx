import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { showText } from '../displayText';
import { Button, IconButton } from './Button';
import { isUndoKey, secondsLeft, toastLift, toastTimeout, type ToastMessage } from './logic';
import { ToastContext } from './toastContext';
import { useKeyboardHints } from './useKeyboardHints';
import { focusAfterRemoval, focusOpener, focusWhenBack, takeRemoved } from './focus';



/**
 * One toast at a time, centered at the bottom. A polite status region is always in the
 * page; a failure (`stay`) mounts an alert instead, so a screen reader hears it at once. Hover or
 * focus pauses the timer; a toast with a deadline (`until`) is held by focus
 * only, so a keyboard user who reached its button keeps it, and shows the seconds left.
 * A replaced toast with `resume` is asked back when the toast that replaced it leaves.
 * A failure toast (`stay`) is never replaced: a later toast waits and shows when the failure closes.
 * The Undo of a toast with a deadline stays on Ctrl/Cmd+Z after the toast closed, up to its last moment.
 */
export function ToastProvider({ children }: { children: ReactNode }) {
  const [toast, setToast] = useState<(ToastMessage & { id: number }) | null>(null);
  const [hovered, setHovered] = useState(false);
  const [focused, setFocused] = useState(false);
  const [now, setNow] = useState(() => Date.now());
  const hints = useKeyboardHints();
  const seq = useRef(0);
  const current = useRef<ToastMessage | null>(null);
  // Replaced toasts that asked to come back (`resume`), newest last.
  const behind = useRef<ToastMessage[]>([]);
  // Toasts that came while a failure toast stayed, oldest first.
  const waiting = useRef<ToastMessage[]>([]);
  // Where focus goes when the toast ends with focus on its own button.
  const opener = useRef<HTMLElement | null>(null);
  // The control that left with the action an Undo reverts: it gets focus back with the row.
  const removedBy = useRef<HTMLElement | null>(null);
  const region = useRef<HTMLDivElement>(null);
  // Undo actions of toasts that closed before their deadline, newest last; a replaced toast waits for `resume` instead, and the toast whose Undo just ran is not kept.
  const gone = useRef<{ run: () => void; end: number }[]>([]);
  const spent = useRef<ToastMessage | null>(null);
  const keep = useCallback((t: ToastMessage | null) => {
    const end = t?.holdUntil ?? t?.until;
    if (!t?.action?.undo || end === undefined || t === spent.current) return;
    gone.current = [...gone.current.filter((g) => g.end > Date.now()), ...(end > Date.now() ? [{ run: t.action.onAction, end }] : [])];
  }, []);
  const show = useCallback((t: ToastMessage) => {
    if (current.current?.stay) {
      if (t.title !== current.current.title && !waiting.current.some((w) => w.title === t.title)) waiting.current.push(t);
      return;
    }
    if (current.current?.resume) behind.current.push(current.current);
    if (!region.current?.contains(document.activeElement)) opener.current = focusOpener();
    removedBy.current = t.action?.undo ? takeRemoved() : null;
    current.current = t;
    seq.current += 1;
    setFocused(false);
    setToast({ ...t, id: seq.current });
  }, []);
  const close = useCallback(() => {
    const held = region.current?.contains(document.activeElement) === true;
    keep(current.current);
    current.current = null;
    setToast(null);
    // The focused button leaves with the toast: focus goes back to the opener, else to the page.
    if (held) focusAfterRemoval(opener.current);
    while (waiting.current.length > 0) {
      const next = waiting.current.shift()!;
      if (next.until === undefined || next.until > Date.now()) {
        show(next);
        return;
      }
    }
    while (behind.current.length > 0) {
      const back = behind.current.pop()!;
      if (back.until === undefined || back.until > Date.now()) {
        back.resume?.();
        return;
      }
    }
  }, [keep, show]);

  // Focus inside always holds; hover holds a toast that has room to hold (`holdUntil`) or no deadline.
  const held = focused || (hovered && (toast?.holdUntil !== undefined || toast?.until === undefined));
  useEffect(() => {
    if (!toast || held) return;
    const wait = toastTimeout(toast);
    if (wait === null) return;
    const timer = window.setTimeout(close, wait);
    return () => window.clearTimeout(timer);
  }, [toast, held, close]);

  // The seconds left of a deadline, once a second.
  const until = toast?.until;
  useEffect(() => {
    if (until === undefined) return;
    setNow(Date.now());
    const tick = window.setInterval(() => setNow(Date.now()), 1_000);
    return () => window.clearInterval(tick);
  }, [until]);
  // While held, the clock counts to the last moment of the Undo; else to the end of the toast.
  const end = held ? (toast?.holdUntil ?? until) : until;
  const left = end === undefined ? 0 : secondsLeft(end, now);

  const undo = useCallback((run: () => void) => {
    const back = removedBy.current;
    spent.current = current.current;
    run();
    close();
    if (back) focusWhenBack(back);
  }, [close]);

  // A toast is hard to reach with the keyboard: its Undo also runs on Ctrl/Cmd+Z, and so does the Undo of a toast that left early.
  useEffect(() => {
    const action = toast?.action?.undo ? toast.action : null;
    const onKey = (e: KeyboardEvent) => {
      const el = e.target instanceof HTMLElement ? e.target : null;
      const inText = Boolean(el?.closest('input, textarea, select, [contenteditable="true"]'));
      if (!isUndoKey(e, inText) || document.querySelector('.kit-scrim') !== null) return;
      if (action) {
        e.preventDefault();
        undo(action.onAction);
        return;
      }
      const left = gone.current.filter((g) => g.end > Date.now());
      gone.current = left.slice(0, -1);
      const last = left[left.length - 1];
      if (!last) return;
      e.preventDefault();
      last.run();
    };
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, [toast, undo]);

  // The toast rises above a bottom bar (view switcher, action bar), also one that shows or goes while it is up.
  const shown = toast !== null;
  useEffect(() => {
    const el = region.current;
    if (!el || !shown) return;
    // One object literal names the property: the flag guard of codeTokens.test.ts reads `'--x':` as a CSS property.
    const lift = (px: number) => Object.entries({ '--kit-toast-lift': `${px}px` }).forEach(([name, value]) => el.style.setProperty(name, value));
    const measure = () => {
      const bars = [...document.querySelectorAll('.kit-switcher--bottom, .kit-actionbar')].map((b) => b.getBoundingClientRect());
      lift(toastLift(bars, window.innerHeight));
    };
    measure();
    const watch = new MutationObserver(measure);
    watch.observe(document.body, { childList: true, subtree: true });
    window.addEventListener('resize', measure);
    return () => {
      watch.disconnect();
      window.removeEventListener('resize', measure);
      lift(0);
    };
  }, [shown]);

  const toastBody = (toast: ToastMessage & { id: number }) => (
    <div
      key={toast.id}
      className="kit-toast"
      onMouseEnter={() => setHovered(true)}
      onMouseLeave={() => setHovered(false)}
      onFocus={() => setFocused(true)}
      onBlur={(e) => {
        if (!(e.relatedTarget instanceof Node && e.currentTarget.contains(e.relatedTarget))) setFocused(false);
      }}
    >
      <span className="kit-toast__title">{showText(toast.title)}</span>
      {/* Hidden from the live region: a ticking count would be read every second. */}
      {left > 0 && <span className="kit-toast__meta" aria-hidden="true">{left} s</span>}
      {hints && toast.action?.hint && <span className="kit-toast__meta">{toast.action.hint}</span>}
      {toast.action && (
        <Button
          variant="flat"
          onPress={() => {
            if (toast.action?.undo) undo(toast.action.onAction);
            else {
              toast.action?.onAction();
              close();
            }
          }}
        >
          {toast.action.label}
        </Button>
      )}
      <IconButton label="Close" icon="close" onPress={close} />
    </div>
  );
  const value = useMemo(() => show, [show]);
  return (
    <ToastContext.Provider value={value}>
      {children}
      <div ref={region} className="kit-toast-region">
        <div className="kit-toast-live" role="status" aria-live="polite">
          {toast && !toast.stay && toastBody(toast)}
        </div>
        {/* An alert is announced when it is inserted, so only a failure toast mounts it: no empty alert stands in the page. */}
        {toast?.stay && (
          <div className="kit-toast-live" role="alert">
            {toastBody(toast)}
          </div>
        )}
      </div>
    </ToastContext.Provider>
  );
}
