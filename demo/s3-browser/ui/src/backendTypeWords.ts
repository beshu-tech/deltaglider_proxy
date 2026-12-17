/** The build_info `backend_type` label in words; "storage" fits one backend or many of one type. */
export function backendTypeWords(type: string): string {
  if (type === 'mixed') return 'mixed backends';
  return `${type === 's3' ? 'S3' : type} storage`;
}
