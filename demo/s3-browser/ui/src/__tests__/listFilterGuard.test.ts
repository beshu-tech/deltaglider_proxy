// R17-F: a list that can pass about 50 rows has the one shared filter of its interface.
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';

const read = (rel: string) => readFileSync(join(__dirname, '..', rel), 'utf8');

/** New interface: the list pages with a filter (FilterField of ListParts). */
const NEXT_LISTS = ['BucketsPage', 'UsersPage', 'GroupsPage', 'SessionsPage', 'AuditLogPage', 'EventLogPage', 'RulesPage', 'ExternalAuthPage', 'AdmissionPage', 'DeliveryPage'];
/** Classic: the panels with a filter (ListFilter; the master-detail panels use it through MasterDetailPanel). */
const CLASSIC_LISTS = ['jobs/RulesPanel', 'BucketsPanel', 'SessionsPanel', 'AuditLogPanel', 'EventOutboxPanel', 'MasterDetailPanel', 'AuthenticationPanel', 'AdmissionPanel', 'WebhookDeliveryPanel'];
/** Pages of the new interface with a table that is not an admin list: the object browser and its search. */
const NOT_ADMIN_LISTS = new Set(['ObjectsPage', 'SearchPanel']);

test.each(NEXT_LISTS)('next/%s uses the shared FilterField', (page) => {
  expect(read(`next/${page}.tsx`)).toContain('<FilterField');
});

test.each(CLASSIC_LISTS)('classic %s uses the shared ListFilter', (panel) => {
  expect(read(`components/${panel}.tsx`)).toContain('<ListFilter');
});

test('no next page renders a table without a filter', () => {
  const dir = join(__dirname, '..', 'next');
  const names = readdirSync(dir).filter((f) => f.endsWith('.tsx'));
  const bare = names.filter((f) => !NOT_ADMIN_LISTS.has(f.replace('.tsx', '')) && read(`next/${f}`).includes('<DataTable') && !read(`next/${f}`).includes('<FilterField'));
  expect(bare).toEqual([]);
});

test('the classic list panels have no search input of their own', () => {
  const own = CLASSIC_LISTS.filter((p) => p !== 'AuthenticationPanel' && read(`components/${p}.tsx`).includes('SearchOutlined'));
  expect(own).toEqual([]);
});
