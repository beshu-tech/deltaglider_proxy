import { Input } from 'antd';
import { SearchOutlined } from '@ant-design/icons';
import type { CSSProperties } from 'react';
import { useColors } from '../ThemeContext';

/** THE filter of a classic list: every admin list that can pass about 50 rows has one. The label is the sentence ("Filter rules"). */
export default function ListFilter({ label, placeholder, value, onChange, size = 'middle', style }: {
  label: string;
  placeholder?: string;
  value: string;
  onChange: (value: string) => void;
  size?: 'small' | 'middle';
  style?: CSSProperties;
}) {
  const colors = useColors();
  return (
    <Input
      aria-label={label}
      size={size}
      placeholder={placeholder ?? `${label}…`}
      prefix={<SearchOutlined style={{ color: colors.TEXT_MUTED }} />}
      value={value}
      onChange={(e) => onChange(e.target.value)}
      allowClear
      style={style}
    />
  );
}
