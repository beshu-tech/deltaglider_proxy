/**
 * What the details pane can preview: text (JSON indented) and images, under
 * a size cap each (a delta object is rebuilt in full to be read). Pure.
 */
import { getPreviewMode, MAX_TEXT_PREVIEW } from '../components/filePreviewMode';

/** Larger images cost the proxy a full rebuild and the page much memory. */
const MAX_IMAGE_PREVIEW = 10 * 1024 * 1024;
/** A preview link lives as long as a download link. */
export const PREVIEW_LINK_SECONDS = 300;

/** `none` has a reason for the kinds a user expects to preview; other types show nothing. */
export type PreviewPlan = { kind: 'none'; text?: string } | { kind: 'too-large'; text: string } | { kind: 'text'; json: boolean } | { kind: 'image' };

const NO_PREVIEW = {
  html: 'This interface does not show HTML pages. Download the file to open it in a browser',
  video: 'This interface does not play video. Download the file to play it',
  audio: 'This interface does not play audio. Download the file to play it',
  pdf: 'This interface does not show PDF files. Download the file to open it in a PDF viewer',
} as const;

/** How the pane previews `key` of `size` bytes. HTML, PDF, video and audio have none here, and say why. */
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
  if (mode === 'html' || mode === 'video' || mode === 'audio') return { kind: 'none', text: NO_PREVIEW[mode] };
  return /\.pdf$/i.test(key) ? { kind: 'none', text: NO_PREVIEW.pdf } : { kind: 'none' };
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
