/**
 * TracePanel — Wave 9.2 of the admin UI revamp.
 *
 * Synthetic-request debugger for the admission chain. Operator
 * enters the request shape (method, path, source IP, auth state,
 * optional query string), we POST it to `/_/api/admin/config/trace`,
 * and render the layer-by-layer decision.
 *
 * Operator mental model: "show me which block would fire for
 * this request and why." First debug step on every support
 * ticket — matches what the CLI `deltaglider_proxy admission
 * trace` will do (Phase 4 of the config refactor).
 *
 * The "reason path" rendering is stolen from Istio/Kiali's
 * validation-trace UX:
 *
 *   GET /releases/builds/v1.zip from 203.0.113.5
 *     → admission: deny-known-bad-ips matched (source_ip_list)
 *     → action: deny (403 Forbidden)
 *
 * Clear breadcrumb, no JSON dump, names the block + the field
 * inside the match that fired.
 */
import { useState } from 'react';
import { Button, Input, Radio, Space, Switch, Tag, Typography } from 'antd';
import { Alert } from './Alert';
import {
  ExperimentOutlined,
  CheckCircleOutlined,
  CloseCircleOutlined,
} from '@ant-design/icons';
import { traceAdmission } from '../adminApi';
import { NOT_CHECKED } from '../next/traceView';

/** What the test does not check about a signature: the text of the new Trace page. */
const SIGNATURE_NOTE = NOT_CHECKED.find((c) => c.title === 'Signature')?.text ?? '';
import { isSessionExpired } from '../errorHandling';
import { plainError } from '../plainError';
import PlainErrorAlert from './PlainErrorAlert';
import { useFieldValidation, v } from '../validation';
import { useCopyToClipboard } from '../useCopyToClipboard';
import { buildTraceBody, describeAnonymousGrant, type AnonymousGrant } from '../traceRequest';
import { outcomeLine, type TraceOutcome } from '../next/traceView';
import { useColors } from '../ThemeContext';
import { useCardStyles, contentColumn, CONTENT_FORM } from './shared-styles';
import { METHODS } from '../schemas/admissionSchema';
import SectionHeader from './SectionHeader';
import ScrollBox from './ScrollBox';
import FormField from './FormField';
import CodeChip from './CodeChip';

const { Text, Paragraph } = Typography;

type Method = (typeof METHODS)[number];

interface TraceResolved {
  method: string;
  bucket: string;
  key: string | null;
  list_prefix: string | null;
  authenticated: boolean;
  source_ip?: string | null;
}

interface TraceDecision {
  decision: 'allow-anonymous' | 'deny' | 'continue' | 'reject' | string;
  matched?: string | null;
  // For reject the server may include the status / message.
  status?: number;
  message?: string;
}

interface TraceResponse {
  resolved: TraceResolved;
  admission: TraceDecision;
  /** What an allow-anonymous decision grants; `null` otherwise and for writes. */
  anonymous_grant?: AnonymousGrant | null;
  /** Where the live path stops; `status: null` = the trace cannot know. */
  outcome: TraceOutcome;
}

interface Props {
  onSessionExpired?: () => void;
}

export default function TracePanel({ onSessionExpired }: Props) {
  const { cardStyle, inputRadius } = useCardStyles();
  const colors = useColors();

  const [method, setMethod] = useState<Method>('GET');
  const [path, setPath] = useState('/');
  const [query, setQuery] = useState('');
  const [sourceIp, setSourceIp] = useState('');
  const [signed, setSigned] = useState(false);
  const [running, setRunning] = useState(false);
  const [result, setResult] = useState<TraceResponse | null>(null);
  const [error, setError] = useState<unknown>(null);
  const { copy } = useCopyToClipboard();
  // The server reads any string as a path ("not-a-path" became the bucket
  // "not-a-path" and the answer "continue"), so a bad path is refused here,
  // before a result that looks like an answer (UX harvest C61).
  // Every field through the validation framework: an error shows on blur
  // or on Test request, never a result that looks like an answer.
  const form = useFieldValidation();
  const pathField = form.text('path', path, setPath, (t) => tracePathError(t) ?? null);
  // UX harvest D10: "999.1.1.1" was sent and answered as if it were an address.
  const ipField = form.text('sourceIp', sourceIp, setSourceIp, v.optional(v.ip()));

  const run = async () => {
    if (!form.submit()) {
      setResult(null);
      setError(null);
      return;
    }
    setRunning(true);
    setError(null);
    setResult(null);
    const body = buildTraceBody({ method, path, query, sourceIp, signed });
    try {
      setResult(await traceAdmission<TraceResponse>(body));
    } catch (e) {
      if (isSessionExpired(e)) onSessionExpired?.();
      setError(e);
    } finally {
      setRunning(false);
    }
  };

  return (
    <div
      style={{
        ...contentColumn(CONTENT_FORM),
        display: 'flex',
        flexDirection: 'column',
        gap: 16,
      }}
    >
      {/* Request form — TabHeader already titles the page "Trace". */}
      <div style={cardStyle}>
        {/* Two columns on a wide screen, one on a narrow one. Method and the
            button take a full row. */}
        <div style={{ display: 'grid', gridTemplateColumns: 'repeat(auto-fit, minmax(260px, 1fr))', columnGap: 24, rowGap: 4 }}>
          <div style={{ gridColumn: '1 / -1' }}>
            <FormField label="Method" helpText="The HTTP method of the sample request.">
              <Radio.Group
                aria-label="Method"
                value={method}
                onChange={(e) => setMethod(e.target.value)}
                optionType="button"
                size="middle"
              >
                {METHODS.map((m) => (
                  <Radio.Button key={m} value={m}>
                    {m}
                  </Radio.Button>
                ))}
              </Radio.Group>
            </FormField>
          </div>

          <FormField
            label="Path"
            helpText="The full request path, starting with /. The first segment is the bucket and the rest is the object key. Leave the key empty for a bucket-level request."
            examples={['/releases/builds/v1.zip', '/docs/readme.md', '/api/']}
            onExampleClick={(x) => setPath(String(x))}
            error={pathField.error}
          >
            <Input
              {...pathField.inputProps}
              placeholder="/my-bucket/some/key"
              style={{ ...inputRadius, fontFamily: 'var(--font-mono)', fontSize: 13 }}
            />
          </FormField>

          <FormField
            label="Query string"
            helpText="Optional. For a list request, add the folder to list, for example prefix=builds/."
            examples={['prefix=builds/', 'list-type=2']}
            onExampleClick={(v) => setQuery(String(v))}
          >
            <Input
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder="No query string"
              style={{ ...inputRadius, fontFamily: 'var(--font-mono)', fontSize: 13 }}
            />
          </FormField>

          <FormField
            label="Source IP"
            helpText="Leave empty to use your own address, as the proxy sees it."
            examples={['203.0.113.5', '198.51.100.42', '2001:db8::1']}
            onExampleClick={(x) => setSourceIp(String(x))}
            error={ipField.error}
          >
            <Input
              {...ipField.inputProps}
              placeholder="Your own address"
              style={{ ...inputRadius, fontFamily: 'var(--font-mono)', fontSize: 13 }}
            />
          </FormField>

          <FormField
            label="Signed"
            helpText="Whether the sample request carries an Authorization header. The test cannot verify a signature."
            controlId="trace-authenticated"
          >
            <Space>
              <Switch id="trace-authenticated" checked={signed} onChange={setSigned} />
              <Text type="secondary" style={{ fontSize: 12 }}>
                {signed
                  ? 'With an Authorization header.'
                  : 'Anonymous (no credentials).'}
              </Text>
            </Space>
          </FormField>

          <div style={{ gridColumn: '1 / -1', marginTop: 8 }}>
            <Button
              type="primary"
              icon={<ExperimentOutlined />}
              loading={running}
              onClick={run}
              style={{ fontWeight: 600 }}
            >
              Test request
            </Button>
          </div>
        </div>
      </div>

      {/* Error */}
      {error != null && <PlainErrorAlert error={plainError(error, 'The proxy could not test the request.')} />}

      {/* Result */}
      {result && (
        <div style={cardStyle}>
          <SectionHeader
            icon={
              decisionTone(result.admission.decision) === 'allow' ? (
                <CheckCircleOutlined />
              ) : (
                <CloseCircleOutlined />
              )
            }
            title="Decision"
            description="How the request rules decided your request, and where the request stops."
          />
          <DecisionSummary result={result} />
          <OutcomeLine outcome={result.outcome} />
          {result.admission.decision === 'allow-anonymous' && (
            <div style={{ marginTop: 16, borderTop: `1px solid ${colors.BORDER}`, paddingTop: 16 }}>
              <Text style={subHeaderStyle(colors.TEXT_SECONDARY)}>Anonymous access</Text>
              <Alert
                type={result.anonymous_grant ? 'success' : 'warning'}
                showIcon
                title={describeAnonymousGrant(result.anonymous_grant)}
              />
            </div>
          )}
          <div style={{ marginTop: 16, borderTop: `1px solid ${colors.BORDER}`, paddingTop: 16 }}>
            <Text style={subHeaderStyle(colors.TEXT_SECONDARY)}>Reason path</Text>
            <ReasonPath result={result} />
          </div>
          <div style={{ marginTop: 16, borderTop: `1px solid ${colors.BORDER}`, paddingTop: 16 }}>
            <Text style={subHeaderStyle(colors.TEXT_SECONDARY)}>Resolved request</Text>
            <ResolvedRequest resolved={result.resolved} />
          </div>
          <div style={{ marginTop: 16, display: 'flex', gap: 8 }}>
            <Button
              size="small"
              onClick={() =>
                void copy(JSON.stringify(result, null, 2), { successMessage: 'Result copied as JSON' })
              }
            >
              Copy as JSON
            </Button>
            <Button size="small" onClick={() => setResult(null)}>
              Clear
            </Button>
          </div>
        </div>
      )}

      {/* Help card */}
      {!result && !error && !running && (
        <Alert
          type="info"
          showIcon
          title="How to read the output"
          description={
            <Paragraph type="secondary" style={{ fontSize: 13, marginBottom: 0 }}>
              The test sends nothing to the backends. {SIGNATURE_NOTE}.{' '}
              <b>Decision</b> is
              what happens to the request. <b>Anonymous access</b>{' '}
              shows what an allow-anonymous rule lets a caller without
              credentials do. <b>Reason path</b> shows
              which rule matched and which condition decided it.{' '}
              <b>Resolved request</b> shows how the path splits into
              bucket and object key, which helps when you debug a
              path pattern.
            </Paragraph>
          }
        />
      )}
    </div>
  );
}

// ─── Helpers ─────────────────────────────────────────

/** The sub-heading of a result section: sentence case, one heading system
 *  with the page (D67: no letter-spaced capitals). */
function subHeaderStyle(color: string): React.CSSProperties {
  return {
    fontSize: 13,
    fontWeight: 600,
    color,
    fontFamily: 'var(--font-ui)',
    display: 'block',
    marginBottom: 8,
  };
}

function decisionTone(decision: string): 'allow' | 'deny' | 'continue' {
  if (decision === 'allow-anonymous') return 'allow';
  if (decision === 'deny' || decision === 'reject') return 'deny';
  return 'continue';
}

function decisionTag(decision: string, action?: TraceDecision) {
  const tone = decisionTone(decision);
  const colour = tone === 'allow' ? 'green' : tone === 'deny' ? 'red' : 'blue';
  const label =
    decision === 'reject' && action?.status
      ? `reject ${action.status}`
      : decision;
  return (
    <Tag color={colour} style={{ fontSize: 13, padding: '2px 12px', fontWeight: 600 }}>
      {label}
    </Tag>
  );
}

function DecisionSummary({ result }: { result: TraceResponse }) {
  const colors = useColors();
  const { admission } = result;
  return (
    <div
      style={{
        marginTop: 16,
        padding: 16,
        background: colors.BG_ELEVATED,
        border: `1px solid ${colors.BORDER}`,
        borderRadius: 10,
        display: 'flex',
        alignItems: 'center',
        gap: 16,
        flexWrap: 'wrap',
      }}
    >
      {decisionTag(admission.decision, admission)}
      {admission.matched ? (
        <>
          <Text type="secondary" style={{ fontSize: 13 }}>
            by rule
          </Text>
          <CodeChip style={{ fontFamily: 'var(--font-mono)', fontSize: 13 }}>
            {admission.matched}
          </CodeChip>
        </>
      ) : (
        <Text type="secondary" style={{ fontSize: 13 }}>
          No rule matched.
        </Text>
      )}
      {admission.decision === 'reject' && admission.message && (
        <div
          style={{
            width: '100%',
            marginTop: 8,
            fontSize: 12,
            color: colors.TEXT_SECONDARY,
            fontStyle: 'italic',
          }}
        >
          Body: {admission.message}
        </div>
      )}
    </div>
  );
}

function OutcomeLine({ outcome }: { outcome: TraceOutcome }) {
  const line = outcomeLine(outcome);
  return (
    <div style={{ marginTop: 16 }}>
      <Text style={{ fontWeight: 600 }}>{line.title}</Text>
      <Paragraph type="secondary" style={{ fontSize: 13, marginBottom: 0 }}>
        {line.text}
      </Paragraph>
    </div>
  );
}

/** Why `path` cannot be traced, or undefined when it can. */
function tracePathError(path: string): string | undefined {
  const p = path.trim();
  if (!p) return 'Enter a path, for example /releases/builds/v1.zip.';
  if (!p.startsWith('/')) return 'The path must start with /.';
  if (/\s/.test(p)) return 'The path must not contain spaces. Encode a space as %20.';
  return undefined;
}

function ReasonPath({ result }: { result: TraceResponse }) {
  const colors = useColors();
  const { resolved, admission } = result;
  const lines: string[] = [];
  // Line 1: the request, echoed back.
  const authLabel = resolved.authenticated ? 'authenticated' : 'anonymous';
  lines.push(
    `${resolved.method} ${pathOf(resolved)} from ${resolved.source_ip ?? 'no address'}, ${resolved.authenticated ? 'signed' : 'not signed'}`
  );
  // Line 2: which block (if any) matched.
  if (admission.matched) {
    lines.push(`  → request rules: ${admission.matched} matched`);
  } else {
    lines.push(`  → request rules: no rule matched`);
  }
  // Line 3: the decision, as the server names it.
  lines.push(`  → decision: ${admission.decision}${admission.status ? ` ${admission.status}` : ''}${admission.message ? ` ${admission.message}` : ''}`);

  return (
    <ScrollBox
      as="pre"
      label="Request trace"
      style={{
        margin: 0,
        padding: 16,
        background: colors.BG_ELEVATED,
        border: `1px solid ${colors.BORDER}`,
        borderRadius: 8,
        fontFamily: 'var(--font-mono)',
        fontSize: 12,
        lineHeight: 1.7,
        color: colors.TEXT_PRIMARY,
        overflowX: 'auto',
      }}
    >
      {lines.join('\n')}
      {'\n'}
      <span style={{ color: colors.TEXT_MUTED, fontStyle: 'italic' }}>
        {/* the outcome section above names where the request stops */}
        {`\n(auth=${authLabel}) See the outcome above for where the request stops.`}
      </span>
    </ScrollBox>
  );
}

function pathOf(r: TraceResolved): string {
  const base = `/${r.bucket}`;
  if (r.key) return `${base}/${r.key}`;
  if (r.list_prefix) return `${base}/ (LIST prefix=${r.list_prefix})`;
  return base;
}

function ResolvedRequest({ resolved }: { resolved: TraceResolved }) {
  const colors = useColors();
  const entries: Array<[string, string | null]> = [
    ['method', resolved.method],
    ['bucket', resolved.bucket],
    ['key', resolved.key],
    ['list_prefix', resolved.list_prefix],
    ['authenticated', String(resolved.authenticated)],
    ['source_ip', resolved.source_ip ?? null],
  ];
  return (
    <div
      style={{
        display: 'grid',
        gridTemplateColumns: 'auto 1fr',
        gap: '8px 16px',
        fontFamily: 'var(--font-mono)',
        fontSize: 12,
      }}
    >
      {entries.map(([k, v]) => (
        <div key={k} style={{ display: 'contents' }}>
          <span style={{ color: colors.TEXT_MUTED }}>{k}</span>
          <span style={{ color: v == null ? colors.TEXT_MUTED : colors.TEXT_PRIMARY }}>
            {v == null ? '(none)' : v}
          </span>
        </div>
      ))}
    </div>
  );
}
