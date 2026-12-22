import type { Ref } from 'react';
import { Button, type ButtonProps } from 'antd';

/**
 * THE icon-only button of the classic interface: `label` is its accessible name and its tooltip (a hover title), so the
 * two never differ. A `title` hint stays only when it starts with the name. Source guard: iconButtons.test.ts.
 */
export default function IconButton({ label, title, ...props }: Omit<ButtonProps, 'children' | 'aria-label'> & { label: string; ref?: Ref<HTMLAnchorElement | HTMLButtonElement> }) {
  return <Button {...props} aria-label={label} title={typeof title === 'string' && title.startsWith(label) ? title : label} />;
}
