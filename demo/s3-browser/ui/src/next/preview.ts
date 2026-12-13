/**
 * What the details pane can preview: text (JSON indented) and images, under
 * a size cap each (a delta object is rebuilt in full to be read). Pure.
 */
import { getPreviewMode } from '../components/filePreviewMode';

/** The text cap of the classic preview. */
export const MAX_TEXT_PREVIEW = 512 * 1024;
/** Larger images cost the proxy a full rebuild and the page much memory. */
export const MAX_IMAGE_PREVIEW = 10 * 1024 * 1024;
/** A preview link lives as long as a download link. */
export const PREVIEW_LINK_SECONDS = 300;

export type PreviewPlan = { kind: 'none' } | { kind: 'too-large'; text: string } | { kind: 'text'; json: boolean } | { kind: 'image' };

/** How the pane previews `key` of `size` bytes. HTML, video and audio have none here. */
export function previewPlan(key: string, size: number): PreviewPlan {
  const mode = getPreviewMode(key);
  if (mode === 'text') {
    if (size > MAX_TEXT_PREVIEW) return { kind: 'too-large', text: 'Previews show text files up to 512 KiB. Download the file to see it' };
    return { kind: 'text', json: /\.json$/i.test(key) };
  }
  if (mode === 'image') {
    if (size > MAX_IMAGE_PREVIEW) return { kind: 'too-large', text: 'Previews show images up to 10 MiB. Download the file to see it' };
    return { kind: 'image' };
  }
  return { kind: 'none' };
}

/** JSON indented by two spaces; any other text as it is. */
export function previewText(raw: string, json: boolean): string {
  if (!json) return raw;
  try {
    return JSON.stringify(JSON.parse(raw), null, 2);
  } catch {
    return raw;
  }
}
