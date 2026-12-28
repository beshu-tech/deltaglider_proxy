/**
 * YAML Import/Export modal for the admin config.
 *
 * Two modes:
 *
 *   mode="export": fetches the canonical YAML from the server,
 *     displays it in a read-only textarea with a Copy-to-clipboard
 *     button. Secrets are redacted server-side (no SigV4 creds,
 *     no bootstrap hash, no AES key).
 *
 *   mode="import": operator pastes / types YAML into an editor.
 *     Three-step flow:
 *       1. Validate — POST /config/validate — shows warnings.
 *       2. Confirm — explicit "Apply and Persist" button.
 *       3. Apply — POST /config/apply — shows success + persisted
 *          path; operator refreshes the parent view to see the new
 *          state.
 *
 * The modal is deliberately a single component so both flows share
 * the same close/cancel affordances and the same syntax-highlighted
 * textarea. Split into two files only if the flows diverge further.
 */

import { useCallback, useEffect, useRef, useState } from 'react';
import type { TextAreaRef } from 'antd/es/input/TextArea';
import { LinkifiedText } from './LinkifiedText';
import { Button, Checkbox, Space, Typography, Tag, Input } from 'antd';
import { Alert } from './Alert';
import { GuardedModal } from './GuardedModal';
import { CopyOutlined, CheckOutlined, UploadOutlined, DownloadOutlined } from '@ant-design/icons';
import {
  exportConfigYaml,
  validateConfigYaml,
  applyConfigYaml,
  getConfigDocumentVersion,
  ConfigConflictError,
  type ConfigApplyResponse,
  type ConfirmHeaders,
} from '../adminApi';
import { useColors } from '../ThemeContext';
import { useCopyToClipboard } from '../useCopyToClipboard';
import { plainError, type PlainError } from '../plainError';
import PlainErrorAlert from './PlainErrorAlert';
import { persistFailureText } from '../applySection';
import { warningSentence } from '../next/settingWrite';
import { downgradeSentence, keepText } from '../encryptionDowngrade';
import { useDowngradeConfirm } from '../useDowngradeConfirm';
import { openAccessOf, openAccessSentence } from '../openAccess';
import type { ConfirmableBody } from '../confirmLists';
import { storageChangeSentence, storageGroupCaption, storageGroupTitle, storageRows } from '../storageChange';
import CodeChip from './CodeChip';

const { Text, Paragraph } = Typography;

interface YamlModalProps {
  open: boolean;
  mode: 'export' | 'import';
  onClose: () => void;
  /**
   * Called when the dialog closes after a successful `applyConfigYaml`, so the
   * result shows first. Parent should refresh whatever data it displays — the
   * full config has been swapped.
   */
  onApplied?: () => void;
}

export function YamlImportExportModal({ open, mode, onClose, onApplied }: YamlModalProps) {
  const colors = useColors();
  const [yaml, setYaml] = useState('');
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<PlainError | null>(null);
  const [warnings, setWarnings] = useState<string[]>([]);
  const { copy, copied } = useCopyToClipboard();
  const [validated, setValidated] = useState(false);
  const [version, setVersion] = useState<string | null>(null);
  // The confirmations that the validated text was checked with: the apply sends the same ones.
  const [checkedWith, setCheckedWith] = useState<ConfirmHeaders>({});
  const downgrades = useDowngradeConfirm();
  const { reset: resetDowngrades, listed: listDowngrades, storageListed, openAccessListed } = downgrades;
  const [applyResult, setApplyResult] = useState<ConfigApplyResponse | null>(null);
  const textAreaRef = useRef<TextAreaRef>(null);
  const confirmRef = useRef<HTMLDivElement>(null);
  const appliedRef = useRef(false);
  const applied = Boolean(applyResult?.applied);

  // The result stays on screen until the dialog closes (Close, Esc, Back); then the parent refreshes.
  useEffect(() => {
    if (open || !appliedRef.current) return;
    appliedRef.current = false;
    onApplied?.();
  }, [open, onApplied]);

  // Reset state whenever the modal opens or the mode changes.
  useEffect(() => {
    if (!open) return;
    let cancelled = false;
    setError(null);
    setWarnings([]);
    setValidated(false);
    setApplyResult(null);
    resetDowngrades();
    if (mode === 'export') {
      setLoading(true);
      exportConfigYaml()
        .then((text) => {
          if (cancelled) return;
          setYaml(text);
          setLoading(false);
        })
        .catch((e) => {
          if (cancelled) return;
          setError(plainError(e, 'The proxy could not export the configuration. Try again.'));
          setLoading(false);
        });
    } else {
      setYaml('');
    }
    return () => {
      cancelled = true;
    };
  }, [open, mode, resetDowngrades]);

  const handleCopy = useCallback(
    () => copy(yaml, { successMessage: 'Copied configuration YAML to clipboard' }),
    [copy, yaml]
  );

  // Every list that a refusal names joins the ticks.
  const listConfirmables = useCallback((resp: ConfirmableBody) => {
    if (resp.encryption_downgrades?.length) listDowngrades(resp.encryption_downgrades);
    if (storageRows(resp).length > 0) storageListed(resp);
    const change = openAccessOf(resp);
    if (change) openAccessListed(change);
  }, [listDowngrades, storageListed, openAccessListed]);

  const handleValidate = useCallback(async (confirm: ConfirmHeaders = {}) => {
    setError(null);
    setWarnings([]);
    setValidated(false);
    if (!yaml.trim()) {
      setError({ text: 'Paste or type some YAML first.' });
      return;
    }
    setLoading(true);
    try {
      const read = await getConfigDocumentVersion();
      const resp = await validateConfigYaml(yaml, confirm);
      setVersion(read);
      setWarnings(resp.warnings || []);
      if (resp.ok) {
        setCheckedWith(confirm);
        setValidated(true);
      } else if (resp.encryption_downgrades?.length || storageRows(resp).length > 0 || openAccessOf(resp)) {
        listConfirmables(resp);
      } else if (resp.error) {
        setError({ text: resp.error });
      }
    } catch (e) {
      setError(plainError(e, 'The proxy could not validate the YAML. Try again.'));
    } finally {
      setLoading(false);
    }
  }, [yaml, listConfirmables]);

  const handleApply = useCallback(async () => {
    setError(null);
    setLoading(true);
    try {
      const resp = await applyConfigYaml(yaml, version, checkedWith);
      if (!resp.applied && (resp.encryption_downgrades?.length || storageRows(resp).length > 0 || openAccessOf(resp))) {
        setValidated(false);
        listConfirmables(resp);
        return;
      }
      setApplyResult(resp);
      if (!resp.applied) {
        setError({ text: resp.error || 'The proxy did not apply the YAML and gave no reason.' });
      } else {
        appliedRef.current = true;
        setWarnings(resp.warnings || []);
      }
    } catch (e) {
      if (e instanceof ConfigConflictError) {
        setValidated(false);
        setError({ text: 'The configuration changed after the check, so nothing was saved. Check the YAML again.' });
      } else {
        setError(plainError(e, 'The proxy could not apply the YAML. Try again.'));
      }
    } finally {
      setLoading(false);
    }
  }, [yaml, version, checkedWith, listConfirmables]);

  const openChange = downgrades.openAccess;
  const confirming = !validated && (downgrades.rows.length > 0 || downgrades.storage.length > 0 || openChange !== null);
  const canConfirm = downgrades.allStorageTicked && (!openChange || downgrades.isOpenAccessTicked) && (downgrades.storage.length > 0 || downgrades.ticked.length > 0 || openChange !== null);
  // The list sits below the long text: bring it into view when the refusal arrives.
  useEffect(() => {
    if (confirming) confirmRef.current?.scrollIntoView?.({ block: 'nearest' });
  }, [confirming, downgrades.rows.length, downgrades.storage.length]);

  // The refusal is said once: a warning that the error already holds is not listed again.
  const shownWarnings = warnings.filter((w) => !error || !error.text.includes(w.replace(/\.$/, '')));

  const title =
    mode === 'export' ? (
      <>
        <DownloadOutlined style={{ marginRight: 8 }} />
        Export configuration as YAML
      </>
    ) : (
      <>
        <UploadOutlined style={{ marginRight: 8 }} />
        Import configuration from YAML
      </>
    );

  // The buttons sit in the dialog footer, which stays in view (R28-1).
  const footer =
    mode === 'export' ? (
      <Space wrap style={{ justifyContent: 'flex-end', width: '100%' }}>
        <Button onClick={onClose}>Close</Button>
        <Button
          type="primary"
          icon={copied ? <CheckOutlined /> : <CopyOutlined />}
          onClick={() => {
            void handleCopy();
          }}
          disabled={!yaml || loading}
        >
          {copied ? 'Copied!' : 'Copy to clipboard'}
        </Button>
      </Space>
    ) : (
      <Space wrap style={{ justifyContent: 'flex-end', width: '100%' }}>
        <Button onClick={onClose}>Close</Button>
        {confirming ? (
          <Button danger onClick={() => void handleValidate({ downgrades: downgrades.ticked, storageAll: downgrades.storageAll, openAccess: downgrades.openAccessToken })} loading={loading} disabled={!canConfirm}>
            Confirm and Validate Again
          </Button>
        ) : (
          <Button onClick={() => void handleValidate()} loading={loading} disabled={!yaml.trim()}>
            Validate
          </Button>
        )}
        <Button type="primary" onClick={handleApply} loading={loading} disabled={!validated || !!applyResult?.applied}>
          Apply and Persist
        </Button>
      </Space>
    );

  return (
    <GuardedModal
      title={title}
      open={open}
      onCancel={onClose}
      busy={loading || applied}
      width={820}
      mask={{ closable: false }}
      footer={footer}
      destroyOnHidden
      // Focus the YAML box, not the close button: no focus ring in the corner
      // on open; import can paste at once, export can select at once.
      afterOpenChange={(isOpen) => {
        // The tick list is up: the open animation ended after the check answered, so focus stays on the tick.
        if (!isOpen || confirmRef.current) return;
        textAreaRef.current?.resizableTextArea?.textArea.focus({ preventScroll: true, focusVisible: false } as FocusOptions);
      }}
    >
      {mode === 'export' && (
        <Space orientation="vertical" size="small" style={{ width: '100%' }}>
          <Paragraph type="secondary" style={{ marginBottom: 8 }}>
            This is the canonical four-section YAML of the current
            runtime config. Secrets (SigV4 credentials, bootstrap
            password hash, AES master key) are redacted. You must
            refill them from your secret manager on the target side.
            Drop the output into <CodeChip>deltaglider_proxy.yaml</CodeChip>,
            point the server at it with{' '}
            <CodeChip>--config</CodeChip>, and restart.
          </Paragraph>
          {error && <PlainErrorAlert error={error} />}
          <Input.TextArea
            ref={textAreaRef}
            aria-label="Exported YAML"
            value={yaml}
            readOnly
            rows={18}
            style={{
              fontFamily: 'ui-monospace, Menlo, monospace',
              fontSize: 12,
              background: colors.BG_ELEVATED,
            }}
            placeholder={loading ? 'Loading…' : ''}
          />
        </Space>
      )}

      {mode === 'import' && (
        <Space orientation="vertical" size="small" style={{ width: '100%' }}>
          <Paragraph type="secondary" style={{ marginBottom: 8 }}>
            Paste a full YAML config document. Validate runs server-
            side (same logic as{' '}
            <CodeChip>deltaglider_proxy config lint</CodeChip>); if the
            document is clean you can then apply it. Apply swaps the
            in-memory config atomically and persists to disk.{' '}
            <Text strong>Every setting that the document leaves out goes back to its default.</Text>{' '}
            <Text strong>Secrets</Text> (SigV4 credentials, bootstrap
            hash, AES key) are preserved from the running server if
            absent in your pasted YAML.
          </Paragraph>

          <Input.TextArea
            ref={textAreaRef}
            aria-label="YAML to import"
            value={yaml}
            onChange={(e) => {
              setYaml(e.target.value);
              setValidated(false);
              setError(null);
              setWarnings([]);
              setApplyResult(null);
              resetDowngrades();
            }}
            rows={18}
            placeholder={'admission:\n  blocks: []\naccess:\n  iam_mode: gui\nstorage:\n  filesystem: /var/dgp\nadvanced:\n  cache_size_mb: 2048\n'}
            style={{
              fontFamily: 'ui-monospace, Menlo, monospace',
              fontSize: 12,
              background: colors.BG_ELEVATED,
            }}
            disabled={loading || applied}
          />

          {error && (
            <Alert
              type="error"
              title="Validation error"
              description={
                <>
                  <LinkifiedText text={error.text} />
                  {error.details && (
                    <details>
                      <summary style={{ cursor: 'pointer', fontSize: 12 }}>Details</summary>
                      <code style={{ display: 'block', fontSize: 11, overflowWrap: 'anywhere', whiteSpace: 'pre-wrap' }}>{error.details}</code>
                    </details>
                  )}
                </>
              }
              showIcon
            />
          )}
          {confirming && (
            <div ref={confirmRef}>
            {openChange && (
              <Alert
                type="warning"
                title="Access without a key"
                description={
                  <Space orientation="vertical" size={4}>
                    <Text>Tick to apply.</Text>
                    <Checkbox autoFocus checked={downgrades.isOpenAccessTicked} disabled={loading} onChange={(e) => downgrades.toggleOpenAccess(e.target.checked)}>
                      {openAccessSentence(openChange)}.
                    </Checkbox>
                  </Space>
                }
              />
            )}
            {downgrades.storage.length > 0 && (
              <Alert
                type="warning"
                title={storageGroupTitle(downgrades.storage)}
                description={
                  <Space orientation="vertical" size={4}>
                    <Text>{storageGroupCaption(downgrades.storage)}.</Text>
                    {downgrades.storage.map((c, i) => (
                      <Checkbox key={c.token} autoFocus={i === 0 && !openChange} checked={downgrades.isStorageTicked(c.token)} disabled={loading} onChange={(e) => downgrades.toggleStorage(c.token, e.target.checked)}>
                        {storageChangeSentence(c)}
                      </Checkbox>
                    ))}
                  </Space>
                }
              />
            )}
            {downgrades.rows.length > 0 && (
            <Alert
              type="warning"
              title="Encryption turns off"
              description={
                <Space orientation="vertical" size={4}>
                  <Text>{`Tick each change that you confirm. ${keepText(downgrades.rows, downgrades.storage)}`.trim()}</Text>
                  {downgrades.rows.map((d, i) => (
                    <Checkbox key={d.subject} autoFocus={i === 0 && downgrades.storage.length === 0 && !openChange} checked={downgrades.isTicked(d.subject)} disabled={loading} onChange={(e) => downgrades.toggle(d.subject, e.target.checked)}>
                      {downgradeSentence(d)}
                    </Checkbox>
                  ))}
                </Space>
              }
            />
            )}
            </div>
          )}
          {shownWarnings.length > 0 && (
            <Alert
              type="warning"
              title={`${shownWarnings.length} warning${shownWarnings.length === 1 ? '' : 's'}`}
              description={
                <ul style={{ margin: '4px 0', paddingLeft: 16 }}>
                  {shownWarnings.map((w, i) => (
                    <li key={i} style={{ fontFamily: 'ui-monospace, Menlo, monospace', fontSize: 12 }}>
                      <LinkifiedText text={warningSentence(w)} />
                    </li>
                  ))}
                </ul>
              }
              showIcon
            />
          )}
          {validated && !applyResult && (
            <Alert
              type="success"
              title="YAML is valid"
              description={
                <Space orientation="vertical" size={2}>
                  <Text>Click Apply to swap the running config.</Text>
                  {checkedWith.openAccess && openChange && <Text strong>Confirmed: {openAccessSentence(openChange)}.</Text>}
                  {downgrades.rows.filter((d) => checkedWith.downgrades?.includes(d.subject)).map((d) => (
                    <Text key={d.subject} strong>Confirmed: {downgradeSentence(d)}</Text>
                  ))}
                  {checkedWith.storageAll && downgrades.storage.map((c) => (
                    <Text key={c.token} strong>Confirmed: {storageChangeSentence(c)}</Text>
                  ))}
                </Space>
              }
              showIcon
            />
          )}
          {applyResult?.applied && persistFailureText(applyResult) && (
            <Alert type="warning" showIcon title={persistFailureText(applyResult)} />
          )}
          {applyResult && applyResult.applied && (
            <Alert
              type="success"
              title="Config applied"
              description={
                <Space orientation="vertical" size={2}>
                  <div>
                    <Tag color={applyResult.persisted ? 'green' : 'orange'}>
                      {applyResult.persisted ? 'persisted to disk' : 'in-memory only'}
                    </Tag>
                    {applyResult.requires_restart && (
                      <Tag color="orange">restart required for some fields</Tag>
                    )}
                  </div>
                  <Text>The page reloads when you close this dialog.</Text>
                </Space>
              }
              showIcon
            />
          )}
        </Space>
      )}
    </GuardedModal>
  );
}
