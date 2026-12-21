// Pure, dependency-free hast transform: a ```delta-fit fence becomes the
// best-vs-worst formats figure. Shared by the product viewer (rehype plugin)
// and the website (marketing/src/lib/renderDoc.ts), styled by each docs.css.
import type { HastNode } from './docTables';

/** The fence language of the figure. */
export const DELTA_FIT_FENCE = 'delta-fit';

type Side = 'good' | 'poor';

interface DeltaFitGroup {
  name: string;
  /** Extensions with the dot, as written: `.tar`, `.tar.xz`. */
  exts: string[];
}

export interface DeltaFitFigure {
  title: Record<Side, string>;
  /** The label of the stacked bar: what four versions are and what they cost. */
  lane: Record<Side, { label: string; note: string }>;
  groups: Record<Side, DeltaFitGroup[]>;
  fix: string;
}

/**
 * Parse the fence body: `key: value` lines. `good`/`poor` lines are
 * `Group name | .ext .ext`; `*-lane` lines are `label | note`. Throws on an
 * unknown key or a missing part, so a typo fails the build and the tests.
 */
export function parseDeltaFit(body: string): DeltaFitFigure {
  const fig: DeltaFitFigure = {
    title: { good: '', poor: '' },
    lane: { good: { label: '', note: '' }, poor: { label: '', note: '' } },
    groups: { good: [], poor: [] },
    fix: '',
  };
  for (const raw of body.split('\n')) {
    const line = raw.trim();
    if (!line) continue;
    const colon = line.indexOf(':');
    if (colon < 0) throw new Error(`delta-fit: no "key:" in ${JSON.stringify(line)}`);
    const key = line.slice(0, colon).trim();
    const value = line.slice(colon + 1).trim();
    const [left, right] = value.split('|').map((s) => s.trim());
    const m = /^(good|poor)(-title|-lane)?$/.exec(key);
    if (key === 'fix') fig.fix = value;
    else if (m && m[2] === '-title') fig.title[m[1] as Side] = value;
    else if (m && m[2] === '-lane' && right) fig.lane[m[1] as Side] = { label: left, note: right };
    else if (m && !m[2] && right) fig.groups[m[1] as Side].push({ name: left, exts: right.split(/\s+/).filter(Boolean) });
    else throw new Error(`delta-fit: bad line ${JSON.stringify(line)}`);
  }
  for (const side of ['good', 'poor'] as Side[]) {
    if (!fig.title[side] || !fig.lane[side].label || fig.groups[side].length === 0) {
      throw new Error(`delta-fit: the ${side} side needs a title, a lane and at least one group`);
    }
  }
  if (!fig.fix) throw new Error('delta-fit: the figure needs a fix line');
  return fig;
}

const el = (tagName: string, cls: string, children: HastNode[] = [], extra: Record<string, unknown> = {}): HastNode => ({
  type: 'element',
  tagName,
  properties: { className: cls.split(' '), ...extra },
  children,
});
const text = (value: string): HastNode => ({ type: 'text', value });

/** Text with `code` spans, as markdown writes them. */
function inline(value: string): HastNode[] {
  return value.split('`').flatMap((part, i) => (!part ? [] : i % 2 ? [el('code', 'dff-code', [text(part)])] : [text(part)]));
}

/** Four versions as a stacked bar: one full copy plus slivers and the space saved, or four full copies. */
function lane(side: Side, l: { label: string; note: string }): HastNode {
  const full = (v: number) => el('span', 'dff-seg dff-seg-full', [text(`v${v}`)]);
  const segs =
    side === 'poor'
      ? [1, 2, 3, 4].map(full)
      : [full(1), ...[2, 3, 4].map(() => el('span', 'dff-seg dff-seg-sliver')), el('span', 'dff-seg dff-seg-saved', [text('saved')])];
  return el('div', 'dff-lane', [
    el('div', 'dff-lane-label', [el('strong', 'dff-lane-title', inline(l.label)), el('span', 'dff-lane-note', inline(l.note))]),
    el('div', 'dff-bar', segs, { ariaHidden: 'true' }),
  ], { dataSide: side });
}

function column(side: Side, fig: DeltaFitFigure): HastNode {
  return el('div', 'dff-col', [
    el('p', 'dff-col-title', [el('span', 'dff-dot', [], { ariaHidden: 'true' }), ...inline(fig.title[side])]),
    el(
      'ul',
      'dff-groups',
      fig.groups[side].map((g) =>
        el('li', 'dff-group', [
          el('span', 'dff-group-name', [text(g.name)]),
          el('span', 'dff-chips', g.exts.map((e) => el('code', 'dff-chip', [text(e)]))),
        ]),
      ),
    ),
  ], { dataSide: side });
}

/** The figure for one parsed fence. */
function deltaFitFigure(fig: DeltaFitFigure): HastNode {
  return el('figure', 'docs-fit-figure', [
    el('div', 'dff-lanes', [lane('good', fig.lane.good), lane('poor', fig.lane.poor)]),
    el('div', 'dff-cols', [column('good', fig), column('poor', fig)]),
    el('p', 'dff-fix', inline(fig.fix)),
  ]);
}

const codeText = (n: HastNode): string =>
  (n.children ?? []).map((c) => (c.type === 'text' ? c.value ?? '' : codeText(c))).join('');

/** The fence body when `pre` is a ```delta-fit block, else null. */
function fenceBody(pre: HastNode): string | null {
  const code = pre.children?.find((c) => c.type === 'element' && c.tagName === 'code');
  const cls = code?.properties?.className;
  const list = Array.isArray(cls) ? cls : typeof cls === 'string' ? cls.split(' ') : [];
  return code && list.includes(`language-${DELTA_FIT_FENCE}`) ? codeText(code) : null;
}

/** rehype plugin: replace each ```delta-fit block with its figure. Run it before any highlighter. */
export function rehypeDocFigures() {
  return (tree: HastNode) => {
    const walk = (n: HastNode) => {
      n.children?.forEach((c, i) => {
        if (c.type === 'element' && c.tagName === 'pre') {
          const body = fenceBody(c);
          if (body !== null) n.children![i] = deltaFitFigure(parseDeltaFit(body));
        } else walk(c);
      });
    };
    walk(tree);
  };
}

const plainText = (n: HastNode): string => (n.type === 'text' ? n.value ?? '' : (n.children ?? []).map(plainText).join(''));

/** rehype plugin: a task-list checkbox gets the text of its item as its name (a nested list is not part of it). */
export function rehypeDocTaskLabels() {
  return (tree: HastNode) => {
    const walk = (n: HastNode) => {
      const kids = n.children ?? [];
      if (n.type === 'element' && n.tagName === 'li') {
        const box = kids.find((c) => c.type === 'element' && c.tagName === 'input' && c.properties?.type === 'checkbox');
        if (box && !box.properties?.ariaLabel) {
          const name = kids.filter((c) => c !== box && !(c.type === 'element' && (c.tagName === 'ul' || c.tagName === 'ol'))).map(plainText).join('').replace(/\s+/g, ' ').trim();
          if (name) box.properties = { ...box.properties, ariaLabel: name };
        }
      }
      kids.forEach(walk);
    };
    walk(tree);
  };
}
