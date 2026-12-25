import { Alert } from './Alert';
import { PROXY_DOWN_TEXT, PROXY_DOWN_TITLE } from '../proxyDownText';
import { Z } from '../theme';
import { useProxyDown } from '../useProxyDown';


/** The classic interface's notice that the proxy does not answer. */
export function ProxyDownNotice() {
  if (!useProxyDown()) return null;
  return (
    <Alert
      type="warning"
      showIcon
      role="alert"
      title={PROXY_DOWN_TITLE}
      description={PROXY_DOWN_TEXT}
      style={{ position: 'fixed', insetInlineStart: 16, bottom: 16, maxWidth: 'min(420px, calc(100vw - 32px))', zIndex: Z.floating }}
    />
  );
}
