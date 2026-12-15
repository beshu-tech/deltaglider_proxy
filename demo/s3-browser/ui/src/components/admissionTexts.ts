// What the admission rule form says about the server. Each text names its facts in admissionTexts.test.ts.

/** What each action does, in one plain sentence under the radios. */
export const ACTION_HELP: Record<string, string> = {
  'allow-anonymous':
    'A matching request skips sign-in and runs as the anonymous user. The rule grants a read of the object, or a listing of the bucket and prefix, that the request names. It grants no write.',
  deny: 'A matching request gets a 403 Access Denied response.',
  reject: 'A matching request gets the status code and the message below.',
  continue: 'A matching request goes on to sign-in, and the later rules are not checked.',
};

/** The form allows this many characters in a reject message; the proxy sets no limit. */
export const MESSAGE_MAX_CHARS = 4096;

/** Help of the reject message. */
export const MESSAGE_HELP = `Optional. The message in the response body. This form accepts up to ${MESSAGE_MAX_CHARS} characters.`;

/** The proxy refuses a rule with more source addresses than this. */
export const SOURCE_IPS_MAX = 4096;

/** Help of the source address list. */
export const SOURCE_IPS_HELP = `One IP address or network (CIDR) per line. A pasted list separated by commas or spaces also works. Up to ${SOURCE_IPS_MAX} entries.`;
