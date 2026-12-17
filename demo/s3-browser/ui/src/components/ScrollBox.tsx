import { useRef, type ReactNode } from 'react';
import { useScrollFocus } from '../hooks/useScrollFocus';

/** A docs table's own scroll box: a keyboard user can scroll it when it overflows. */
export default function ScrollBox({ label, className, style, children }: { label: string; className: string; style?: React.CSSProperties; children: ReactNode }) {
  const ref = useRef<HTMLDivElement>(null);
  useScrollFocus(ref, label);
  return <div ref={ref} className={className} style={style}>{children}</div>;
}
