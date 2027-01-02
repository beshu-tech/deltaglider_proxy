import { useId } from 'react';
import { Typography, Input, Select } from 'antd';
import { DeleteOutlined } from '@ant-design/icons';
import type { AuthProvider, MappingRule, IamGroup } from '../adminApi';
import { useColors } from '../ThemeContext';
import RowActionsMenu from './RowActionsMenu';
import { sentenceText } from '../next/errorText';
import { deleteRuleText, MAX_EMAIL_REGEX_CHARS } from '../next/externalAuthView';

const { Text } = Typography;

interface MappingRuleRowProps {
  rule: MappingRule;
  providers: AuthProvider[];
  groups: IamGroup[];
  colors: ReturnType<typeof useColors>;
  onUpdate: (req: Record<string, unknown>) => void;
  /** Runs after the row's menu confirms; handles its own errors. */
  onDelete: () => void | Promise<void>;
  /** Why the proxy refused the pattern; it stands at the field. */
  error?: string;
  /** Locks all inputs while a Save rules round-trip is in flight, so a
   *  concurrent edit can't be lost when the list resyncs afterwards. */
  disabled?: boolean;
}

const MATCH_TYPES = [
  { value: 'email_glob', label: 'Email pattern' },
  { value: 'email_domain', label: 'Email domain' },
  { value: 'email_exact', label: 'Email exact' },
  { value: 'email_regex', label: 'Email regex' },
  { value: 'claim_value', label: 'Claim value' },
];

export default function MappingRuleRow({ rule, providers, groups, colors, onUpdate, onDelete, disabled, error }: MappingRuleRowProps) {
  const errorId = useId();
  const groupName = rule.group_id === 0 ? 'no group' : (groups.find((g) => g.id === rule.group_id)?.name ?? `group #${rule.group_id}`);
  const what = rule.match_value ? `"${rule.match_value}" → ${groupName}` : `→ ${groupName}`;
  return (
    <div style={{
      display: 'flex', alignItems: 'center', gap: 8, padding: '8px 12px',
      background: colors.BG_CARD, border: `1px solid ${colors.BORDER}`, borderRadius: 6,
      flexWrap: 'wrap',
    }}>
      <Text style={{ fontSize: 12, color: colors.TEXT_MUTED, whiteSpace: 'nowrap' }}>When</Text>
      <Select
        aria-label="Match type"
        size="small"
        disabled={disabled}
        value={rule.match_type}
        onChange={v => onUpdate({ match_type: v })}
        options={MATCH_TYPES.map(t => ({ value: t.value, label: t.label }))}
        style={{ width: 140 }}
      />
      {rule.match_type === 'claim_value' && (
        <>
          <Text style={{ fontSize: 12, color: colors.TEXT_MUTED }}>field</Text>
          <Input
            aria-label="Claim field"
            size="small"
            disabled={disabled}
            value={rule.match_field}
            onChange={e => onUpdate({ match_field: e.target.value })}
            style={{ width: 80 }}
          />
        </>
      )}
      <Text style={{ fontSize: 12, color: colors.TEXT_MUTED }}>matches</Text>
      <Input
        aria-label="Match value"
        size="small"
        disabled={disabled}
        value={rule.match_value}
        onChange={e => onUpdate({ match_value: e.target.value })}
        status={error ? 'error' : undefined}
        aria-invalid={error ? true : undefined}
        aria-describedby={error ? errorId : undefined}
        style={{ width: 180 }}
        title={rule.match_type === 'email_regex' ? `The pattern must match the whole address, in at most ${MAX_EMAIL_REGEX_CHARS} characters.` : undefined}
        maxLength={rule.match_type === 'email_regex' ? MAX_EMAIL_REGEX_CHARS : undefined}
        placeholder={
          rule.match_type === 'email_glob' ? '*@company.com' :
          rule.match_type === 'email_domain' ? 'company.com' :
          rule.match_type === 'email_exact' ? 'alice@company.com' :
          rule.match_type === 'email_regex' ? '.*@company\\.com' :
          'value'
        }
      />
      <Text style={{ fontSize: 12, color: colors.TEXT_MUTED, whiteSpace: 'nowrap' }}>assign to</Text>
      <Select
        aria-label="Assign to group"
        size="small"
        showSearch={{ optionFilterProp: 'label' }}
        disabled={disabled}
        value={rule.group_id === 0 ? undefined : String(rule.group_id)}
        placeholder="Choose a group"
        onChange={v => onUpdate({ group_id: Number(v) })}
        options={groups.map(g => ({ value: String(g.id), label: g.name }))}
        style={{ width: 140 }}
      />
      <Select
        aria-label="Provider"
        size="small"
        showSearch={{ optionFilterProp: 'label' }}
        disabled={disabled}
        value={String(rule.provider_id ?? 0)}
        onChange={v => onUpdate({ provider_id: Number(v) === 0 ? null : Number(v) })}
        options={[
          { value: '0', label: 'All providers' },
          ...providers.map(p => ({ value: String(p.id), label: p.display_name || p.name })),
        ]}
        style={{ width: 130 }}
      />
      <RowActionsMenu
        label={`More actions for mapping rule ${what}`}
        disabled={disabled}
        actions={[
          {
            key: 'delete',
            label: 'Delete rule…',
            icon: <DeleteOutlined />,
            danger: true,
            // The same words as the new interface: they follow the sign-in code (api/admin/external_auth.rs).
            confirm: {
              title: `Delete mapping rule ${what}?`,
              content: sentenceText(deleteRuleText(rule, groups, providers)),
              okText: 'Delete rule',
            },
            onSelect: onDelete,
          },
        ]}
      />
      {error && <Text id={errorId} type="danger" style={{ fontSize: 12, flexBasis: '100%' }}>{error}</Text>}
    </div>
  );
}
