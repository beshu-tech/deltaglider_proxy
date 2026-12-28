import {
  ApiOutlined,
  CloudOutlined,
  CloudServerOutlined,
  DashboardOutlined,
  DatabaseOutlined,
  FieldTimeOutlined,
  ExperimentOutlined,
  FileTextOutlined,
  LockOutlined,
  ProfileOutlined,
  SecurityScanOutlined,
  SendOutlined,
  SettingOutlined,
  SwapOutlined,
  SyncOutlined,
  TeamOutlined,
  ThunderboltOutlined,
  UserOutlined,
} from '@ant-design/icons';
import type { ReactNode } from 'react';
import type { SectionName } from '../adminApi';
import { findEntry } from '../adminNavTree';
import { NEW_BACKEND_DIRTY_KEY, PASSWORD_DIRTY_KEY } from '../useDirtyFlag';
import { PAGE_TITLES } from '../fieldLabels';

export interface SidebarEntry {
  /** Path sub-segment: `dashboard`, `access/users`, `jobs`, `system`. */
  path: string;
  /** Plain-English label shown in the nav. */
  label: string;
  /** Icon rendered to the left of the label. */
  icon: ReactNode;
  /** One-sentence explanation — the page TabHeader's single source of truth. */
  description?: string;
  /**
   * Which configuration section this entry's content maps to — the coarse
   * server PUT target (`storage`, `advanced`, …). Diagnostics entries have none.
   */
  section?: SectionName;
  /**
   * Per-leaf dirty-state keys. A leaf may host SEVERAL independent editors
   * (Jobs: replication + lifecycle; System: one per card) — the amber dot
   * lights iff ANY of them is dirty. Leaves without keys (immediate-save
   * CRUD) never light.
   */
  dirtyKeys?: string[];
  /**
   * The ⌘S dispatch key — the `useApplyHandler` registration this leaf's
   * panel owns. Multi-editor leaves register ONE queue handler under this
   * key; absent = ⌘S falls through to the browser.
   */
  applyKey?: string;
  /** Child entries rendered below as a sub-nav. */
  children?: SidebarEntry[];
}

/**
 * The 5-group / 17-leaf IA — merged from 8 to drop single/double-leaf header
 * tax (see docs/plan/admin-ui-taxonomy.md): Observability (overview +
 * diagnostics + logs), Access, Storage (incl. Jobs), Integrations, System.
 * No parent/overview pages: every entry is a destination. Leaf paths are
 * unchanged across the merge, so routing/remap are untouched.
 */
export const ADMIN_IA: Array<{ group: string; entries: SidebarEntry[] }> = [
  {
    group: 'Observability',
    entries: [
      {
        path: 'dashboard',
        label: 'Dashboard',
        icon: <DashboardOutlined />,
        description: 'Health, metrics, and savings at a glance.',
      },
      {
        path: 'diagnostics/trace',
        label: 'Request rule tester',
        icon: <ExperimentOutlined />,
        description:
          'Send a sample request through the request rules and see which rule decides it.',
      },
      {
        path: 'diagnostics/delta-efficiency',
        label: 'Compression health',
        icon: <ThunderboltOutlined />,
        description: 'Find folders where delta compression works poorly.',
      },
      {
        path: 'diagnostics/audit',
        label: 'Audit log',
        icon: <FileTextOutlined />,
        description: 'Recent sign-ins and changes made through this proxy instance.',
      },
      {
        path: 'diagnostics/logs',
        label: 'System logs',
        icon: <ProfileOutlined />,
        description: 'Recent log lines of this proxy instance, with filters and a live view.',
      },
    ],
  },
  {
    group: 'Access',
    entries: [
      {
        path: 'access/credentials',
        label: PAGE_TITLES.credentials,
        icon: <LockOutlined />,
        section: 'access',
        dirtyKeys: ['access/credentials', PASSWORD_DIRTY_KEY],
        applyKey: 'access/credentials',
        description: 'IAM mode, authentication mode, bootstrap credentials, admin password.',
      },
      {
        path: 'access/users',
        label: 'Users',
        icon: <UserOutlined />,
        section: 'access',
        dirtyKeys: ['access/users'],
        description: 'IAM users and their S3 permissions.',
      },
      {
        path: 'access/groups',
        label: 'Groups',
        icon: <TeamOutlined />,
        section: 'access',
        dirtyKeys: ['access/groups'],
        description: 'Shared permission policies for sets of users.',
      },
      {
        path: 'access/external-auth',
        label: 'External authentication',
        icon: <ApiOutlined />,
        section: 'access',
        dirtyKeys: ['access/external-auth/providers', 'access/external-auth/mapping-rules'],
        description: 'OAuth/OIDC providers and group mapping for SSO.',
      },
      {
        path: 'access/admission',
        label: PAGE_TITLES.admission,
        icon: <SecurityScanOutlined />,
        section: 'admission',
        dirtyKeys: ['admission'],
        applyKey: 'admission',
        description: 'Allow, deny, or reject requests before authentication. The first matching rule wins.',
      },
      {
        path: 'access/sessions',
        label: 'Sessions',
        icon: <LockOutlined />,
        section: 'access',
        description: 'Live admin sessions. Force-logout a stolen cookie or all sessions of a key.',
      },
    ],
  },
  {
    group: 'Storage',
    entries: [
      {
        path: 'storage/backends',
        label: 'Backends',
        icon: <DatabaseOutlined />,
        section: 'storage',
        dirtyKeys: ['storage/backends', NEW_BACKEND_DIRTY_KEY],
        applyKey: 'storage/backends',
        description: 'Storage backends, connection tests, encryption at rest.',
      },
      {
        path: 'storage/buckets',
        label: PAGE_TITLES.buckets,
        icon: <CloudOutlined />,
        section: 'storage',
        dirtyKeys: ['storage/buckets'],
        applyKey: 'storage/buckets',
        description: 'Per-bucket settings: routing, public access, quotas, compression.',
      },
      {
        path: 'storage/replication',
        label: PAGE_TITLES.replication,
        icon: <SwapOutlined />,
        section: 'storage',
        dirtyKeys: ['storage/replication'],
        applyKey: 'storage/replication',
        description: 'Rules that copy a bucket, or a folder of it, to another bucket: on events and on a schedule.',
      },
      {
        path: 'storage/lifecycle',
        label: PAGE_TITLES.lifecycle,
        icon: <FieldTimeOutlined />,
        section: 'storage',
        dirtyKeys: ['storage/lifecycle'],
        applyKey: 'storage/lifecycle',
        description: 'Rules that expire or archive objects by age, on a schedule.',
      },
      {
        path: 'jobs',
        label: 'Jobs',
        icon: <SyncOutlined />,
        description:
          'Every run, live and past: replication and lifecycle runs, bulk deletes, re-encryptions, migrations, metadata heals.',
      },
    ],
  },
  {
    group: 'Integrations',
    entries: [
      {
        path: 'integrations/event-delivery',
        label: PAGE_TITLES.delivery,
        icon: <SendOutlined />,
        section: 'advanced',
        dirtyKeys: ['integrations/event-delivery'],
        applyKey: 'integrations/event-delivery',
        description: 'Send object events to webhooks and Slack.',
      },
      {
        path: 'integrations/event-outbox',
        label: 'Event log',
        icon: <CloudServerOutlined />,
        description: 'The durable queue behind event delivery: delivered, retrying, failed.',
      },
    ],
  },
  {
    group: 'System',
    entries: [
      {
        path: 'system',
        label: PAGE_TITLES.system,
        icon: <SettingOutlined />,
        section: 'advanced',
        dirtyKeys: ['system/limits', 'system/listener', 'system/caches', 'system/logging', 'system/sync'],
        description: 'Listener and TLS, caches and limits, logging, config DB sync and backup.',
      },
    ],
  },
];

/**
 * Header metadata for an admin page, derived from the matching ADMIN_IA
 * entry. Single source of truth — the sidebar label doubles as the page
 * title. Returns undefined for
 * paths with no entry (the setup wizard).
 */
export function headerForPath(path: string):
  | { icon: ReactNode; title: string; description: string }
  | undefined {
  const entry = findEntry(ADMIN_IA, path);
  if (!entry || entry.description === undefined) return undefined;
  return {
    icon: entry.icon,
    title: entry.label,
    description: entry.description,
  };
}
