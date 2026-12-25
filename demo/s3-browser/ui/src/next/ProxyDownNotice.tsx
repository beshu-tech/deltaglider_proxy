import { Banner } from '../kit/Shell';
import { PROXY_DOWN_TEXT, PROXY_DOWN_TITLE } from '../proxyDownText';
import { useProxyDown } from '../useProxyDown';

/** The new interface's notice that the proxy does not answer: a strip between the top bar and the page, so it covers nothing. */
export function NextProxyDownNotice() {
  if (!useProxyDown()) return null;
  return (
    <Banner urgent>{`${PROXY_DOWN_TITLE}. ${PROXY_DOWN_TEXT}`}</Banner>
  );
}
