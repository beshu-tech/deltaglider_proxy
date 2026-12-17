import { ExperimentOutlined, LoadingOutlined } from '@ant-design/icons';
import { useDemoData } from '../hooks/useDemoData';
import { useColors } from '../ThemeContext';

const MENU_ICON_STYLE: React.CSSProperties = { fontSize: 14, width: 22, textAlign: 'center', display: 'inline-flex', justifyContent: 'center' };

interface Props {
  bucket: string;
  onDone: () => void;
  variant?: 'inline' | 'empty-state';
  label?: string;
}


export default function DemoDataGenerator({ bucket, onDone, variant = 'inline', label = 'Demo Data' }: Props) {
  const { generating, progress, generate } = useDemoData(bucket, onDone);

  const { TEXT_SECONDARY, ACCENT_BLUE } = useColors();
  const isEmptyState = variant === 'empty-state';

  return (
    <div>
      <button
        className="btn-reset dg-hover-text"
        onClick={generate}
        disabled={generating}
        style={{
          gap: isEmptyState ? 12 : 8,
          padding: '4px 8px',
          color: isEmptyState ? ACCENT_BLUE : TEXT_SECONDARY,
          fontSize: isEmptyState ? 13 : 11,
          fontWeight: isEmptyState ? 600 : 400,
          width: isEmptyState ? 'auto' : '100%',
          border: 'none',
          borderRadius: isEmptyState ? 8 : undefined,
          background: 'transparent',
          transition: 'color 0.15s',
          fontFamily: "var(--font-ui)",
          // Text at 0.7 opacity read 3.4:1 (R1-34): only a running job dims it.
          opacity: generating ? 0.6 : 1,
        }}
      >
        {generating
          ? <LoadingOutlined aria-hidden="true" style={MENU_ICON_STYLE} />
          : <ExperimentOutlined aria-hidden="true" style={MENU_ICON_STYLE} />
        }
        <span>{progress || label}</span>
      </button>
    </div>
  );
}
