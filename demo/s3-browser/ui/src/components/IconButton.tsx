import type { Ref } from 'react';
import { showText } from '../displayText';
import { Button, type ButtonProps } from 'antd';

/**
 * THE icon-only button of the classic interface: `label` is its accessible name and its tooltip (a hover title), so the
 * two never differ. A `hint` adds a longer note after the name; a caller has no `title` of its own. Source guard: iconButtons.test.ts.
 */
export default function IconButton({ label: rawLabel, hint, ...props }: Omit<ButtonProps, 'children' | 'aria-label' | 'title'> & { label: string; hint?: string; ref?: Ref<HTMLAnchorElement | HTMLButtonElement> }) {
  const label = showText(rawLabel);
  return <Button {...props} aria-label={label} title={hint ? `${label} (${hint})` : label} />;
}
