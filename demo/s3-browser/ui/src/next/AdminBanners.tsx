import { Link } from 'react-aria-components';
import { isAdminStatus } from '../adminApi';
import { Banner } from '../kit/Shell';
import { useAdminConfig } from '../queries/config';
import { useStorageStatus } from '../queries/storageStatus';
import { storageBannerCopy } from '../storageStatusView';
import { settingsHref } from './settingsNav';
import { configFileNote } from '../configFileNote';

const SYSTEM = settingsHref({ page: 'system' });

/** The strips of every Settings page: the disk is filling or full, and the config file cannot be written. */
export function AdminBanners({ onSystem, onSessionExpired }: { onSystem: boolean; onSessionExpired: () => void }) {
  const status = useStorageStatus();
  const config = useAdminConfig({ onSessionExpired });
  const storage = status.data && isAdminStatus(status.data) ? storageBannerCopy(status.data) : null;
  const file = config.data?.config_file_writable === false ? configFileNote(config.data.config_file_path) : null;
  if (!storage && !file) return null;
  return (
    <>
      {storage && (
        <Banner
          urgent={storage.tone === 'ACCENT_RED'}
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
    </>
  );
}
