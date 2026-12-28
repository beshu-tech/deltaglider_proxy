import { useLayoutEffect, useRef } from 'react';
import { Table, type TableProps } from 'antd';

/** THE AntD Table of the classic interface: its `<table>` has an accessible name (AntD gives it no `aria-label` prop). */
export default function NamedTable<T extends object>({ label, ...props }: TableProps<T> & { label: string }) {
  const box = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    box.current?.querySelector('table')?.setAttribute('aria-label', label);
  });
  return (
    <div ref={box}>
      <Table<T> {...props} />
    </div>
  );
}
