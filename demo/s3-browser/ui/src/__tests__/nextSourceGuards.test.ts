// Source guards of src/next: one source of truth with the classic interface.
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';

const NEXT = join(__dirname, '..', 'next');

/** Every s3:prefix write in a source text that does not go through serializeRowsArray. */
function prefixWritesOutsideRowModel(source: string): string[] {
  const off: string[] = [];
  for (const m of source.matchAll(/setCondition(Array|Value)\(([^;]*?'s3:prefix'[^;]*?)\)\)?;?/g)) {
    if (m[1] === 'Value' || !m[2].includes('serializeRowsArray(')) off.push(m[0]);
  }
  return off;
}

test('the guard catches a text-split s3:prefix write', () => {
  expect(prefixWritesOutsideRowModel("setConditions((c) => setConditionArray(c, 'StringLike', 's3:prefix', splitList(v)));")).toHaveLength(1);
  expect(prefixWritesOutsideRowModel("setConditionValue(c, 'StringLike', 's3:prefix', v)")).toHaveLength(1);
  expect(prefixWritesOutsideRowModel("setConditionArray(c, 'StringLike', 's3:prefix', serializeRowsArray(rows, root))")).toEqual([]);
});

test('src/next writes s3:prefix only through serializeRowsArray', () => {
  const off = readdirSync(NEXT)
    .filter((f) => /\.tsx?$/.test(f))
    .flatMap((f) => prefixWritesOutsideRowModel(readFileSync(join(NEXT, f), 'utf8')).map((hit) => `${f}: ${hit}`));
  expect(off).toEqual([]);
});

test('src/next names a user preset only through userPresets.ts', () => {
  const off = readdirSync(NEXT)
    .filter((f) => /\.tsx?$/.test(f))
    .filter((f) => /['"]Read only['"]/.test(readFileSync(join(NEXT, f), 'utf8')));
  expect(off).toEqual([]);
});

// Two enabled copies of the document key handler run every key twice (two navigations per key).
test('the classic browser keys are off while the Objects screen runs its own', () => {
  const app = readFileSync(join(__dirname, '..', 'App.tsx'), 'utf8');
  const call = /useBrowserKeyboardNav\(\{[\s\S]*?enabled:([^\n]*)\n/.exec(app);
  expect(call?.[1]).toContain('!objectsView');
  const callers = readdirSync(join(__dirname, '..'), { recursive: true, encoding: 'utf8' })
    .filter((f) => /\.tsx?$/.test(f) && !f.includes('__tests__') && !f.endsWith('useBrowserKeyboardNav.ts'))
    .filter((f) => readFileSync(join(__dirname, '..', f), 'utf8').includes('useBrowserKeyboardNav('));
  expect(callers.sort()).toEqual(['App.tsx', join('next', 'ObjectsPage.tsx')]);
});

// One name per concept, from one function or constant: the table and the dialog must not disagree.
const ONE_NAME = [
  { concept: 'the folder baseline (storageChip)', banned: /Whole · reference|['"`]Reference['"`]/ },
  { concept: 'the all-access preset (FULL_ACCESS_PRESET)', banned: /Full admin|['"`]Full access/ },
  { concept: 'the answers of the overwrite question (OVERWRITE_ANSWERS)', banned: /['"`](Replace|Skip) Existing['"`]/ },
];
test('src/next names a stored baseline and the all-access preset only through their shared source', () => {
  const off = readdirSync(NEXT)
    .filter((f) => /\.tsx?$/.test(f))
    .flatMap((f) => ONE_NAME.filter((n) => n.banned.test(readFileSync(join(NEXT, f), 'utf8'))).map((n) => `${f}: ${n.concept}`));
  expect(off).toEqual([]);
});

// No link of the new interface opens the classic one, but the menu item "Classic Interface".
const CLASSIC_EXITS = /classicAdminHref\(|rememberInterface\('classic'\)|withoutNextFlag\(/;

/** The files of src/next (not tests) that leave the new interface with no "Classic Interface" item, or build an admin URL with no interface flag. */
function classicLeaks(files: Array<{ name: string; source: string }>): string[] {
  return files
    .filter((f) => {
      const exits = CLASSIC_EXITS.test(f.source) && f.name !== 'settingsNav.ts' && !f.source.includes("label: 'Classic Interface'") && !f.source.includes('useMainMenu(');
      const unflagged = f.source
        .split('\n')
        .some((line) => line.includes("buildViewUrl('admin'") && !line.includes('withNextFlag(') && !/return buildViewUrl\('admin', classicAdminPath\(place\)\)/.test(line));
      const browser = (f.source.match(/buildBrowserUrl\(/g) ?? []).length !== (f.source.match(/toObjectsUrl\(buildBrowserUrl\(/g) ?? []).length;
      return exits || unflagged || browser;
    })
    .map((f) => f.name);
}

test('the leak rule catches a classic exit with no menu item, an admin URL with no flag and a browser URL with no flag', () => {
  expect(classicLeaks([{ name: 'X.tsx', source: 'navigate(classicAdminHref(place));' }])).toEqual(['X.tsx']);
  expect(classicLeaks([{ name: 'X.tsx', source: "const u = buildViewUrl('admin', 'jobs');" }])).toEqual(['X.tsx']);
  expect(classicLeaks([{ name: 'X.tsx', source: 'const u = buildBrowserUrl({});' }])).toEqual(['X.tsx']);
  expect(classicLeaks([{ name: 'X.tsx', source: 'useMainMenu({ toClassic: () => navigate(classicAdminHref(place)) })' }])).toEqual([]);
  expect(classicLeaks([{ name: 'X.tsx', source: "withNextFlag(buildViewUrl('admin', e.path)); toObjectsUrl(buildBrowserUrl({}))" }])).toEqual([]);
});

test('src/next has no link to the classic interface but "Classic Interface"', () => {
  const files = readdirSync(NEXT)
    .filter((f) => /\.tsx?$/.test(f))
    .map((name) => ({ name, source: readFileSync(join(NEXT, name), 'utf8') }));
  expect(classicLeaks(files)).toEqual([]);
});

// The marked classic link is gone with the last classic page: a new classic-only function must be ported, not linked.
test('no source file names the removed classic-link helpers', () => {
  const ROOT = join(__dirname, '..');
  const off = readdirSync(ROOT, { recursive: true, encoding: 'utf8' })
    .filter((f) => /\.tsx?$/.test(f) && !f.includes('__tests__'))
    .filter((f) => /\b(classicPage|CLASSIC_NOTE|withClassicFlag)\b/.test(readFileSync(join(ROOT, f), 'utf8')));
  expect(off).toEqual([]);
});

// A view address built beside the two builders drops the interface flag: the user lands in the classic interface.
test('src/next builds view addresses only in settingsNav.ts and docsView.ts, and links no other page', () => {
  const files = readdirSync(NEXT).filter((f) => /\.tsx?$/.test(f));
  const builds = files.filter((f) => !['settingsNav.ts', 'docsView.ts'].includes(f) && /buildViewUrl\(/.test(readFileSync(join(NEXT, f), 'utf8')));
  expect(builds).toEqual([]);
  const literal = files.filter((f) => /(?:href|to)[=:]\s*[{]?\s*['"`]\/_\/(?!api|screenshots)/.test(readFileSync(join(NEXT, f), 'utf8')));
  expect(literal).toEqual([]);
});

// One focus ring per field: an input (HTML or react-aria) inside a drawn field leaves its ring to that field.
test('every text input of src/kit and src/next is a field control or marks its ring as the parent one', () => {
  const off: string[] = [];
  for (const dir of [NEXT, join(__dirname, '..', 'kit')]) {
    for (const f of readdirSync(dir).filter((n) => n.endsWith('.tsx'))) {
      for (const m of readFileSync(join(dir, f), 'utf8').matchAll(/<[iI]nput\b[^>]*>/g)) {
        if (!/data-focus-ring="parent"|kit-field__control|type="(checkbox|radio)"/.test(m[0])) off.push(`${f}: ${m[0].replace(/\s+/g, ' ').slice(0, 80)}`);
      }
    }
  }
  expect(off).toEqual([]);
});

// One form-dialog style and one validation model (N1, N3): fields live in an ActionDialog with boxed rows,
// its action is off until the form is valid, and an error shows only after the user touched the field.
const FIELD = /<(EntryRow|SelectRow|RadioRows|CheckRows|SwitchRow|S3Rows|Checkbox|SegmentedControl|input|select|textarea)\b/;
function formDialogDefects(file: string, src: string): string[] {
  const off: string[] = [];
  for (const m of src.matchAll(/<Dialog\b[\s\S]*?(?:<\/Dialog>|\/>)/g)) {
    if (FIELD.test(m[0])) off.push(`${file}: a Dialog holds a field (use ActionDialog)`);
    if (/\brole=/.test(m[0].split('>')[0])) off.push(`${file}: a Dialog sets its role`);
  }
  for (const m of src.matchAll(/<ActionDialog\b[\s\S]*?<\/ActionDialog>/g)) {
    const action = /action=\{\{[\s\S]*?\}\}\s*\n?\s*>/.exec(m[0])?.[0] ?? '';
    if (FIELD.test(m[0]) && action && !/isDisabled:/.test(action)) off.push(`${file}: a form ActionDialog never disables its action`);
  }
  if (/\bsetTried\(|\btried\b/.test(src)) off.push(`${file}: validates on submit (use useTouched)`);
  return off;
}

test('the form-dialog guard catches a field in a Dialog, an action that never turns off, and submit-time errors', () => {
  expect(formDialogDefects('x', '<Dialog isOpen title="T"><EntryRow label="A" /></Dialog>')).toEqual(['x: a Dialog holds a field (use ActionDialog)']);
  expect(formDialogDefects('x', '<Dialog isOpen role="dialog" title="T"><p>Sure?</p></Dialog>')).toEqual(['x: a Dialog sets its role']);
  expect(formDialogDefects('x', "<ActionDialog title=\"T\" action={{ label: 'Add', onPress: add }}>\n<EntryRow label=\"A\" /></ActionDialog>")).toEqual(['x: a form ActionDialog never disables its action']);
  expect(formDialogDefects('x', 'const [tried, setTried] = useState(false);')).toEqual(['x: validates on submit (use useTouched)']);
  expect(formDialogDefects('x', "<ActionDialog title=\"T\" action={{ label: 'Add', onPress: add, isDisabled: !valid }}>\n<EntryRow label=\"A\" /></ActionDialog>")).toEqual([]);
});

test('src/next: every dialog with fields is an ActionDialog whose action waits for a valid form', () => {
  const off = readdirSync(NEXT)
    .filter((f) => f.endsWith('.tsx'))
    .flatMap((f) => formDialogDefects(f, readFileSync(join(NEXT, f), 'utf8')));
  expect(off).toEqual([]);
});

/** Tags that truncate their text (`data-truncate`) with no `title` that shows the full text on hover. */
function truncationsWithoutTitle(src: string): string[] {
  return [...src.matchAll(/<[A-Za-z][^<>]*?data-truncate[^<>]*>/g)].map((m) => m[0]).filter((tag) => !/\btitle=/.test(tag));
}

test('the truncation guard catches a cut text with no title', () => {
  expect(truncationsWithoutTitle('<span className="kit-truncate" data-truncate="">{name}</span>')).toHaveLength(1);
  expect(truncationsWithoutTitle('<span className="kit-truncate" data-truncate="" title={name}>{name}</span>')).toEqual([]);
});

test('src/kit and src/next: every truncated text shows in full on hover', () => {
  const off = ['kit', 'next'].flatMap((dir) =>
    readdirSync(join(__dirname, '..', dir))
      .filter((f) => f.endsWith('.tsx'))
      .flatMap((f) => truncationsWithoutTitle(readFileSync(join(__dirname, '..', dir, f), 'utf8')).map((t) => `${dir}/${f}: ${t}`)),
  );
  expect(off).toEqual([]);
});

test('src/next turns a failure into words only through failureText (it says what to do next)', () => {
  const off = readdirSync(NEXT)
    .filter((f) => /\.tsx?$/.test(f) && f !== 'errorText.ts')
    .filter((f) => /\bplainError\(/.test(readFileSync(join(NEXT, f), 'utf8')));
  expect(off).toEqual([]);
});

// "No value" is one mark, NO_VALUE ("—"), in every table and pane: no other dash, no empty cell.
function noValueOffences(source: string): string[] {
  return [...source.matchAll(/['"`](—|–)['"`]|render: \([^)]*\) => [^\n]*\? ''/g)].map((m) => m[0]);
}
test('the no-value guard catches a dash literal and an empty cell', () => {
  expect(noValueOffences("render: (r) => (r._isFolder ? '' : x)")).toHaveLength(1);
  expect(noValueOffences("join(', ') || '–'")).toHaveLength(1);
  expect(noValueOffences("r._isFolder ? NO_VALUE : x")).toEqual([]);
});
test('src/next writes "no value" only as NO_VALUE', () => {
  const off = readdirSync(NEXT)
    .filter((f) => /\.tsx?$/.test(f))
    .flatMap((f) => noValueOffences(readFileSync(join(NEXT, f), 'utf8')).map((hit) => `${f}: ${hit}`));
  expect(off).toEqual([]);
});

/** A running action that is disabled: the button drops focus to the page (isPending keeps it). */
function busyDisables(source: string): string[] {
  return [...source.matchAll(/isDisabled(?:=\{|: )[^,}\n]*\b(busy|saving|pending|running)\b/g)].map((m) => m[0]);
}
test('the busy guard catches a button disabled while its work runs', () => {
  expect(busyDisables('action={{ label: "Add", isDisabled: !valid || busy }}')).toHaveLength(1);
  expect(busyDisables('<Button isDisabled={busy}>')).toHaveLength(1);
  expect(busyDisables('action={{ label: "Add", isDisabled: !valid, isPending: busy }}')).toEqual([]);
});
test('src/kit and src/next: a running action keeps its focus (isPending, not isDisabled)', () => {
  const off = ['kit', 'next'].flatMap((dir) =>
    readdirSync(join(__dirname, '..', dir))
      .filter((f) => /\.tsx$/.test(f))
      .flatMap((f) => busyDisables(readFileSync(join(__dirname, '..', dir, f), 'utf8')).map((hit) => `${dir}/${f}: ${hit}`)),
  );
  // Dialog's Cancel: focus is on the running action, never on Cancel.
  expect(off).toEqual(['kit/Dialog.tsx: isDisabled={busy']);
});

test('src/kit and src/next: only the kit Dialog picks alertdialog, and only for a confirmation', () => {
  const hits = ['kit', 'next'].flatMap((dir) =>
    readdirSync(join(__dirname, '..', dir))
      .filter((f) => /\.tsx?$/.test(f))
      .flatMap((f) => [...readFileSync(join(__dirname, '..', dir, f), 'utf8').matchAll(/role=(?:"alertdialog"|'alertdialog'|\{[^}\n]*alertdialog[^}\n]*\})/g)].map((m) => `${dir}/${f}: ${m[0]}`)),
  );
  expect(hits).toEqual(["kit/Dialog.tsx: role={actionLabel ? 'alertdialog' : 'dialog'}"]);
});

// The sign-in settings handle secrets (a password, a SigV4 secret, a client secret): never in storage, a log, a URL or a toast.
const SECRET_PAGES = ['CredentialsPage.tsx', 'CredentialsDialogs.tsx', 'credentialsView.ts', 'ExternalAuthPage.tsx', 'ExternalAuthDialogs.tsx', 'externalAuthView.ts'];
const SECRET_NAME = /\b\w*(secret|password)\w*\b/i;
/** Code only: quoted text out, a template literal keeps only its ${…} parts. */
const codeOf = (args: string) => args.replace(/'(?:[^'\\\n]|\\.)*'|"(?:[^"\\\n]|\\.)*"/g, "''").replace(/`(?:[^`\\]|\\.)*`/g, (t) => (t.match(/\$\{[^}]*\}/g) ?? []).join(' '));
/** The argument text of each call of `name`, up to its matching parenthesis. */
function callArgs(source: string, name: string): string[] {
  return [...source.matchAll(new RegExp(`\\b${name}\\(`, 'g'))].map((m) => {
    let depth = 1;
    let i = m.index + m[0].length;
    const start = i;
    for (; i < source.length && depth > 0; i++) depth += source[i] === '(' ? 1 : source[i] === ')' ? -1 : 0;
    return source.slice(start, i - 1);
  });
}
function secretLeaks(source: string): string[] {
  const sinks = [...source.matchAll(/\b(localStorage|sessionStorage|writeStorage|console\.\w+|withParams|history\.\w+|navigate\(|URLSearchParams|location\.\w+\s*=)/g)].map((m) => m[1]);
  const toasts = callArgs(source, 'toast').filter((args) => SECRET_NAME.test(codeOf(args))).map(() => 'toast(secret)');
  const urls = [...source.matchAll(/`[^`]*[?&][\w-]+=\$\{([^}]*)\}[^`]*`|encodeURIComponent\(([^)]*)\)/g)].filter((m) => SECRET_NAME.test(m[1] ?? m[2])).map(() => 'url(secret)');
  return [...sinks, ...toasts, ...urls];
}
test('the secret guard catches storage, a log, navigation, URL parameters, and a secret value in a toast', () => {
  expect(secretLeaks("localStorage.setItem('k', secret); console.log(secret); navigate(withParams(href, { s: secret }))")).toEqual(['localStorage', 'console.log', 'navigate(', 'withParams']);
  expect(secretLeaks('new URLSearchParams({ s }); location.href = x;')).toEqual(['URLSearchParams', 'location.href =']);
  expect(secretLeaks('toast({ title: `Saved ${form.secret}` }); toast({ title: clientSecret })')).toEqual(['toast(secret)', 'toast(secret)']);
  expect(secretLeaks('fetch(`/x?k=${newPassword}`); fetch(`/y/${encodeURIComponent(form.secret)}`)')).toEqual(['url(secret)', 'url(secret)']);
  // Words in a toast are not a secret value.
  expect(secretLeaks("toast({ title: 'Admin password changed' }); toast({ title: `Secret of ${name} saved` })")).toEqual([]);
});
test('src/next: the sign-in settings write no secret to storage, a log, a URL or a toast', () => {
  const off = SECRET_PAGES.flatMap((f) => secretLeaks(readFileSync(join(NEXT, f), 'utf8')).map((hit) => `${f}: ${hit}`));
  expect(off).toEqual([]);
});

// ONE rule for a review-then-apply dialog: the review is frozen and the write sends exactly that copy (reviewedWrite.ts).
const DRY_RUNS_AND_DOCUMENT_WRITES = /\b(validateSection|validateConfigYaml|validateFullIamYaml|applyConfigYaml|applyFullIamYaml)\(/;
// BackendsPage asks the validator whether Make Default needs a confirmation; the one write has a fixed body.
const DRY_RUN_PROBES = ['BackendsPage.tsx'];

/** The files of src/next (not tests) that break the review-then-apply rule. */
function reviewRuleBreaks(files: Array<{ name: string; source: string }>): string[] {
  return files
    .filter((f) => f.name !== 'reviewedWrite.ts' && !DRY_RUN_PROBES.includes(f.name))
    .filter((f) => DRY_RUNS_AND_DOCUMENT_WRITES.test(f.source) || (/label: 'Back'/.test(f.source) && !/useReviewed(Write|Document|SettingsYaml|IamYaml)\b/.test(f.source)))
    .map((f) => f.name);
}

test('the review rule catches a dialog that validates and applies by itself, and a Back step with no shared hook', () => {
  expect(reviewRuleBreaks([{ name: 'X.tsx', source: 'const plan = await validateSection(s, body);' }])).toEqual(['X.tsx']);
  expect(reviewRuleBreaks([{ name: 'X.tsx', source: 'await applyConfigYaml(yaml)' }])).toEqual(['X.tsx']);
  expect(reviewRuleBreaks([{ name: 'X.tsx', source: "cancel={{ label: 'Back', onPress: back }}" }])).toEqual(['X.tsx']);
  expect(reviewRuleBreaks([{ name: 'X.tsx', source: "useReviewedWrite<S>('storage', f, w); cancel={{ label: 'Back' }}" }])).toEqual([]);
  expect(reviewRuleBreaks([{ name: 'reviewedWrite.ts', source: 'validateSection(' }])).toEqual([]);
});

/** Files whose review builder ignores the read: it takes no argument, and the file is not the patch dialog. */
function blindReviewBuilders(files: Array<{ name: string; source: string }>): string[] {
  return files
    .filter((f) => f.name !== 'SectionChangeDialog.tsx' && /\bflow\.review(<[^(]*>)?\(\s*\(\s*\)\s*=>/.test(f.source))
    .map((f) => f.name);
}

test('a review builder reads the server state it was given, never page-cached values', () => {
  expect(blindReviewBuilders([{ name: 'X.tsx', source: 'flow.review(() => ({ body }))' }])).toEqual(['X.tsx']);
  expect(blindReviewBuilders([{ name: 'X.tsx', source: 'flow.review<A, B>(() => ({ body }))' }])).toEqual(['X.tsx']);
  expect(blindReviewBuilders([{ name: 'X.tsx', source: 'flow.review(({ section }) => ({ body }))' }])).toEqual([]);
  expect(blindReviewBuilders([{ name: 'SectionChangeDialog.tsx', source: 'flow.review(() => ({ body }))' }])).toEqual([]);
  const files = readdirSync(NEXT)
    .filter((f) => /\.tsx?$/.test(f))
    .map((name) => ({ name, source: readFileSync(join(NEXT, name), 'utf8') }));
  expect(blindReviewBuilders(files)).toEqual([]);
});

test('every src/next dialog with a review step runs on reviewedWrite.ts', () => {
  const files = readdirSync(NEXT)
    .filter((f) => /\.tsx?$/.test(f))
    .map((name) => ({ name, source: readFileSync(join(NEXT, name), 'utf8') }));
  expect(reviewRuleBreaks(files)).toEqual([]);
});

// A fallback is reached only when the proxy answered (a refusal or a 5xx with no text) or the cause is unknown; "no answer" has its own sentence.
test('no page names "did not answer" as the fallback of a failure it shows', () => {
  const off = readdirSync(NEXT)
    .filter((f) => /\.tsx?$/.test(f))
    .filter((f) => /failureText\([^\n]*'The proxy did not answer'/.test(readFileSync(join(NEXT, f), 'utf8')));
  expect(off).toEqual([]);
});

// Selecting rows must not move a column: a column that depends on selection keeps its cell (MenuGap), it is never dropped.
test('no table of src/next drops a column while rows are selected', () => {
  const off = readdirSync(NEXT)
    .filter((f) => /\.tsx$/.test(f))
    .filter((f) => /\.\.\.\((selecting|selectionMode)\s*\?\s*\[\]/.test(readFileSync(join(NEXT, f), 'utf8')));
  expect(off).toEqual([]);
});

// One term for starting a rule: the action is Run Now whatever the state of the rule (the proxy runs an off rule once, and the button still says Run Now).
test('no UI source and no product doc calls Run Now "Run once"', () => {
  const ui = join(__dirname, '..');
  const docs = join(__dirname, '..', '..', '..', '..', '..', 'docs', 'product');
  const read = (root: string) =>
    readdirSync(root, { recursive: true, encoding: 'utf8' })
      .filter((f) => /\.(tsx?|md)$/.test(f) && !f.includes('__tests__') && !f.endsWith('changelog.md'))
      .filter((f) => /Run once|Run Once/.test(readFileSync(join(root, f), 'utf8')))
      .map((f) => join(root, f));
  expect([...read(ui), ...read(docs)]).toEqual([]);
});

// Every toggle that opens the sidebar drawer is the kit's DrawerToggle, which carries aria-expanded.
test('the sidebar drawer is opened only by the kit DrawerToggle', () => {
  const off = readdirSync(NEXT)
    .filter((f) => /\.tsx$/.test(f))
    .filter((f) => /icon="side"/.test(readFileSync(join(NEXT, f), 'utf8')));
  expect(off).toEqual([]);
});

// A scan snapshot is a past count: a size line reads the running counter (`counterOf`), or marks the snapshot with ≈ and its age.
const SNAPSHOT_READS = /summaryFromScan|\boriginalBytes\b|\blast_scan_at\b|[\w)\]]\??\.scan\b/;
const SNAPSHOT_READERS = new Set(['objectsView.ts', 'dashboardView.ts']);

test('the snapshot rule catches a read of a scan and passes the counter and the queue', () => {
  expect(SNAPSHOT_READS.test('const s = usage.scan;')).toBe(true);
  expect(SNAPSHOT_READS.test('u?.scan ?? null')).toBe(true);
  expect(SNAPSHOT_READS.test('summaryFromScan(x)')).toBe(true);
  expect(SNAPSHOT_READS.test('counterOf(counters[bucket])')).toBe(false);
  expect(SNAPSHOT_READS.test('[...scan.queue.slice(0, 1)]')).toBe(false);
});

test('src/next reads a scan snapshot only in objectsView.ts (≈ and age) and dashboardView.ts (the counter first)', () => {
  const off = readdirSync(NEXT)
    .filter((f) => /\.tsx?$/.test(f) && !SNAPSHOT_READERS.has(f))
    .filter((f) => SNAPSHOT_READS.test(readFileSync(join(NEXT, f), 'utf8')));
  expect(off).toEqual([]);
});

// The Dashboard's section titles share the 12 px inset of the page head and the group titles; a figure has one style (UX r7 #21).
test('the Dashboard section head keeps the 12 px title inset and no figure has a small variant', () => {
  const css = readFileSync(join(NEXT, 'next.css'), 'utf8');
  expect(/\.next-board__head \{[^}]*padding-inline: 12px;/.test(css)).toBe(true);
  expect(css).not.toContain('next-figure__small');
  expect(/\.next-figure--wide dd \{[^}]*font-size: 20px;/.test(css)).toBe(true);
  expect(readFileSync(join(NEXT, 'DashboardPage.tsx'), 'utf8')).not.toContain('next-figure__small');
});

// A caption below a box belongs to its last row: a box of two or more fields says each field's help in its row (`help`), and what the whole box is above it (`intro`).
const FIELD_TAG = /<(?:EntryRow|TextAreaRow|SelectRow)\b/g;
const ROW_TAG = /<(?:EntryRow|TextAreaRow|SelectRow|SwitchRow|RadioRows|CheckRow|CheckRows|PropertyRow|ActionRow|ButtonRow|LinkRow|EmptyRow|ExpanderRow)\b/;

/** The boxes of a source text that hold two or more field rows and carry a `caption`. */
function captionedFieldBoxes(source: string): number[] {
  const hits: number[] = [];
  for (const m of source.matchAll(/<BoxedGroup\b[\s\S]*?<\/BoxedGroup>/g)) {
    const first = m[0].search(ROW_TAG);
    const head = first < 0 ? m[0] : m[0].slice(0, first);
    if (/\bcaption=/.test(head) && (m[0].match(FIELD_TAG) ?? []).length >= 2) hits.push(source.slice(0, m.index).split('\n').length);
  }
  return hits;
}

test('the guard finds a captioned box of two fields and passes help and intro', () => {
  const bad = '<BoxedGroup caption={x}>\n<EntryRow label="Name" />\n<EntryRow label="Description" />\n</BoxedGroup>';
  expect(captionedFieldBoxes(bad)).toEqual([1]);
  expect(captionedFieldBoxes('<BoxedGroup intro="x">\n<EntryRow label="A" help="h" />\n<SelectRow title="B" />\n</BoxedGroup>')).toEqual([]);
  expect(captionedFieldBoxes('<BoxedGroup caption="x">\n<EntryRow label="A" />\n<SwitchRow title="B" />\n</BoxedGroup>')).toEqual([]);
});

test('no box of src/next holds two fields under one caption', () => {
  const off = readdirSync(NEXT)
    .filter((f) => /\.tsx$/.test(f))
    .flatMap((f) => captionedFieldBoxes(readFileSync(join(NEXT, f), 'utf8')).map((line) => `${f}:${line}`));
  expect(off).toEqual([]);
});
