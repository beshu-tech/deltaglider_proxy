import { useState } from 'react';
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
import { Button } from '../kit/Button';
import { heldRowsBannerText } from '../heldRowsView';
import { useHeldRows } from '../queries/heldRows';
import { HeldRowsDialog } from './HeldRowsDialog';

const SYSTEM = settingsHref({ page: 'system' });

/** The strips of every Settings page: the disk is filling or full, the config file cannot be written, and (on the IAM pages) changes kept aside by a sync. */
export function AdminBanners({ onSystem, onIam = false, onSessionExpired }: { onSystem: boolean; onIam?: boolean; onSessionExpired: () => void }) {
  const status = useStorageStatus();
  const config = useAdminConfig({ onSessionExpired });
  const storage = status.data && isAdminStatus(status.data) ? storageBannerCopy(status.data) : null;
  const file = config.data?.config_file_writable === false ? configFileNote() : null;
  // Only the System page, where the restart-only settings are.
  const pending = onSystem ? restartPendingText(config.data?.restart_pending) : null;
  // A filling disk can be dismissed for this browser session; a pause (urgent) cannot.
  const { dismissed, dismiss } = useBannerDismissal();
  const hidden = storage !== null && storage.tone !== 'ACCENT_RED' && dismissed === storage.text;
  const held = useHeldRows({ enabled: onIam });
  const [reviewing, setReviewing] = useState(false);
  const heldText = onIam ? heldRowsBannerText(held.data?.length ?? 0) : null;
  if ((!storage || hidden) && !file && !pending && !heldText && !reviewing) return null;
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
      {heldText && (
        <Banner
          action={
            <Button
              variant="flat"
              onPress={() => {
                // Read the list again: a group made since the banner may have freed a row.
                void held.refetch();
                setReviewing(true);
              }}
            >
              Review…
            </Button>
          }
        >
          {heldText}
        </Banner>
      )}
      <HeldRowsDialog isOpen={reviewing} rows={held.data ?? []} onClose={() => setReviewing(false)} onSessionExpired={onSessionExpired} />
    </>
  );
}
