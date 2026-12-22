import { useRef, type CSSProperties, type ReactNode } from 'react';
import { useScrollFocus } from '../hooks/useScrollFocus';

interface Props {
  label: string;
  className?: string;
  style?: CSSProperties;
  /** `pre` for a block of text. */
  as?: 'div' | 'pre';
  testId?: string;
  children: ReactNode;
}

/** THE scroll box of text and tables: a keyboard user reaches it, with a name, while it overflows. */
export default function ScrollBox({ label, className, style, as = 'div', testId, children }: Props) {
  const ref = useRef<HTMLDivElement & HTMLPreElement>(null);
  useScrollFocus(ref, label);
  const Tag = as;
  return <Tag ref={ref} className={className} style={style} data-testid={testId}>{children}</Tag>;
}
