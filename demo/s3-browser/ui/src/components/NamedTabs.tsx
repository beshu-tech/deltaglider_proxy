import { useLayoutEffect, useRef } from 'react';
import { Tabs, type TabsProps } from 'antd';

/** THE AntD Tabs of the classic interface: its tab list has an accessible name (AntD gives the list no `aria-label` prop). */
export default function NamedTabs({ label, ...props }: TabsProps & { label: string }) {
  const box = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    box.current?.querySelector('[role="tablist"]')?.setAttribute('aria-label', label);
  });
  return (
    <div ref={box}>
      <Tabs {...props} />
    </div>
  );
}
