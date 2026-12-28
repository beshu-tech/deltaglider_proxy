/**
 * Start the one-off `backfill-metadata` job (Jobs → New job → Heal
 * metadata…). The job stamps DeltaGlider's metadata (content hashes, sizes,
 * created-at) onto objects that were written to the backend without the
 * proxy, re-stamps delta references whose metadata is broken, and converts
 * deltas that name their reference only in `dg-ref-key`, reading each
 * object once to hash it and rewriting only its metadata.
 * POST /_/api/admin/jobs with kind `backfill-metadata`.
 *
 * The bucket list has a search box and the backend of each bucket, and it
 * scrolls on its own so Start stays in view. After a start, only the
 * buckets that failed stay selected.
 */
import { useEffect, useState } from 'react';
import { Button, Checkbox, Input, Typography } from 'antd';
import { Alert } from './Alert';
import { message } from '../toast';
import { GuardedModal, GuardedCancel } from './GuardedModal';
import { useQueryClient } from '@tanstack/react-query';
import { TagsOutlined } from '@ant-design/icons';
import { startBackfillMetadata } from '../adminApi';
import { qk } from '../queries/keys';
import { useColors } from '../ThemeContext';
import { useBucketOrigins } from '../queries/backends';
import { plainError } from '../plainError';
import { healRows, keepFailed, searchRows } from '../jobPick';
import CodeChip from './CodeChip';

const { Text } = Typography;

interface Props {
  open: boolean;
  onClose: () => void;
}

export default function BackfillMetadataModal({ open, onClose }: Props) {
  const colors = useColors();
  const qc = useQueryClient();
  const originsQuery = useBucketOrigins({ enabled: open });
  const candidates = healRows(originsQuery.data?.buckets ?? []);
  const [search, setSearch] = useState('');
  const visible = searchRows(candidates, search);
  const [selected, setSelected] = useState<string[]>([]);
  const [refreshLastModified, setRefreshLastModified] = useState(false);
  const [starting, setStarting] = useState(false);
  const [messageApi, msgCtx] = message.useMessage();

  // Each opening starts with nothing selected: an explicit opt-in per bucket.
  useEffect(() => {
    if (open) {
      setSelected([]);
      setRefreshLastModified(false);
      setSearch('');
    }
  }, [open]);

  const handleStart = async () => {
    if (selected.length === 0) return;
    setStarting(true);
    try {
      const res = await startBackfillMetadata(selected, refreshLastModified);
      if (res.started.length > 0) {
        messageApi.success(`Started for ${res.started.map((s) => s.bucket).join(', ')}`);
      }
      for (const e of res.errors) messageApi.error(`${e.bucket}: ${e.error}`);
      qc.invalidateQueries({ queryKey: qk.jobs.all() });
      // Only the buckets that failed stay selected: a second Start must not
      // send the started ones again.
      setSelected((cur) => keepFailed(cur, res.errors));
      if (res.errors.length === 0) onClose();
    } catch (e) {
      messageApi.error(plainError(e, 'Could not start the metadata job').text);
    } finally {
      setStarting(false);
    }
  };

  return (
    <GuardedModal
      open={open}
      onCancel={onClose}
      title={
        <span>
          <TagsOutlined style={{ marginRight: 8, color: colors.ACCENT_BLUE }} />
          Heal metadata
        </span>
      }
      footer={[
        <GuardedCancel key="cancel" />,
        <Button key="start" type="primary" loading={starting} disabled={selected.length === 0} onClick={handleStart}>
          Start now ({selected.length} bucket{selected.length === 1 ? '' : 's'})
        </Button>,
      ]}
    >
      {msgCtx}
      <Text type="secondary" style={{ fontSize: 13, display: 'block', marginBottom: 12 }}>
        Objects that were written to the backend without the proxy (before it was installed, or by
        another tool) carry none of DeltaGlider&apos;s metadata, so the proxy cannot show their
        checksum or verify them. A delta reference that was copied without its metadata, or that
        records no size, breaks the downloads of the files stored as deltas against it. This
        one-off job finds both kinds, reads each one once to compute its hashes, and then writes
        only the metadata. The bytes are not uploaded again, and objects with complete metadata are
        skipped. A reference whose bytes do not match the checksum that it records is left as it
        is and listed as a failure. The job also converts a delta that an old toolchain wrote,
        which names its reference only in the metadata name <code>dg-ref-key</code>, to the
        current name <code>dg-ref-path</code>.
      </Text>
      <Alert
        type="warning"
        showIcon
        style={{ marginBottom: 12 }}
        title="While a bucket is being processed"
        description={
          <span style={{ fontSize: 12 }}>
            Reads keep working; <strong>uploads and deletes get a temporary 503</strong> (S3 clients
            retry automatically).
          </span>
        }
      />
      <Checkbox
        checked={refreshLastModified}
        onChange={(e) => setRefreshLastModified(e.target.checked)}
        style={{ marginBottom: 12 }}
      >
        <Text style={{ fontSize: 13 }}>
          Show healed objects as modified now. Leave this off to keep each object&apos;s
          Last-Modified time, so that sync tools and replication do not copy them again.
        </Text>
      </Checkbox>
      {candidates.length === 0 ? (
        <Text type="secondary">No buckets available.</Text>
      ) : (
        <>
          <Input.Search
            allowClear
            aria-label="Search buckets"
            placeholder="Search buckets or backends"
            value={search}
            onChange={(e) => setSearch(e.target.value)}
            style={{ marginBottom: 8 }}
          />
          {visible.length === 0 ? (
            <Text type="secondary">No bucket matches the search.</Text>
          ) : (
            <div style={{ display: 'flex', flexDirection: 'column', gap: 8, maxHeight: 280, overflowY: 'auto' }}>
              {visible.map(({ bucket: b, backend }) => (
                <Checkbox
                  key={b}
                  aria-label={b}
                  checked={selected.includes(b)}
                  onChange={(e) => setSelected((cur) => (e.target.checked ? [...cur, b] : cur.filter((x) => x !== b)))}
                >
                  <CodeChip style={{ fontSize: 13 }}>
                    {b}
                  </CodeChip>{' '}
                  <Text type="secondary" style={{ fontSize: 12 }}>
                    on {backend}
                  </Text>
                </Checkbox>
              ))}
            </div>
          )}
        </>
      )}
    </GuardedModal>
  );
}
