import { useState } from 'react';
import { Button, Progress } from 'antd';
import { message } from '../toast';
import { CopyOutlined, DeleteOutlined, ExportOutlined } from '@ant-design/icons';
import { cancelBulkJob } from '../adminApi';
import { plainError } from '../plainError';
import { type MaintenanceJobView, bulkJobDone, bulkJobText, bulkJobWords } from '../maintenanceStatus';
import { noticeBand } from '../themeVars';

interface Props {
  /** The bucket's running delete, copy and move jobs (the bucket status `bulk`). */
  jobs: MaintenanceJobView[];
  /** The signed-in user's name: the line names who started a job only when it is someone else. */
  me: string | null;
  /** After a cancel request: read the bucket status again. */
  onChanged: () => void;
}

const ICONS: Record<string, typeof DeleteOutlined> = { delete: DeleteOutlined, copy: CopyOutlined, move: ExportOutlined };

/**
 * The bucket's running bulk jobs (delete, copy, move), one line each, with
 * Cancel for the jobs this session may stop (`may_cancel`, decided by the
 * server). A bulk job holds no gate, so the bucket stays writable and the
 * line is calm (blue), not the amber of a job that blocks writes.
 */
export default function BulkJobsBanner({ jobs, me, onChanged }: Props) {
  const [stopping, setStopping] = useState<number | null>(null);
  if (jobs.length === 0) return null;
  const cancel = async (job: MaintenanceJobView) => {
    setStopping(job.id);
    try {
      await cancelBulkJob(job.id);
      onChanged();
    } catch (e) {
      message.error(plainError(e, `Could not cancel the ${bulkJobWords(job.kind).noun} job`).text);
    } finally {
      setStopping(null);
    }
  };
  return (
    <div
      role="status"
      aria-label="Running bulk jobs"
      style={{
        display: 'flex',
        flexDirection: 'column',
        gap: 8,
        padding: '8px 16px',
        ...noticeBand('ACCENT_BLUE'),
      }}
    >
      {jobs.map((job) => {
        const total = job.objects_total ?? 0;
        const done = bulkJobDone(job);
        const words = bulkJobWords(job.kind);
        const Icon = ICONS[job.kind] ?? DeleteOutlined;
        const percent = total > 0 ? Math.min(99, Math.floor((done / total) * 100)) : 0;
        return (
          <div key={job.id} data-bulk-job={job.id} style={{ display: 'flex', alignItems: 'center', gap: 16 }}>
            <Icon aria-hidden style={{ opacity: 0.7 }} />
            <div style={{ flex: 1, minWidth: 0 }}>
              <div style={{ fontSize: 13, fontWeight: 600 }}>{bulkJobText(job, me)}</div>
              <Progress
                aria-label={`${words.Noun} ${job.id} progress`}
                percent={percent}
                status="active"
                showInfo={false}
                size="small"
                style={{ margin: '4px 0 0', maxWidth: 420 }}
              />
            </div>
            {job.may_cancel === true && job.status !== 'cancelling' && (
              <Button
                size="small"
                onClick={() => void cancel(job)}
                loading={stopping === job.id}
                aria-label={`Cancel ${words.noun} ${job.id}`}
              >
                Cancel
              </Button>
            )}
          </div>
        );
      })}
    </div>
  );
}
