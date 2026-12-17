/** Internal identifiers (audit actions, metric labels) in words an operator reads. */

/** "browser_session_connect" → "Browser session connect"; "apply_config_section:admission" → "Apply config section: admission". */
export function identifierWords(id: string): string {
  const [head, ...rest] = id.split(':');
  const words = head.replace(/_/g, ' ').trim();
  const sentence = words.charAt(0).toUpperCase() + words.slice(1);
  return rest.length > 0 ? `${sentence}: ${rest.join(':')}` : sentence;
}

/** The `operation` label of the request metrics (bounded set, docs/product/reference/metrics.md). */
const OPERATIONS: Readonly<Record<string, string>> = {
  list_buckets: 'List buckets',
  head_root: 'Check the endpoint',
  list_objects: 'List objects',
  create_bucket: 'Create bucket',
  delete_bucket: 'Delete bucket',
  head_bucket: 'Check bucket',
  post_bucket: 'Delete several objects',
  get_object: 'Download object',
  put_object: 'Upload object',
  delete_object: 'Delete object',
  head_object: 'Check object',
  post_object: 'Multipart upload',
  health: 'Health check',
  stats: 'Statistics',
  metrics: 'Metrics',
};

export const operationWords = (op: string): string => OPERATIONS[op] ?? identifierWords(op);
