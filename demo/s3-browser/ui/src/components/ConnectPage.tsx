import { Button, ConfigProvider, Input, Typography, Space, Spin } from 'antd';
import { Alert } from './Alert';
import { message } from '../toast';
import { WarningOutlined, CheckCircleOutlined, SunOutlined, MoonOutlined } from '@ant-design/icons';
import { useConnect, type ConnectOutcome } from '../hooks/useConnect';
import { SIGN_IN_TEXT } from '../signInView';
import { buildViewUrl } from '../urlState';
import OAuthProviderList from './OAuthProviderList';
import { CodeTokenText } from './CodeTokenText';
import { useColors, useTheme } from '../ThemeContext';
import PlainErrorAlert from './PlainErrorAlert';
import MaskedSecretInput from './MaskedSecretInput';
import { SPACE } from './shared-styles';
import IconButton from './IconButton';

const { Text } = Typography;

/** Input tokens of the sign-in card: a focus ring that is visible (AntD's
 *  default is a 2px shadow at 12% alpha, near invisible on the glass card). */
const LOGIN_INPUT_THEME = {
  components: {
    Input: {
      activeShadow: '0 0 0 3px color-mix(in srgb, var(--focus-ring) 45%, transparent)',
      activeBorderColor: 'var(--focus-ring)',
      hoverBorderColor: 'color-mix(in srgb, var(--focus-ring) 60%, var(--login-card-border))',
    },
  },
};

interface Props {
  onConnect: (outcome: ConnectOutcome) => void;
  showError?: boolean;
}

/** The card's drop shadow only: the theme's extra white inset line read as a
 *  light-theme frame on the dark card (D70). */
const LOGIN_CARD_SHADOW = 'var(--login-shadow)';

export default function ConnectPage({ onConnect, showError }: Props) {
  const { TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY } = useColors();
  const { isDark, toggleTheme } = useTheme();
  // Static `message`, not messageApi: this page unmounts on connect, which would take a context-bound toast with it.
  const c = useConnect({
    onConnect: (outcome) => {
      if (outcome.warning) message.warning(outcome.warning, 8);
      onConnect(outcome);
    },
    usersUrl: buildViewUrl('admin', 'access/users'),
  });
  const { form, error, loading, choices, isBootstrap, externalProviders, showAdvanced, setShowAdvanced, recovery } = c;
  const isOpenSignedOutReconnect = c.openSignedOutReconnect;
  const handleConnect = c.connect;

  if (c.detecting) {
    return (
      <div style={{ display: 'flex', justifyContent: 'center', alignItems: 'center', minHeight: '100vh' }}>
        <Spin size="large" />
      </div>
    );
  }

  // Recovery wizard
  if (recovery.show) {
    return (
      <div style={{ display: 'flex', justifyContent: 'center', alignItems: 'center', minHeight: '100dvh', padding: 24, boxSizing: 'border-box' }}>
        <div className="dg-login-card animate-fade-in" style={{ boxShadow: LOGIN_CARD_SHADOW, borderRadius: 14, padding: 'clamp(28px, 4vw, 40px)', width: '100%', maxWidth: 520 }}>
          <Space orientation="vertical" size="large" style={{ width: '100%' }}>
            {recovery.keyFound ? (
              <>
                <div style={{ display: 'flex', alignItems: 'center', gap: 12, marginBottom: 12 }}>
                  <CheckCircleOutlined style={{ fontSize: 28, color: 'var(--dg-accent-green)', flexShrink: 0 }} />
                  <div style={{ fontSize: 20, fontWeight: 700, color: TEXT_PRIMARY, fontFamily: "var(--font-ui)" }}>
                    {SIGN_IN_TEXT.recoveryFoundTitle}
                  </div>
                </div>
                <div style={{ color: TEXT_SECONDARY, fontSize: 14, fontFamily: "var(--font-ui)", lineHeight: 1.7 }}>
                  <CodeTokenText text={SIGN_IN_TEXT.recoveryFoundText} />
                </div>
              </>
            ) : (
              <>
                <div>
                  <div style={{ display: 'flex', alignItems: 'center', gap: 12, marginBottom: 12 }}>
                    <WarningOutlined style={{ fontSize: 28, color: 'var(--dg-accent-amber)', flexShrink: 0 }} />
                    <div style={{ fontSize: 20, fontWeight: 700, color: TEXT_PRIMARY, fontFamily: "var(--font-ui)" }}>
                      {SIGN_IN_TEXT.recoveryTitle}
                    </div>
                  </div>
                  <div style={{ color: TEXT_SECONDARY, fontSize: 14, lineHeight: 1.7, fontFamily: "var(--font-ui)" }}>
                    <CodeTokenText text={SIGN_IN_TEXT.recoveryText} />
                  </div>
                  <div style={{ color: TEXT_SECONDARY, fontSize: 13, marginTop: 12, lineHeight: 1.7, fontFamily: "var(--font-ui)" }}>
                    <CodeTokenText text={SIGN_IN_TEXT.recoveryAsk} />
                  </div>
                  <div style={{ color: TEXT_MUTED, fontSize: 12, marginTop: 8, lineHeight: 1.6, fontFamily: "var(--font-ui)" }}>
                    {SIGN_IN_TEXT.recoveryLost}
                  </div>
                </div>
                <div>
                  <label htmlFor="recovery-key" style={{ fontSize: 13, fontWeight: 600, color: TEXT_SECONDARY, fontFamily: "var(--font-ui)", marginBottom: SPACE.xs, display: 'block' }}>
                    Config DB key
                  </label>
                  <Input.TextArea
                    id="recovery-key"
                    value={recovery.key}
                    onChange={(e) => recovery.setKey(e.target.value)}
                    placeholder="config DB key"
                    autoFocus
                    rows={2}
                    className="dg-login-input dg-recovery-hash-input"
                  />
                  {/* Under its field, as on every other form. */}
                  {recovery.error && <PlainErrorAlert error={recovery.error} style={{ marginTop: SPACE.sm }} />}
                </div>
                <Button
                  type="primary"
                  block
                  size="large"
                  loading={recovery.loading}
                  disabled={!recovery.key.trim()}
                  onClick={recovery.submit}
                  style={{ height: 48, fontWeight: 700, fontFamily: "var(--font-ui)", fontSize: 16, letterSpacing: '0.02em', marginTop: 4 }}
                >
                  Try key
                </Button>
              </>
            )}
          </Space>
        </div>
      </div>
    );
  }

  return (
    <main className="dg-login-shell">
      <div className="dg-login-orb dg-login-orb-one" />
      <div className="dg-login-orb dg-login-orb-two" />
      <div className="dg-login-grid" />

      <section className="dg-login-card animate-fade-in" aria-label="DeltaGlider sign in" style={{ boxShadow: LOGIN_CARD_SHADOW }}>
        <h1 className="sr-only">{SIGN_IN_TEXT.pageHeading}</h1>
        <ConfigProvider theme={LOGIN_INPUT_THEME}>
        <Space orientation="vertical" size={22} style={{ width: '100%' }}>
          <div className="dg-login-brand-block">
            <div className="dg-login-brand">DeltaGlider</div>
            <div className="dg-login-product">Proxy</div>
          </div>

          {isOpenSignedOutReconnect ? (
            <>
              {error && <Alert type="error" title={error.text} showIcon />}
              <Alert
                type="info"
                showIcon
                title={SIGN_IN_TEXT.signedOutTitle}
                description={SIGN_IN_TEXT.signedOutText}
              />
              <Button
                type="primary"
                block
                size="large"
                loading={loading}
                onClick={c.reconnectOpen}
                className="dg-login-submit"
              >
                Connect again
              </Button>
            </>
          ) : (
            <>
          {showError && !error && (
            <Alert type="warning" title={SIGN_IN_TEXT.storedInvalid} showIcon />
          )}
          {error && (
            <Alert
              type="error"
              showIcon
              title={<span title={error.requestId ? `Request ID: ${error.requestId}` : undefined}>{error.text}</span>}
              description={
                error.details ? (
                  <details>
                    <summary style={{ cursor: 'pointer', fontSize: 12 }}>Details</summary>
                    <code style={{ display: 'block', marginTop: SPACE.xxs, fontSize: 11, overflowWrap: 'anywhere', whiteSpace: 'pre-wrap' }}>
                      {error.details}
                    </code>
                  </details>
                ) : undefined
              }
            />
          )}

          {/* OAuth provider buttons — shown prominently when available */}
          {externalProviders.length > 0 && (
            <OAuthProviderList
              providers={externalProviders}
              nextUrl={window.location.pathname}
              height={50}
              fontSize={14}
              variant="hero"
            />
          )}

          {/* Credential form — collapsible when OAuth is available */}
          {externalProviders.length > 0 && !showAdvanced ? (
            <div className="dg-login-secondary-action">
              <Button
                type="link"
                size="small"
                onClick={() => setShowAdvanced(true)}
                style={{ color: TEXT_MUTED, fontSize: 12, fontWeight: 700 }}
              >
                {SIGN_IN_TEXT.withCredentials}
              </Button>
            </div>
          ) : (
            <>
              {externalProviders.length > 0 && (
                <div className="dg-login-divider">
                  <span className="dg-login-divider-line" />
                  <Text className="dg-login-divider-text" style={{ color: TEXT_MUTED, fontSize: 11, fontWeight: 700 }}>{SIGN_IN_TEXT.orCredentials}</Text>
                  <span className="dg-login-divider-line" />
                </div>
              )}

              {choices.noCredentialNotice && (
                <Alert
                  type="warning"
                  showIcon
                  title={SIGN_IN_TEXT.noCredential}
                  style={{ marginBottom: 12 }}
                />
              )}
              {isBootstrap ? (
                /* Bootstrap mode: password only */
                <div>
                  <label htmlFor="connect-admin-password" className="dg-login-label">Admin password</label>
                  <MaskedSecretInput
                    mode="new"
                    size="large"
                    placeholder=""
                    id="connect-admin-password"
                    value={form.adminPassword}
                    onChange={form.setAdminPassword}
                    onPressEnter={handleConnect}
                    autoFocus={externalProviders.length === 0}
                    autoComplete="current-password"
                    className="dg-login-input"
                  />
                  <Text className="dg-login-hint">
                    {SIGN_IN_TEXT.passwordHint}
                  </Text>
                </div>
              ) : (
                /* IAM mode: access key + secret key */
                <div className="dg-login-fields">
                  <div>
                    <label htmlFor="connect-access-key" className="dg-login-label">Access key ID</label>
                    <Input
                      id="connect-access-key"
                      value={form.accessKey}
                      onChange={(e) => form.setAccessKey(e.target.value)}
                      size="large"
                      autoComplete="username"
                      spellCheck={false}
                      autoFocus={externalProviders.length === 0}
                      className="dg-login-input"
                    />
                  </div>

                  <div>
                    <label htmlFor="connect-secret-key" className="dg-login-label">Secret access key</label>
                    <MaskedSecretInput
                      mode="new"
                      size="large"
                      placeholder=""
                      id="connect-secret-key"
                      value={form.secretKey}
                      onChange={form.setSecretKey}
                      onPressEnter={handleConnect}
                      autoComplete="current-password"
                      className="dg-login-input"
                    />
                  </div>
                </div>
              )}

              <Button
                type="primary"
                block
                size="large"
                loading={loading}
                onClick={handleConnect}
                className="dg-login-submit"
              >
                Sign in
              </Button>
            </>
          )}
            </>
          )}
        </Space>

        {/* After the form in the tab order (it sits top-right on screen):
            the fields come first. */}
        <IconButton
          type="text"
          shape="circle"
          size="small"
          icon={isDark ? <MoonOutlined /> : <SunOutlined />}
          label={isDark ? 'Switch to light mode' : 'Switch to dark mode'}
          onClick={toggleTheme}
          className="dg-login-theme-toggle"
        />
        </ConfigProvider>
      </section>
    </main>
  );
}
