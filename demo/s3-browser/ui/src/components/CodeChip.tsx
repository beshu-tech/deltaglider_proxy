import { Children, type ReactNode } from 'react';
import { Typography } from 'antd';

const { Text } = Typography;

/** THE inline code chip of the classic interface: it wraps as a whole or shrinks with an ellipsis (theme.css), and `title` shows all of it. */
export default function CodeChip({ children, style }: { children: ReactNode; style?: React.CSSProperties }) {
  const parts = Children.toArray(children);
  const title = parts.every((p) => typeof p === 'string' || typeof p === 'number') ? parts.join('') : undefined;
  return (
    <Text code title={title} style={style}>
      {children}
    </Text>
  );
}
