/**
 * Full-IAM YAML export / import modal.
 *
 * Distinct from {@link YamlImportExportModal}, which round-trips the
 * runtime *config* (admission / access / storage / advanced sections,
 * secrets redacted). THIS modal round-trips the entire *IAM* state —
 * users, groups, OAuth/auth providers, and group-mapping rules — as an
 * `access:`-shaped declarative YAML.
 *
 * Two modes:
 *
 *   mode="export": fetches the full IAM as YAML INCLUDING real secrets
 *     (secret_access_key, client_secret) so a re-import is lossless.
 *     ⚠️ The output holds LIVE credentials — the UI warns prominently
 *     and offers a copy + download-to-file affordance.
 *
 *   mode="import": operator pastes / types YAML. Flow:
 *       1. Validate — POST /config/declarative-iam-validate — a DRY RUN
 *          that returns a change summary (N created / M updated / K
 *          deleted) WITHOUT mutating any state.
 *       2. Confirm — the summary IS the confirmation; an explicit
 *          "Apply IAM changes" button reconciles atomically.
 *       3. Apply — POST /config/declarative-iam-apply.
 *
 * The reconcile is by-NAME and runs in a single SQLite transaction, so
 * a partial/failed import never leaves IAM half-written.
 */

import { useCallback, useEffect, useRef, useState } from 'react';
import { Button, Space, Typography, Tag, Input } from 'antd';
import { Alert } from './Alert';
import { message } from '../toast';
import { downloadBlob } from '../utils';
import { GuardedModal } from './GuardedModal';
import {
  CopyOutlined,
  CheckOutlined,
  UploadOutlined,
  DownloadOutlined,
  WarningOutlined,
} from '@ant-design/icons';
import {
  exportFullIamYaml,
  validateFullIamYaml,
  applyFullIamYaml,
  isStaleVersion,
  type IamImportPlan,
  type IamImportSummary,
} from '../adminApi';
import { StorageAskCancelled } from '../confirmBroker';
import { useColors } from '../ThemeContext';
import { useCopyToClipboard } from '../useCopyToClipboard';
import { plainError, type PlainError } from '../plainError';
import { iamChangeCount } from '../iamImportSummary';
import PlainErrorAlert from './PlainErrorAlert';
import CodeChip from './CodeChip';

const { Text, Paragraph } = Typography;

interface Props {
  open: boolean;
  mode: 'export' | 'import';
  onClose: () => void;
  /** Called when the dialog closes after a successful apply — parent should refresh IAM views. */
  onApplied?: () => void;
}

function SummaryTags({ s }: { s: IamImportSummary }) {
  const row = (label: string, created: number, updated: number, deleted: number) => {
    if (created === 0 && updated === 0 && deleted === 0) return null;
    return (
      <div style={{ display: 'flex', gap: 8, alignItems: 'center', flexWrap: 'wrap' }}>
        <Text strong style={{ minWidth: 78, display: 'inline-block' }}>{label}</Text>
        {created > 0 && <Tag color="green">{created} created</Tag>}
        {updated > 0 && <Tag color="blue">{updated} updated</Tag>}
        {deleted > 0 && <Tag color="red">{deleted} deleted</Tag>}
      </div>
    );
  };
  return (
    <Space orientation="vertical" size={4} style={{ width: '100%' }}>
      {row('Users', s.users_created, s.users_updated, s.users_deleted)}
      {row('Groups', s.groups_created, s.groups_updated, s.groups_deleted)}
      {row('Providers', s.providers_created, s.providers_updated, s.providers_deleted)}
      {s.mapping_rules_replaced > 0 && (
        <div style={{ display: 'flex', gap: 8, alignItems: 'center' }}>
          <Text strong style={{ minWidth: 78, display: 'inline-block' }}>Rules</Text>
          <Tag color="purple">{s.mapping_rules_replaced} mapping rule{s.mapping_rules_replaced === 1 ? '' : 's'} replaced</Tag>
        </div>
      )}
      {s.external_identities_applied > 0 && (
        <div style={{ display: 'flex', gap: 8, alignItems: 'center' }}>
          <Text strong style={{ minWidth: 78, display: 'inline-block' }}>Logins</Text>
          <Tag color="cyan">
            {s.external_identities_applied} OAuth login binding{s.external_identities_applied === 1 ? '' : 's'} added or changed
          </Tag>
        </div>
      )}
    </Space>
  );
}

export function FullIamYamlModal({ open, mode, onClose, onApplied }: Props) {
  const colors = useColors();
  const [yaml, setYaml] = useState('');
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<PlainError | null>(null);
  const { copy, copied } = useCopyToClipboard();
  const [preview, setPreview] = useState<IamImportPlan | null>(null);
  const [applied, setApplied] = useState<IamImportSummary | null>(null);
  const appliedRef = useRef(false);

  // The result stays on screen until the dialog closes; then the parent refreshes.
  useEffect(() => {
    if (open || !appliedRef.current) return;
    appliedRef.current = false;
    onApplied?.();
  }, [open, onApplied]);

  // Reset whenever the modal opens or the mode flips.
  useEffect(() => {
    if (!open) return;
    let cancelled = false;
    setError(null);
    setPreview(null);
    setApplied(null);
    if (mode === 'export') {
      setLoading(true);
      setYaml('');
      exportFullIamYaml(true)
        .then((text) => {
          if (cancelled) return;
          setYaml(text);
          setLoading(false);
        })
        .catch((e) => {
          if (cancelled) return;
          setError(plainError(e, 'The proxy could not export the IAM YAML. Try again.'));
          setLoading(false);
        });
    } else {
      setYaml('');
    }
    return () => {
      cancelled = true;
    };
  }, [open, mode]);

  const handleCopy = useCallback(
    () => copy(yaml, { successMessage: 'Copied full IAM YAML to clipboard (contains live secrets)' }),
    [copy, yaml]
  );

  const handleDownload = useCallback(() => {
    downloadBlob(new Blob([yaml], { type: 'application/yaml' }), 'deltaglider-iam.yaml', () => void message.success('“deltaglider-iam.yaml” downloaded'));
  }, [yaml]);

  const handleValidate = useCallback(async () => {
    setError(null);
    setPreview(null);
    setApplied(null);
    if (!yaml.trim()) {
      setError({ text: 'Paste or type some IAM YAML first.' });
      return;
    }
    setLoading(true);
    try {
      setPreview(await validateFullIamYaml(yaml));
    } catch (e) {
      if (e instanceof StorageAskCancelled) return;
      setError(plainError(e, 'The proxy could not validate the IAM YAML. Try again.'));
    } finally {
      setLoading(false);
    }
  }, [yaml]);

  const handleApply = useCallback(async () => {
    setError(null);
    setLoading(true);
    try {
      const res = await applyFullIamYaml(yaml, preview?.version, preview?.confirm);
      setApplied(res);
      appliedRef.current = true;
    } catch (e) {
      if (e instanceof StorageAskCancelled) return;
      if (isStaleVersion(e)) {
        setPreview(null);
        setError({ text: 'The users, groups, providers or mapping rules changed after the check, so nothing was saved. Check the YAML again.' });
      } else {
        setError(plainError(e, 'The proxy could not apply the IAM YAML. Try again.'));
      }
    } finally {
      setLoading(false);
    }
  }, [yaml, preview]);

  const title =
    mode === 'export' ? (
      <>
        <DownloadOutlined style={{ marginRight: 8 }} />
        Export full IAM as YAML
      </>
    ) : (
      <>
        <UploadOutlined style={{ marginRight: 8 }} />
        Import full IAM from YAML
      </>
    );

  // The buttons sit in the dialog footer, which stays in view (R28-1).
  const footer =
    mode === 'export' ? (
      <Space wrap style={{ justifyContent: 'flex-end', width: '100%' }}>
        <Button onClick={onClose}>Close</Button>
        <Button icon={<DownloadOutlined />} onClick={handleDownload} disabled={!yaml || loading}>
          Download .yaml
        </Button>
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
        <Button onClick={handleValidate} loading={loading} disabled={!yaml.trim()}>
          Validate (dry run)
        </Button>
        <Button type="primary" danger onClick={handleApply} loading={loading} disabled={!preview || preview.no_changes || !!applied}>
          Apply IAM changes
        </Button>
      </Space>
    );

  return (
    <GuardedModal title={title} open={open} onCancel={onClose} busy={loading || applied !== null} width={820} mask={{ closable: false }} footer={footer} destroyOnHidden>
      {mode === 'export' && (
        <Space orientation="vertical" size="small" style={{ width: '100%' }}>
          <Alert
            type="warning"
            showIcon
            icon={<WarningOutlined />}
            title="This file contains live credentials"
            description={
              <Paragraph style={{ marginBottom: 0 }}>
                The export includes real <CodeChip>secret_access_key</CodeChip> and{' '}
                <CodeChip>client_secret</CodeChip> values so a re-import is lossless.
                Treat the output like a password file — store it in a secret
                manager, never commit it to a public repo, and delete any local
                copy when done.
              </Paragraph>
            }
          />
          <Paragraph type="secondary" style={{ marginBottom: 8 }}>
            This is the entire IAM state (users, groups, OAuth providers and
            group-mapping rules) as declarative <CodeChip>access:</CodeChip> YAML.
            Re-import it on another instance with <Text strong>Import full IAM</Text>.
          </Paragraph>
          {error && <PlainErrorAlert error={error} />}
          <Input.TextArea
            aria-label="Exported IAM YAML"
            value={yaml}
            readOnly
            rows={18}
            style={{ fontFamily: 'ui-monospace, Menlo, monospace', fontSize: 12, background: colors.BG_ELEVATED }}
            placeholder={loading ? 'Loading…' : ''}
          />
        </Space>
      )}

      {mode === 'import' && (
        <Space orientation="vertical" size="small" style={{ width: '100%' }}>
          <Paragraph type="secondary" style={{ marginBottom: 8 }}>
            Paste a full IAM YAML document (the output of <Text strong>Export
            full IAM</Text>). Validate previews exactly what would change without
            touching anything. Apply makes everyone match this document, all at
            once — any users, groups, providers, or rules <Text strong>not</Text>{' '}
            in the YAML are <Text strong>deleted</Text>.
          </Paragraph>

          <Input.TextArea
            aria-label="IAM YAML to import"
            value={yaml}
            onChange={(e) => {
              setYaml(e.target.value);
              setPreview(null);
              setApplied(null);
              setError(null);
            }}
            rows={16}
            placeholder={'access:\n  iam_mode: declarative\n  iam_users:\n    - name: alice\n      access_key_id: AKIA…\n      secret_access_key: …\n  iam_groups: []\n  auth_providers: []\n  group_mapping_rules: []\n'}
            style={{ fontFamily: 'ui-monospace, Menlo, monospace', fontSize: 12, background: colors.BG_ELEVATED }}
            disabled={loading || applied !== null}
          />

          {error && <PlainErrorAlert error={error} />}

          {preview && !applied && (
            <Alert
              type={preview.no_changes ? 'info' : 'warning'}
              showIcon
              title={
                preview.no_changes
                  ? 'No changes — the YAML matches the live IAM state'
                  : `Dry run: ${iamChangeCount(preview)} change${iamChangeCount(preview) === 1 ? '' : 's'} to apply`
              }
              description={preview.no_changes ? undefined : <SummaryTags s={preview} />}
            />
          )}

          {applied && (
            <Alert
              type="success"
              showIcon
              title={applied.no_changes ? 'Applied — nothing changed' : 'IAM import applied'}
              description={applied.no_changes ? 'The page reloads when you close this dialog.' : <><SummaryTags s={applied} /><div>The page reloads when you close this dialog.</div></>}
            />
          )}
        </Space>
      )}
    </GuardedModal>
  );
}
