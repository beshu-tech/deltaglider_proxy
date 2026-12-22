import { Button } from 'antd';
import { CloseOutlined } from '@ant-design/icons';
import { useBannerDismissal } from '../bannerDismissal';
import { cssVar, noticeBand } from '../themeVars';
import { storageBannerCopy } from '../storageStatusView';
import { isAdminStatus } from '../adminApi';
import { useStorageStatus } from '../queries/storageStatus';
import { TYPE, SPACE } from './shared-styles';
import IconButton from './IconButton';

/**
 * Admin pages only: a line when the disk is filling up or uploads are paused,
 * with the way to the Storage card. Nothing when healthy, while checking, or
 * for a session that is not an admin (it sees no privileged link).
 */
export default function StorageBanner({ enabled, onFix }: { enabled: boolean; onFix: () => void }) {
  const { data } = useStorageStatus(enabled);
  const { dismissed, dismiss } = useBannerDismissal();
  if (!enabled || !data || !isAdminStatus(data)) return null;
  const copy = storageBannerCopy(data);
  if (!copy) return null;
  // A filling disk can be dismissed for this browser session; a pause (urgent) cannot, as in the new interface.
  const urgent = copy.tone === 'ACCENT_RED';
  if (!urgent && dismissed === copy.text) return null;
  return (
    <div
      // A pause is urgent; a filling disk is not.
      role={urgent ? 'alert' : 'status'}
      aria-label="Storage"
      style={{
        display: 'flex',
        alignItems: 'center',
        justifyContent: 'space-between',
        flexWrap: 'wrap',
        gap: SPACE.xs,
        padding: `${SPACE.xs}px ${SPACE.md}px`,
        fontSize: TYPE.md,
        ...noticeBand(copy.tone),
      }}
    >
      <span style={{ display: 'flex', alignItems: 'center', gap: SPACE.xs }}>
        <span aria-hidden style={{ width: SPACE.xs, height: SPACE.xs, borderRadius: '50%', background: cssVar(copy.tone), flex: 'none' }} />
        {copy.text}
      </span>
      <span style={{ display: 'flex', alignItems: 'center', gap: SPACE.xs }}>
        <Button type="link" size="small" onClick={onFix} style={{ padding: 0, fontWeight: 600 }}>
          Open Storage<span className="sr-only"> on the System page</span>
        </Button>
        {!urgent && <IconButton type="text" label="Dismiss" icon={<CloseOutlined />} onClick={() => dismiss(copy.text)} />}
      </span>
    </div>
  );
}
