// highlight.ts — syntax highlighting for doc code fences via shiki (already a
// transitive Astro dep). A single highlighter is created once and reused across
// every doc at build time. The theme is a chalkboard palette: code reads as
// chalk on the ink-brown board of the storybook site.

import { createHighlighter, type Highlighter } from 'shiki';

// Languages the product docs actually use (see `grep '```' docs/product`).
// `promql` isn't a built-in grammar — fall back to a close cousin.
const LANGS = ['yaml', 'bash', 'shellscript', 'json', 'text', 'python', 'nginx', 'toml', 'dockerfile', 'ini'] as const;

// Map fence languages that shiki doesn't ship a grammar for onto a close one.
const LANG_ALIAS: Record<string, string> = {
  sh: 'bash',
  shell: 'bash',
  promql: 'text',   // PromQL has no shiki grammar; render as plain (still themed).
  yml: 'yaml',
  conf: 'nginx',
};

// Chalkboard theme: chalk on ink brown. Shiki writes the background as an
// inline style, so it must equal --board (--sb-ink) in styles/theme.css.
const DG_THEME = {
  name: 'deltaglider-chalk',
  type: 'dark' as const,
  colors: {
    'editor.background': '#2b211c',
    'editor.foreground': '#f7edda',
  },
  settings: [
    { settings: { foreground: '#f7edda', background: '#2b211c' } },
    { scope: ['comment', 'punctuation.definition.comment'], settings: { foreground: '#aab4c3', fontStyle: 'italic' } },
    { scope: ['string', 'string.quoted', 'meta.string'], settings: { foreground: '#a8dcc9' } },
    { scope: ['constant.numeric', 'constant.language', 'constant.character'], settings: { foreground: '#f2b33d' } },
    { scope: ['keyword', 'storage.type', 'storage.modifier', 'keyword.control'], settings: { foreground: '#f19a83' } },
    { scope: ['entity.name.function', 'support.function', 'meta.function-call'], settings: { foreground: '#f2b33d' } },
    // YAML/JSON keys and tags: the structural skeleton, in chalk teal.
    { scope: ['entity.name.tag', 'support.type.property-name', 'meta.object-literal.key', 'entity.name.tag.yaml'], settings: { foreground: '#8fd6c4' } },
    { scope: ['variable', 'variable.other', 'meta.mapping.key'], settings: { foreground: '#f7edda' } },
    { scope: ['punctuation', 'meta.brace', 'punctuation.separator'], settings: { foreground: '#c9bba5' } },
    // Shell: command names pop, flags calmer.
    { scope: ['entity.name.command', 'support.function.builtin.shell'], settings: { foreground: '#f2b33d' } },
    { scope: ['variable.parameter', 'variable.language'], settings: { foreground: '#d9c2ee' } },
    { scope: ['markup.bold'], settings: { fontStyle: 'bold' } },
  ],
};

let highlighterPromise: Promise<Highlighter> | null = null;

async function getHighlighter(): Promise<Highlighter> {
  if (!highlighterPromise) {
    highlighterPromise = createHighlighter({
      themes: [DG_THEME as any],
      langs: LANGS as unknown as string[],
    });
  }
  return highlighterPromise;
}

/** Resolve a fence language to a grammar shiki has loaded; '' for unknown. */
function resolveLang(lang: string, hl: Highlighter): string {
  const l = (LANG_ALIAS[lang] ?? lang).toLowerCase();
  return hl.getLoadedLanguages().includes(l as any) ? l : '';
}

/**
 * Highlight one code block. Returns shiki's `<pre class="shiki">…</pre>` HTML
 * string (tokens wrapped in coloured spans). On an unknown language it still
 * themes the block (plain foreground) so every fence shares one surface.
 */
export async function highlightCode(code: string, lang: string): Promise<string> {
  const hl = await getHighlighter();
  const resolved = resolveLang(lang, hl);
  return hl.codeToHtml(code, {
    lang: resolved || 'text',
    theme: 'deltaglider-chalk',
  });
}

/** Warm the highlighter once before a render pass (so the first doc isn't slow). */
export async function warmHighlighter(): Promise<void> {
  await getHighlighter();
}
