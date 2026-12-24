import { useState, useEffect } from 'react';
import { Button, Space } from 'antd';
import { Alert } from './Alert';
import { CloseOutlined } from '@ant-design/icons';
import { useColors } from '../ThemeContext';
import { useNavigation } from '../NavigationContext';
import { FILES_ONLY_TIP, dismissFilesOnlyTip, filesOnlyTipDismissed } from '../listingNotes';
import { useIsNarrow } from '../useIsNarrow';
import { BREAKPOINT } from './shared-styles';
import { tint } from '../themeVars';
import { focusAfterRemoval } from '../kit/focus';
import IconButton from './IconButton';

interface Props {
  visible: boolean;
  /** Who is signed in (access key or name): the dismissal is remembered per user. */
  userKey?: string;
}

/** Dismissible tip when the user signed in with an access key but has not opened Admin. */
export default function FileBrowserSessionTip({ visible, userKey = '' }: Props) {
  const colors = useColors();
  const { navigate } = useNavigation();
  const narrow = useIsNarrow(BREAKPOINT.phone);
  const [dismissed, setDismissed] = useState(() => filesOnlyTipDismissed(userKey));

  useEffect(() => {
    setDismissed(filesOnlyTipDismissed(userKey));
  }, [visible, userKey]);

  if (!visible || dismissed) return null;

  const dismiss = (
    <IconButton
      type="text"
      size="small"
      icon={<CloseOutlined />}
      label="Dismiss this tip"
      onClick={() => {
        dismissFilesOnlyTip(userKey);
        setDismissed(true);
        focusAfterRemoval();
      }}
    />
  );

  return (
    <Alert
      type="info"
      showIcon={!narrow}
      action={dismiss}
      title={FILES_ONLY_TIP.title}
      description={
        narrow ? undefined : (
          <Space orientation="vertical" size="small" style={{ width: '100%' }}>
            <span>{FILES_ONLY_TIP.text}</span>
            <div>
              <Button type="primary" size="small" onClick={() => navigate('admin')}>
                Open Settings
              </Button>
            </div>
          </Space>
        )
      }
      style={{
        margin: narrow ? '0 12px 8px' : '0 24px 12px',
        padding: narrow ? '4px 12px' : undefined,
        border: `1px solid ${colors.BORDER}`,
        background: tint(colors.ACCENT_BLUE, 3),
      }}
    />
  );
}
