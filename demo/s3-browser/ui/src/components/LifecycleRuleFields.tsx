import { Input, Select, Switch, Typography } from 'antd';
import { Alert } from './Alert';
import type { LifecycleAction, LifecycleRuleConfig } from '../adminApi';
import { LIFECYCLE_RULE_LABELS } from '../fieldLabels';
import BucketPrefixInput from './BucketPrefixInput';
import FormField from './FormField';
import { AdvancedDisclosure, RuleNumberInput } from './ruleEditorFields';
import RuleFilterFields from './RuleFilterFields';
import { LIFECYCLE_AGE_NOTE, ruleFolderPrefix } from '../ruleFilterPreview';
import { missingBuckets, missingBucketsText } from '../ruleBuckets';
import { actionKind } from './lifecyclePayload';
import { ruleGlobError } from './jobs/lifecycleText';
import type { RuleFieldErrors } from './jobs/ruleFieldErrors';
import { SPACE } from './shared-styles';

const { Text } = Typography;

type RetainAction = Extract<LifecycleAction, { type: 'retain-newest' }>;
type TransitionAction = Extract<LifecycleAction, { type: 'transition' | 'archive' }>;


const GRID = (min: number) => ({ display: 'grid', gridTemplateColumns: `repeat(auto-fit, minmax(${min}px, 1fr))`, gap: SPACE.md });

/**
 * Per-rule field editor body for the Lifecycle panel. Passed as the
 * Definition-tab content of the Jobs drawer; the parent owns state.
 *
 * `errors` are the field errors to SHOW now (the parent checks every field
 * with `lifecycleRuleErrors` and shows an error once its field lost focus,
 * or after Review & apply); `onFieldBlur` tells the parent a field lost focus.
 */
export default function RuleEditor({
  rule,
  buckets,
  inputRadius,
  onChange,
  onRename,
  errors = {},
  onFieldBlur = () => {},
}: {
  rule: LifecycleRuleConfig;
  buckets: string[];
  inputRadius: { borderRadius: number };
  onChange: (patch: Partial<LifecycleRuleConfig>) => void;
  onRename: (nextName: string) => void;
  errors?: RuleFieldErrors;
  onFieldBlur?: (field: string) => void;
}) {
  const blur = (field: string) => () => onFieldBlur(field);
  const kind = actionKind(rule.action);
  const transitionAction =
    kind === 'transition' && typeof rule.action === 'object'
      ? (rule.action as TransitionAction)
      : null;
  const retainAction =
    kind === 'retain-newest' && typeof rule.action === 'object'
      ? (rule.action as RetainAction)
      : null;
  const updateTransition = (patch: Partial<TransitionAction>) => {
    const current: TransitionAction = transitionAction || {
      type: 'transition',
      destination: { bucket: '', prefix: 'archive/' },
      delete_source_after_success: false,
    };
    onChange({ action: { ...current, ...patch } });
  };
  const updateRetain = (patch: Partial<RetainAction>) => {
    const current: RetainAction = retainAction || { type: 'retain-newest', count: 2 };
    onChange({ action: { ...current, ...patch } });
  };
  const updateQualify = (patch: { min_size_bytes?: number; min_age?: string }) => {
    const current: RetainAction = retainAction || { type: 'retain-newest', count: 2 };
    updateRetain({ qualify: { ...current.qualify, ...patch } });
  };

  const gone = missingBucketsText(missingBuckets([rule.bucket, transitionAction?.destination.bucket], buckets));
  const includeError = ruleGlobError(rule.name, rule.include_globs);
  const excludeError = ruleGlobError(rule.name, rule.exclude_globs);

  return (
    <div>
      <div style={{ marginTop: SPACE.md, ...GRID(260) }}>
        <FormField
          label={LIFECYCLE_RULE_LABELS.name}
          yamlPath="storage.lifecycle.rules[].name"
          helpText="A name that is unique on this page: letters, digits, dots, dashes and underscores, 64 characters at most."
          error={errors.name}
        >
          <Input
            value={rule.name}
            onChange={(e) => onRename(e.target.value)}
            onBlur={blur('name')}
            style={{ ...inputRadius, fontFamily: 'var(--font-mono)' }}
          />
        </FormField>
        <FormField
          label={LIFECYCLE_RULE_LABELS.enabled}
          yamlPath="storage.lifecycle.rules[].enabled"
          helpText="Per-rule switch. The rule runs only when “Run lifecycle rules on schedule”, at the top of this page, is also on."
        >
          <Switch checked={rule.enabled} onChange={(enabled) => onChange({ enabled })} />
        </FormField>
        <FormField
          label="Scope"
          yamlPath="storage.lifecycle.rules[].bucket"
          helpText="Bucket and optional prefix to scan for expired objects. An empty prefix scans the whole bucket."
          error={errors.bucket}
        >
          <div onBlur={blur('bucket')}>
            <BucketPrefixInput
              what="Scope"
              value={{ bucket: rule.bucket, prefix: rule.prefix }}
              onChange={(scope) => onChange({ bucket: scope.bucket, prefix: scope.prefix })}
              buckets={buckets}
              bucketPlaceholder="prod-artifacts"
              prefixPlaceholder="builds/releases/"
            />
          </div>
          {gone && <Alert type="warning" showIcon title={gone} style={{ marginTop: SPACE.xs }} />}
        </FormField>
        {kind !== 'retain-newest' && (
          <FormField
            label={LIFECYCLE_RULE_LABELS.expire_after}
            yamlPath="storage.lifecycle.rules[].expire_after"
            helpText="Objects whose creation time is older than this age become candidates. The proxy stamps the creation time when it stores an object. For an object that was written without the proxy (a restore, a copy straight to the disk or the backend), it uses the file's modification time instead. A duration such as 12h, 30d or 90d."
            error={errors.expire_after}
          >
            <Input
              onBlur={blur('expire_after')}
              value={rule.expire_after || ''}
              onChange={(e) => onChange({ expire_after: e.target.value })}
              placeholder="30d"
              style={{ ...inputRadius, fontFamily: 'var(--font-mono)' }}
            />
          </FormField>
        )}
        <FormField
          label={LIFECYCLE_RULE_LABELS.action}
          yamlPath="storage.lifecycle.rules[].action"
          helpText="What to do with candidates. Delete removes them. Keep newest N keeps the newest N objects and deletes the rest. Archive / move copies them to another bucket the same way replication does, and can then delete the source after the copy is verified. Request rules do not stop these deletes."
        >
          <Select
            value={kind}
            onChange={(value) => {
              if (value === 'transition') {
                onChange({
                  action: {
                    type: 'transition',
                    destination: { bucket: '', prefix: 'archive/' },
                    delete_source_after_success: false,
                  },
                });
              } else if (value === 'retain-newest') {
                onChange({ action: { type: 'retain-newest', count: 2 } });
              } else {
                onChange({ action: 'delete' });
              }
            }}
            options={[
              { value: 'delete', label: 'Delete', sublabel: 'Expire source objects by age' },
              { value: 'retain-newest', label: 'Keep newest N', sublabel: 'Count-based: keep the latest, delete the rest' },
              { value: 'transition', label: 'Archive / move', sublabel: 'Copy first, optional source delete' },
            ]}
            optionRender={(opt) => (
              <div>
                <div>{opt.data.label}</div>
                {opt.data.sublabel && (
                  <Text type="secondary" style={{ fontSize: 11, display: 'block' }}>{opt.data.sublabel}</Text>
                )}
              </div>
            )}
            style={{ width: '100%', ...inputRadius }}
          />
        </FormField>
      </div>

      {retainAction && (
        <>
          <Alert
            type="info"
            showIcon
            title="Keep the newest N: count-based retention"
            description="The rule ranks objects from the newest to the oldest and keeps the latest N that qualify. It deletes the rest. The qualify filters below decide which objects count: they do not protect an object from deletion. A file that fails a filter is ignored. It does not count toward N and the rule never deletes it. So an empty or half-written file cannot push a real backup out of the keep set."
            style={{ marginTop: SPACE.md }}
          />
          <div style={{ marginTop: SPACE.md, ...GRID(260) }}>
            <FormField
              label="Keep newest"
              yamlPath="storage.lifecycle.rules[].action.count"
              helpText="How many of the newest qualifying objects to keep, from 1 to 100,000. Everything else is deleted."
              error={errors.count}
            >
              <RuleNumberInput
                value={retainAction.count}
                onChange={(count) => updateRetain({ count: count as number })}
                onBlur={blur('count')}
                style={{ width: '100%', ...inputRadius }}
              />
            </FormField>
            <FormField
              label="Ignore objects smaller than"
              yamlPath="storage.lifecycle.rules[].action.qualify.min_size_bytes"
              helpText="Bytes. The rule ignores an object below this original size. It does not keep it and it does not delete it, so an empty or cut file cannot anchor the keep set. Leave it empty for no size filter."
              error={errors.min_size_bytes}
            >
              <RuleNumberInput
                value={retainAction.qualify?.min_size_bytes}
                onChange={(n) => updateQualify({ min_size_bytes: n })}
                onBlur={blur('min_size_bytes')}
                placeholder="0"
                style={{ width: '100%', ...inputRadius }}
                suffix="bytes"
              />
            </FormField>
            <FormField
              label="Ignore objects younger than"
              yamlPath="storage.lifecycle.rules[].action.qualify.min_age"
              helpText="A duration such as 1h. The rule ignores objects younger than this, because they can still be uploading. Leave it empty for no age filter."
              error={errors.min_age}
            >
              <Input
                onBlur={blur('min_age')}
                value={retainAction.qualify?.min_age || ''}
                onChange={(e) => updateQualify({ min_age: e.target.value || undefined })}
                placeholder="1h"
                style={{ ...inputRadius, fontFamily: 'var(--font-mono)' }}
              />
            </FormField>
          </div>
          <AdvancedDisclosure title="Delete-side guard" hint="Never delete objects younger than an age" hasError={!!errors.protect_younger_than}>
            <FormField
              label="Keep objects younger than"
              yamlPath="storage.lifecycle.rules[].action.protect_younger_than"
              helpText="A duration such as 1h. This run does not delete a selected object that is younger than this. The filters above are different: they remove objects from the count. Most rules leave this empty."
              error={errors.protect_younger_than}
            >
              <Input
                onBlur={blur('protect_younger_than')}
                value={retainAction.protect_younger_than || ''}
                onChange={(e) => updateRetain({ protect_younger_than: e.target.value || undefined })}
                placeholder="7d"
                style={{ ...inputRadius, fontFamily: 'var(--font-mono)' }}
              />
            </FormField>
          </AdvancedDisclosure>
        </>
      )}

      {transitionAction && (
        <div style={{ marginTop: SPACE.md, ...GRID(260) }}>
          <FormField
            label="Destination"
            yamlPath="storage.lifecycle.rules[].action.destination"
            helpText="Bucket and prefix that archived objects are copied into."
            error={errors.destination}
          >
            <div onBlur={blur('destination')}>
            <BucketPrefixInput
              what="Destination"
              value={{
                bucket: transitionAction.destination?.bucket || '',
                prefix: transitionAction.destination?.prefix || '',
              }}
              onChange={(destination) => updateTransition({ destination })}
              buckets={buckets}
              bucketPlaceholder="archive-artifacts"
              prefixPlaceholder="archive/releases/"
            />
            </div>
          </FormField>
          <FormField
            label="Delete source after copy"
            yamlPath="storage.lifecycle.rules[].action.delete_source_after_success"
            helpText="Off archives by copying only. On makes it a move: the rule deletes the source, but only after the copy to the destination is verified."
          >
            <Switch
              checked={Boolean(transitionAction.delete_source_after_success)}
              onChange={(checked) => updateTransition({ delete_source_after_success: checked })}
            />
          </FormField>
        </div>
      )}

      <RuleFilterFields
        bucket={rule.bucket}
        prefix={ruleFolderPrefix(rule.prefix)}
        include={rule.include_globs}
        exclude={rule.exclude_globs}
        onChange={onChange}
        yamlBase="storage.lifecycle.rules[]"
        verb="match the filters"
        note={LIFECYCLE_AGE_NOTE}
        excludeHelp="One glob per line. The rule never acts on a matching object. The proxy never acts on its own files below .deltaglider/ and .dg/, whatever the globs say."
        includeError={includeError}
        excludeError={excludeError}
        inputRadius={inputRadius}
      />

      <AdvancedDisclosure title="Batch size" hint="Objects per page of a run" hasError={!!errors.batch_size}>
        <div style={GRID(240)}>
          <FormField
            label={LIFECYCLE_RULE_LABELS.batch_size}
            yamlPath="storage.lifecycle.rules[].batch_size"
            helpText="Objects per listing page and worker batch, from 1 to 10,000. The default is 100."
            error={errors.batch_size}
          >
            <RuleNumberInput
              value={rule.batch_size}
              onChange={(batch_size) => onChange({ batch_size: batch_size as number })}
              onBlur={blur('batch_size')}
              placeholder="100"
              style={{ width: '100%', ...inputRadius }}
            />
          </FormField>
        </div>
      </AdvancedDisclosure>
    </div>
  );
}
