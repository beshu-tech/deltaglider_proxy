import { Banner } from '../kit/Shell';
import { PROXY_DOWN_TEXT, PROXY_DOWN_TITLE } from '../proxyDownText';
import { useProxyDown } from '../useProxyDown';

/** The new interface's notice that the proxy does not answer. */
export function NextProxyDownNotice() {
  if (!useProxyDown()) return null;
  return (
    <div className="next-proxy-down">
      <Banner urgent>{`${PROXY_DOWN_TITLE}. ${PROXY_DOWN_TEXT}`}</Banner>
    </div>
  );
}
