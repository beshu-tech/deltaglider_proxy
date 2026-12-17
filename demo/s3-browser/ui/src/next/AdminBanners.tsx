import { useState } from 'react';
import { Link } from 'react-aria-components';
import { isAdminStatus } from '../adminApi';
import { Banner } from '../kit/Shell';
import { useAdminConfig } from '../queries/config';
import { useStorageStatus } from '../queries/storageStatus';
import { storageBannerCopy } from '../storageStatusView';
import { settingsHref } from './settingsNav';
import { configFileNote } from '../configFileNote';
import { readStorage, writeStorage } from '../safeStorage';

const SYSTEM = settingsHref({ page: 'system' });
const DISMISSED_KEY = 'dg-banner-dismissed';

/** The strips of every Settings page: the disk is filling or full, and the config file cannot be written. */
export function AdminBanners({ onSystem, onSessionExpired }: { onSystem: boolean; onSessionExpired: () => void }) {
  const status = useStorageStatus();
  const config = useAdminConfig({ onSessionExpired });
  const storage = status.data && isAdminStatus(status.data) ? storageBannerCopy(status.data) : null;
  const file = config.data?.config_file_writable === false ? configFileNote(config.data.config_file_path) : null;
  // A filling disk can be dismissed for this browser session; a pause (urgent) cannot.
  const [dismissed, setDismissed] = useState(() => readStorage(DISMISSED_KEY, 'session'));
  const hidden = storage !== null && storage.tone !== 'ACCENT_RED' && dismissed === storage.text;
  if ((!storage || hidden) && !file) return null;
  return (
    <>
      {storage && !hidden && (
        <Banner
          urgent={storage.tone === 'ACCENT_RED'}
          onDismiss={
            storage.tone === 'ACCENT_RED'
              ? undefined
              : () => {
                  writeStorage(DISMISSED_KEY, storage.text, 'session');
                  setDismissed(storage.text);
                }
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
    </>
  );
}
