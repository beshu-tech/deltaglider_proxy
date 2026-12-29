/**
 * AdmissionBlockEditorModal — the form surface for creating and
 * editing a single operator-authored admission block (§7.1 of the
 * admin UI revamp plan).
 *
 * ## Design
 *
 *   * Name field up top with inline Zod validation matching the
 *     server's rules (reserved `public-prefix:` prefix blocked with
 *     a link to the Storage tab instead).
 *   * All match conditions in ONE card (methods, source IPs, bucket, key
 *     pattern, signed/anonymous). Source IPs is ONE text field (one IP or
 *     CIDR per line) that maps onto `source_ip_list` via `sourceIpMatch`.
 *   * Action radio group at the bottom with a conditional Reject
 *     sub-form (status + optional message). One line of plain help
 *     under the radios says what the chosen action does (UX harvest
 *     D18, D52: a static explanation is not a yellow warning box).
 *
 * ## Validation
 *
 * react-hook-form + Zod via `admissionBlockSchema`. Submit is
 * blocked on any error. The parent owns persistence (calls
 * `putSection('admission', { blocks: [...] })` through the section
 * API).
 */
import { ACTION_HELP, MESSAGE_HELP, SOURCE_IPS_HELP } from './admissionTexts';
import { useEffect, useMemo, useState } from 'react';
import { useForm, useController, Controller } from 'react-hook-form';
import { zodResolver } from '@hookform/resolvers/zod';
import { Input, Checkbox, Radio, Button, Space, Typography } from 'antd';
import { GuardedModal, GuardedCancel } from './GuardedModal';
import type { AdmissionBlock } from '../adminApi';
import {
  actionKind,
  admissionBlockSchema,
  METHODS,
  REFUSES_EVERY_REQUEST,
  refusesWithoutCondition,
  type AdmissionBlockForm,
} from '../schemas/admissionSchema';
import { useColors } from '../ThemeContext';
import FormField from './FormField';
import { sourceIpMatch, sourceIpProblem, sourceIpText } from '../sourceIpField';
import { v, useFieldValidation } from '../validation';
import { SPACE } from './shared-styles';
import { ADMISSION_LABELS } from '../fieldLabels';

/** Tighter field rhythm than FormField's page default: keeps the modal short. */
const FIELD_GAP: React.CSSProperties = { marginBottom: SPACE.md };
const TWO_COLUMNS: React.CSSProperties = {
  display: 'grid',
  gridTemplateColumns: 'repeat(auto-fit, minmax(220px, 1fr))',
  columnGap: SPACE.md,
};

const { Text } = Typography;

interface Props {
  open: boolean;
  /** When editing, the existing block. When creating, `null`. */
  initial: AdmissionBlock | null;
  /**
   * Other blocks in the list, for duplicate-name validation. Passed
   * by reference so the modal can check names client-side without
   * the parent needing to pre-compute a set.
   */
  otherNames: string[];
  onCancel: () => void;
  onSave: (block: AdmissionBlock) => void;
}

/** Default empty-block form state. */
const EMPTY: AdmissionBlockForm = {
  name: '',
  match: {},
  action: 'deny',
};

export default function AdmissionBlockEditorModal({
  open,
  initial,
  otherNames,
  onCancel,
  onSave,
}: Props) {
  const { BORDER, BG_CARD, TEXT_MUTED, TEXT_PRIMARY } = useColors();
  const defaults = useMemo<AdmissionBlockForm>(() => {
    if (!initial) return EMPTY;
    return {
      name: initial.name,
      match: {
        method: initial.match.method as AdmissionBlockForm['match']['method'],
        source_ip_list: initial.match.source_ip_list,
        bucket: initial.match.bucket,
        path_glob: initial.match.path_glob,
        authenticated: initial.match.authenticated,
      },
      action: initial.action as AdmissionBlockForm['action'],
    };
  }, [initial]);

  const {
    control,
    handleSubmit,
    watch,
    setValue,
    setError,
    reset,
    formState: { errors, isSubmitting },
  } = useForm<AdmissionBlockForm>({
    resolver: zodResolver(admissionBlockSchema),
    defaultValues: defaults,
    mode: 'onChange',
  });

  const { field: nameField } = useController({ control, name: 'name' });

  // Re-seed when the modal reopens with a different initial block.
  useEffect(() => {
    if (open) reset(defaults);
  }, [open, defaults, reset]);

  // Watch the action to render the conditional Reject sub-form.
  const currentAction = watch('action');
  const kind = actionKind(currentAction);

  // The Source IPs text field. Seeded from the rule on open; its text is the
  // truth for the textarea (so a half-typed line is not reformatted), and
  // every change writes the derived source_ip_list key.
  const originalIps = useMemo(
    () => ({ source_ip_list: defaults.match.source_ip_list }),
    [defaults]
  );
  const [ipText, setIpText] = useState(() => sourceIpText(originalIps));
  useEffect(() => {
    if (open) setIpText(sourceIpText(originalIps));
  }, [open, originalIps]);
  // Checked here, not only by the schema: a bad entry inside the list is an
  // array-element error with no message of its own, which blocked Save
  // without saying why.
  const ipProblem = sourceIpProblem(ipText);

  // The Reject status is a text field checked on blur (D9: an InputNumber
  // clamped 99 to 400 without a word). An invalid text keeps the last valid status.
  const fields = useFieldValidation();
  const rejectAction = typeof currentAction === 'string' ? null : currentAction;
  const statusField = fields.number(
    'status',
    rejectAction?.status,
    (n) => {
      if (rejectAction) setValue('action', { ...rejectAction, status: n ?? 503 });
    },
    v.all(v.required('a status code'), v.integer({ min: 400, max: 599 })),
  );

  // The conditions and action that a save refused for having no condition: the text shows until one changes.
  const conditionKey = JSON.stringify([watch('match'), currentAction]);
  const [refusedKey, setRefusedKey] = useState<string | null>(null);
  const noCondition = refusedKey === conditionKey;

  const onSubmit = (data: AdmissionBlockForm) => {
    if (ipProblem) return;
    if (kind === 'reject' && !fields.submit()) return;
    // Duplicate-name check (case-insensitive, excluding the block
    // we're currently editing). Surface as an RHF field error so
    // the operator sees it inline under the Name input rather than
    // as an intrusive native dialog.
    const others = otherNames
      .filter((n) => !initial || n !== initial.name)
      .map((n) => n.toLowerCase());
    if (others.includes(data.name.toLowerCase())) {
      setError('name', {
        type: 'manual',
        message: `A rule named "${data.name}" already exists.`,
      });
      return;
    }
    // Strip empty-array / empty-string / undefined fields from `match`
    // so the serialised YAML stays compact. The server tolerates
    // both shapes; the operator wouldn't want `method: []` in the
    // YAML when they meant "any method".
    const compact: AdmissionBlock['match'] = {};
    const m = data.match;
    if (m.method && m.method.length > 0) compact.method = m.method;
    if (m.source_ip_list && m.source_ip_list.length > 0)
      compact.source_ip_list = m.source_ip_list;
    if (m.bucket && m.bucket.trim()) compact.bucket = m.bucket.trim();
    if (m.path_glob && m.path_glob.trim())
      compact.path_glob = m.path_glob.trim();
    if (m.authenticated !== undefined)
      compact.authenticated = m.authenticated;

    // A rule that already refuses every request stays editable: its owner chose that.
    const heldRefusesAll = initial ? refusesWithoutCondition(initial.match, initial.action) : false;
    if (!heldRefusesAll && refusesWithoutCondition(compact, data.action)) {
      setRefusedKey(conditionKey);
      return;
    }
    onSave({ name: data.name, match: compact, action: data.action });
  };

  const cardStyle: React.CSSProperties = {
    border: `1px solid ${BORDER}`,
    borderRadius: 8,
    padding: SPACE.sm,
    marginBottom: SPACE.sm,
    background: BG_CARD,
  };
  // D67: a sentence-case group heading, not a letter-spaced eyebrow.
  const cardLabel: React.CSSProperties = {
    color: TEXT_PRIMARY,
    fontSize: 14,
    fontWeight: 600,
    marginBottom: SPACE.xs,
    fontFamily: 'var(--font-ui)',
  };

  return (
    <GuardedModal
      open={open}
      onCancel={onCancel}
      title={initial ? `Edit request rule: ${initial.name}` : 'Add request rule'}
      width={720}
      destroyOnHidden
      footer={
        <Space>
          <GuardedCancel />
          <Button
            type="primary"
            onClick={handleSubmit(onSubmit)}
            loading={isSubmitting}
          >
            {initial ? 'Save' : 'Add rule'}
          </Button>
        </Space>
      }
    >
      {/* Name */}
      <FormField
        label="Name"
        yamlPath="admission.blocks[].name"
        helpText="A unique name. Letters, digits, and the characters _ : . - only."
        error={errors.name?.message}
        style={FIELD_GAP}
      >
        {/* The Input is FormField's direct child, so it gets the label, the
            error's aria-describedby, aria-invalid and the red border. */}
        <Input
          placeholder="For example deny-known-bad-ips"
          value={nameField.value ?? ''}
          onChange={(e) => nameField.onChange(e.target.value)}
          onBlur={nameField.onBlur}
          ref={nameField.ref}
        />
      </FormField>

      {/* Match: every condition in one card. Empty = matches everything. */}
      <div style={cardStyle}>
        <div style={cardLabel}>When a request matches</div>
        <div style={{ color: TEXT_MUTED, fontSize: 13, marginTop: -SPACE.xxs, marginBottom: SPACE.sm }}>
          An empty condition matches any value.
        </div>
        {noCondition && (
          <Text type="danger" role="alert" style={{ display: 'block', fontSize: 13, marginBottom: SPACE.sm }}>
            {REFUSES_EVERY_REQUEST}
          </Text>
        )}
        <FormField label="HTTP methods" yamlPath="match.method" style={FIELD_GAP}>
          <Controller
            control={control}
            name="match.method"
            render={({ field }) => (
              <Checkbox.Group
                options={METHODS.map((m) => ({ label: m, value: m }))}
                value={field.value as string[] | undefined}
                onChange={(v) =>
                  field.onChange((v as string[]) as AdmissionBlockForm['match']['method'])
                }
              />
            )}
          />
        </FormField>

        {/* ONE field for source addresses: a single IP or many IPs/networks,
            one per line. sourceIpMatch() writes source_ip_list. */}
        <FormField
          label="Source IPs"
          yamlPath="match.source_ip_list"
          helpText={SOURCE_IPS_HELP}
          style={FIELD_GAP}
        >
          <Input.TextArea
            aria-label="Source IPs"
            rows={2}
            autoSize={{ minRows: 2, maxRows: 8 }}
            placeholder={'203.0.113.5\n198.51.100.0/24'}
            value={ipText}
            onChange={(e) => {
              setIpText(e.target.value);
              const m = sourceIpMatch(e.target.value);
              setValue('match.source_ip_list', m.source_ip_list, { shouldValidate: true });
            }}
            style={{ fontFamily: 'var(--font-mono)', fontSize: 13 }}
          />
          {(() => {
            const msg =
              ipProblem ??
              errors.match?.source_ip_list?.message ??
              (errors.match?.source_ip_list ? 'Check the source IPs: one entry is not valid.' : null);
            return msg ? (
              <Text type="danger" role="alert" style={{ fontSize: 12 }}>
                {msg}
              </Text>
            ) : null;
          })()}
        </FormField>

        <div style={TWO_COLUMNS}>
          <FormField label="Bucket" yamlPath="match.bucket" controlId="admission-match-bucket" style={FIELD_GAP}>
            <Controller
              control={control}
              name="match.bucket"
              render={({ field }) => (
                <Input
                  id="admission-match-bucket"
                  placeholder="any bucket"
                  value={field.value ?? ''}
                  onChange={(e) => field.onChange(e.target.value || undefined)}
                  onBlur={field.onBlur}
                  ref={field.ref}
                />
              )}
            />
          </FormField>
          <FormField
            label="Object key pattern"
            yamlPath="match.path_glob"
            controlId="admission-match-path-glob"
            examples={['*.zip', 'builds/**']}
            onExampleClick={(v) => setValue('match.path_glob', String(v))}
            style={FIELD_GAP}
          >
            <Controller
              control={control}
              name="match.path_glob"
              render={({ field }) => (
                <Input
                  id="admission-match-path-glob"
                  placeholder="any key"
                  value={field.value ?? ''}
                  onChange={(e) => field.onChange(e.target.value || undefined)}
                  onBlur={field.onBlur}
                  ref={field.ref}
                />
              )}
            />
          </FormField>
        </div>

        <FormField label="Signed request" yamlPath="match.authenticated" error={errors.match?.authenticated?.message} style={{ marginBottom: 0 }}>
          <Controller
            control={control}
            name="match.authenticated"
            render={({ field }) => (
              <Radio.Group
                aria-label="Signed request"
                value={
                  field.value === undefined ? 'any' : field.value ? 'yes' : 'no'
                }
                onChange={(e) => {
                  const v = e.target.value;
                  field.onChange(
                    v === 'any' ? undefined : v === 'yes' ? true : false
                  );
                }}
              >
                <Radio value="any">Either</Radio>
                <Radio value="yes">Signed only</Radio>
                <Radio value="no">Anonymous only</Radio>
              </Radio.Group>
            )}
          />
        </FormField>
      </div>

      {/* Action */}
      <div style={cardStyle}>
        <div style={cardLabel}>Then</div>
        <Controller
          control={control}
          name="action"
          render={({ field }) => (
            <Radio.Group
              aria-label={ADMISSION_LABELS.action}
              value={kind}
              onChange={(e) => {
                const v = e.target.value;
                if (v === 'reject') {
                  field.onChange({ type: 'reject', status: 503, message: '' });
                } else {
                  field.onChange(v);
                }
              }}
            >
              <Radio value="allow-anonymous">Allow without credentials</Radio>
              <Radio value="deny">Deny (403)</Radio>
              <Radio value="reject">Reject with a custom status</Radio>
              <Radio value="continue">Continue to authentication</Radio>
            </Radio.Group>
          )}
        />
        {ACTION_HELP[kind] && (
          <div data-testid="admission-action-help" style={{ color: TEXT_MUTED, fontSize: 13, marginTop: SPACE.xs }}>
            {ACTION_HELP[kind]}
          </div>
        )}
        {kind === 'reject' && typeof currentAction !== 'string' && (
          <div style={{ marginTop: SPACE.sm }}>
            <FormField
              label="Status code"
              yamlPath="action.status"
              helpText="A 4xx or 5xx status code."
              error={statusField.error}
              examples={[503, 429, 401]}
              onExampleClick={(v) =>
                setValue('action', {
                  ...(currentAction as { type: 'reject'; status: number; message?: string }),
                  status: Number(v),
                })
              }
            >
              <Input {...statusField.inputProps} style={{ width: 120 }} />
            </FormField>
            <FormField
              label="Response message"
              yamlPath="action.message"
              helpText={MESSAGE_HELP}
            >
              <Input
                value={currentAction.message}
                onChange={(e) =>
                  setValue('action', {
                    ...(currentAction as { type: 'reject'; status: number; message?: string }),
                    message: e.target.value,
                  })
                }
                placeholder="Maintenance in progress. Try again later."
              />
            </FormField>
          </div>
        )}
      </div>
    </GuardedModal>
  );
}

