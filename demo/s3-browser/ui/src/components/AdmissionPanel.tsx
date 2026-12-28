/**
 * AdmissionPanel — top-level editor for the `admission` section.
 *
 * Wave 4 of the admin UI revamp plan, §7.1. Composes:
 *
 *   * `AdmissionBlockList`    — drag-reorderable list of operator
 *                                blocks; `@dnd-kit` reorder.
 *   * `AdmissionBlockEditorModal` — form for creating / editing a
 *                                single block.
 *   * `SynthesizedBlocksPreview`  — read-only list of the blocks
 *                                synthesised from
 *                                `storage.buckets[*].public_prefixes`.
 *   * `ApplyDialog`           — plan -> diff -> apply confirmation
 *                                before the section PUT.
 *
 * Flow:
 *
 *   1. Fetch `section/admission` (blocks[]) and `config` (for
 *      bucket_policies -> synthesised preview) in parallel.
 *   2. `useDirtySection('admission', blocks)` tracks unsaved edits.
 *      Add/edit/delete/reorder all mutate this local state only.
 *   3. Apply: call `validateSection` for the diff + warnings, show
 *      `ApplyDialog`, on confirm call `putSection`.
 *   4. Discard: revert the dirty state to the last-applied snapshot.
 */
import { useState } from 'react';
import type { MergeSpec, Rec } from '../draftMerge';
import { Button, Typography } from 'antd';
import { PlusOutlined, SafetyOutlined } from '@ant-design/icons';
import type { AdmissionBlock } from '../adminApi';
import { useAdminConfig } from '../queries/config';
import { useColors } from '../ThemeContext';
import { useSectionEditor } from '../useSectionEditor';
import { contentColumn, CONTENT_FORM, CARD_GAP, SPACE } from './shared-styles';
import PageActions from './PageActions';
import { EmptyState, ErrorState, LoadingState } from './StatePlaceholders';
import AdmissionBlockList from './AdmissionBlockList';
import ListFilter from './ListFilter';
import { filterRequestRules } from '../listFilters';
import AdmissionBlockEditorModal from './AdmissionBlockEditorModal';
import SynthesizedBlocksPreview from './SynthesizedBlocksPreview';
import ApplyDialog from './ApplyDialog';
import StickyDirtyBar from './StickyDirtyBar';

const { Text } = Typography;

interface Props {
  onSessionExpired?: () => void;
  /** Navigate callback; used by the synthesised preview's
   *  "Edit in Storage" link to jump to the bucket editor. */
  onNavigateToBucket: (bucket: string) => void;
}

interface AdmissionSectionBody {
  blocks: AdmissionBlock[];
}

/** First match wins: the ordered set of blocks is one leaf, and the fields of a block merge. */
const ADMISSION_MERGE: MergeSpec<AdmissionBlock[]> = {
  split: (blocks) => ({ list: blocks as unknown as Rec[] }),
  join: (_mine, parts) => (parts.list ?? []) as unknown as AdmissionBlock[],
  orderIsLeaf: true,
  listLabel: 'the request rules',
  recordLabel: (_key, rec) => `Request rule ${typeof rec?.name === 'string' ? rec.name : ''}`,
  fieldLabel: (f) => ({ name: 'Name', match: 'Match', action: 'Action' })[f] ?? f,
};

export default function AdmissionPanel({
  onSessionExpired,
  onNavigateToBucket,
}: Props) {
  const { BORDER } = useColors();

  // Bucket-policies for the synthesised-blocks preview come from the
  // cached config query (shared, invalidated by config mutations).
  const { data: config } = useAdminConfig({ onSessionExpired });

  // The shared editor handles the admission section (blocks[]).
  // Local state is `AdmissionBlock[]`; wire shape is
  // `{ blocks: AdmissionBlock[] }` — converted via pick/toPayload.
  const {
    value: blocks,
    setValue: setBlocks,
    discard,
    isDirty,
    loading,
    loadError,
    refresh,
    applyOpen,
    applyResponse,
    applying,
    runApply,
    cancelApply,
    confirmApply,
    conflictProps,
  } = useSectionEditor<AdmissionSectionBody, AdmissionBlock[]>({
    section: 'admission',
    initial: [],
    onSessionExpired,
    pick: (body) => body?.blocks ?? [],
    toPayload: (v) => ({ blocks: v }),
    noun: 'request rules',
    merge: ADMISSION_MERGE,
  });

  // Modal state. The list passes us array indices, but indices go
  // stale the instant an earlier insert/delete shifts the array (e.g.
  // the operator opens Edit on row 2, then a queued mutation removes
  // row 0 — index 2 now points at a different block). `AdmissionBlock.name`
  // is unique (server-enforced) and is already the stable identity used
  // for @dnd-kit + React keys throughout AdmissionBlockList, so we key
  // editor state by name, not index. `ADD_SENTINEL` (rather than null)
  // distinguishes "Add modal open" from "no modal".
  const ADD_SENTINEL = '';
  const [editingName, setEditingName] = useState<string | null>(null);
  const [editingBlock, setEditingBlock] = useState<AdmissionBlock | null>(null);
  const [ruleFilter, setRuleFilter] = useState('');
  const shownBlocks = filterRequestRules(blocks, ruleFilter);

  const openAdd = () => {
    setEditingName(ADD_SENTINEL);
    setEditingBlock(null);
  };
  const openEdit = (i: number) => {
    const block = blocks[i];
    if (!block) return;
    setEditingName(block.name);
    setEditingBlock(block);
  };
  const closeEditor = () => {
    setEditingName(null);
    setEditingBlock(null);
  };

  const handleSave = (updated: AdmissionBlock) => {
    if (editingName === null) return;
    // A saved rule that the filter hides would look lost.
    setRuleFilter('');
    if (editingName === ADD_SENTINEL) {
      // Add
      setBlocks([...blocks, updated]);
    } else {
      // Edit: replace the block whose name we opened. Resolving by name
      // (not a captured index) means an intervening reorder/delete can't
      // make us overwrite the wrong row. If the row vanished meanwhile,
      // map() is a no-op and the stale edit is silently dropped.
      setBlocks(blocks.map((b) => (b.name === editingName ? updated : b)));
    }
    closeEditor();
  };

  // The row's "⋯" menu confirms before this runs. Removal is keyed by name,
  // so it can never drop the wrong rule after a reorder.
  const handleDelete = (i: number) => {
    const name = blocks[i]?.name;
    if (name !== undefined) setBlocks(blocks.filter((b) => b.name !== name));
  };

  const otherNames = blocks
    .filter((b) => b.name !== editingName)
    .map((b) => b.name);

  if (loadError) {
    return <ErrorState error={loadError} what="the request rules" onRetry={() => void refresh()} />;
  }

  return (
    <div
      style={{
        ...contentColumn(CONTENT_FORM),
        display: 'flex',
        flexDirection: 'column',
        gap: CARD_GAP,
      }}
    >
      {/* D36: the page's create action is the header primary. */}
      <PageActions>
        <Button type="primary" icon={<PlusOutlined />} onClick={openAdd} disabled={loading}>
          New rule
        </Button>
      </PageActions>
      {/* Operator-authored blocks */}
      <section>
        <header
          style={{
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'space-between',
            paddingBottom: SPACE.xs,
            marginBottom: SPACE.sm,
            borderBottom: `1px solid ${BORDER}`,
          }}
        >
          <div>
            <h3 style={{ margin: 0, fontFamily: 'var(--font-ui)' }}>
              Your rules
            </h3>
            <Text type="secondary" style={{ fontSize: 12 }}>
              Drag to reorder. Your rules are checked before the
              public-access rules below. They apply on this proxy only: each
              instance has its own rules.
            </Text>
          </div>
        </header>
        {loading ? (
          <LoadingState variant="list" rows={3} label="Loading the request rules" />
        ) : blocks.length === 0 ? (
          <EmptyState
            compact
            icon={<SafetyOutlined />}
            title="No request rules yet"
            hint="Every request goes on to the public-access rules and then to sign-in. Click New rule at the top right to allow, deny or reject requests before that."
          />
        ) : (
          <>
            <ListFilter label="Filter rules" value={ruleFilter} onChange={setRuleFilter} style={{ marginBottom: 12 }} />
            {shownBlocks.length === 0 ? (
              <EmptyState compact icon={<SafetyOutlined />} title={`No rule matches “${ruleFilter.trim()}”`} hint="Clear the filter to see every rule." />
            ) : (
          <AdmissionBlockList
            blocks={blocks}
            shown={shownBlocks}
            onReorder={setBlocks}
            onEdit={openEdit}
            onDelete={handleDelete}
          />
            )}
          </>
        )}
      </section>

      {/* Synthesised blocks preview */}
      <section>
        <header
          style={{
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'space-between',
            paddingBottom: SPACE.xs,
            marginBottom: SPACE.sm,
            borderBottom: `1px solid ${BORDER}`,
          }}
        >
          <div>
            <h3 style={{ margin: 0, fontFamily: 'var(--font-ui)' }}>
              Public-access rules
            </h3>
            <Text type="secondary" style={{ fontSize: 12 }}>
              Created from the public access setting of each bucket, and
              checked after your rules. Change them in the bucket settings.
            </Text>
          </div>
        </header>
        {config && (
          <SynthesizedBlocksPreview
            bucketPolicies={config.bucket_policies}
            onEditInStorage={onNavigateToBucket}
          />
        )}
      </section>

      {/* Editor modal */}
      <AdmissionBlockEditorModal
        open={editingName !== null}
        initial={editingBlock}
        otherNames={otherNames}
        onCancel={closeEditor}
        onSave={handleSave}
      />

      <StickyDirtyBar
        visible={isDirty}
        applying={applying}
        onDiscard={discard}
        onApply={runApply}
        floating
      />

      {/* Apply confirmation dialog */}
      <ApplyDialog
        open={applyOpen}
        section="admission"
        response={applyResponse}
        onApply={confirmApply}
        onCancel={cancelApply}
        loading={applying}
        {...conflictProps}
      />
    </div>
  );
}
