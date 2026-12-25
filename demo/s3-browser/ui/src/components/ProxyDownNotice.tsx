import { Alert } from './Alert';
import { PROXY_DOWN_TEXT, PROXY_DOWN_TITLE } from '../proxyDownText';
import { useProxyDown } from '../useProxyDown';


/** The classic interface's notice that the proxy does not answer: a strip under the top bar, in the page flow, so it covers nothing. */
export function ProxyDownNotice() {
  if (!useProxyDown()) return null;
  return (
    <Alert
      type="warning"
      showIcon
      role="alert"
      title={PROXY_DOWN_TITLE}
      description={PROXY_DOWN_TEXT}
      banner
      style={{ flex: 'none' }}
    />
  );
}
