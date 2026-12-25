import { Link } from 'react-aria-components';
import { isAdminStatus } from '../adminApi';
import { restartPendingText } from '../restartPending';
import { Banner } from '../kit/Shell';
import { useAdminConfig } from '../queries/config';
import { useStorageStatus } from '../queries/storageStatus';
import { storageBannerCopy } from '../storageStatusView';
import { settingsHref } from './settingsNav';
import { configFileNote } from '../configFileNote';
import { useBannerDismissal } from '../bannerDismissal';

const SYSTEM = settingsHref({ page: 'system' });

/** The strips of every Settings page: the disk is filling or full, and the config file cannot be written. */
export function AdminBanners({ onSystem, onSessionExpired }: { onSystem: boolean; onSessionExpired: () => void }) {
  const status = useStorageStatus();
  const config = useAdminConfig({ onSessionExpired });
  const storage = status.data && isAdminStatus(status.data) ? storageBannerCopy(status.data) : null;
  const file = config.data?.config_file_writable === false ? configFileNote() : null;
  // Only the System page, where the restart-only settings are.
  const pending = onSystem ? restartPendingText(config.data?.restart_pending) : null;
  // A filling disk can be dismissed for this browser session; a pause (urgent) cannot.
  const { dismissed, dismiss } = useBannerDismissal();
  const hidden = storage !== null && storage.tone !== 'ACCENT_RED' && dismissed === storage.text;
  if ((!storage || hidden) && !file && !pending) return null;
  return (
    <>
      {storage && !hidden && (
        <Banner
          urgent={storage.tone === 'ACCENT_RED'}
          onDismiss={
            storage.tone === 'ACCENT_RED'
              ? undefined
              : () => dismiss(storage.text)
          }
          action={
            onSystem ? undefined : (
              <Link className="kit-btn kit-btn--flat" href={SYSTEM}>
                Open Storage
                <span className="kit-sr-only"> on the System page</span>
              </Link>
            )
          }
        >
          {storage.text}
        </Banner>
      )}
      {file && <Banner>{file}</Banner>}
      {pending && <Banner info>{pending}</Banner>}
    </>
  );
}
