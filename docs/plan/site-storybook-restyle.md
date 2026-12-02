# Site restyle: the whole website as one picture book

Date: 2026-12-02. Scope: `marketing/` (all pages, the docs chrome, header,
footer, social image). Status: plan, nothing built yet.

## 1. The problem

The site has two visual languages that fight each other.

- **The drawings** are warm: cream paper, one brown ink line, flat colour,
  two characters with feelings.
- **The chassis** is a 2023 SaaS template: slate and navy, neon cyan, a
  fuchsia accent, a glass header, glow shadows, hairline cards, pill badges,
  icon tiles. `global.css` states the goal in its first comment: "Premium,
  sleek dark mode with glassmorphism… Inspiration: tailscale, supabase,
  linear."

The drawings are cream islands in a cold sea. The review (every page, 1280 px,
light and dark) found these defects:

| # | Defect | Where |
|---|---|---|
| 1 | Dark navy is the default theme. The paper panels look pasted on. | all pages |
| 2 | Glass and glow: `backdrop-filter` (5 files), gradients (6 files), blurred shadows, `--shadow-glow`. | header, hero, cards, calculator |
| 3 | Cold type: Manrope with negative tracking (11 files). Body text is grey, and 129 rules set text under 14.5 px. | all pages |
| 4 | The page explains with tables, bullet walls and icon tiles. The pictures stop after the hero. | home (6 feature tiles, fit table, FAQ cards), encryption (4 bullet walls), pricing (plans, 13 FAQ), build artifacts |
| 5 | The hero carries five text blocks under the headline. The reader cannot find the one message. | home |
| 6 | The home page has 11 sections of equal weight. There is no story order. | home |
| 7 | The data figures (bar chart, fit figure, calculator chart, results tables) use the cold palette with a magenta bar. | home, pricing, build artifacts, case study |
| 8 | Product screenshots load as empty grey boxes until scrolled, and they show the dark navy admin UI. | home, docs |
| 9 | Fonts load from Google. The site tells a third party who reads it. | all pages |

## 2. The target: one rule

**The page is the book.** The paper, the ink line and the palette of the
drawings become the paper, the borders and the palette of the site. A drawing
is then a part of the page, not a sticker on it.

Three tests decide every design choice:

1. **Squint test.** A section at 50% zoom tells its point from the picture
   and the heading alone.
2. **Feeling test.** Each section names the feeling it answers (worry about
   the bill, fear of corrupt files, doubt about lock-in, relief). A character
   shows that feeling.
3. **Honesty test.** Every number in a picture is a number the page states.
   Playful pictures, sober words: copy stays plain and exact.

## 3. Design language

### 3.1 Paper, ink, colour

The `--sb-*` palette becomes the site palette. UI roles point at it.

| Role | Token | Value | Use |
|---|---|---|---|
| Page | `--paper` | `#f7edda` | page background |
| Page, alternate | `--paper-deep` | `#ead8b6` | every second spread |
| Card | `--paper-white` | `#fffaf0` | cards, tables, inputs |
| Ink | `--ink` | `#2b211c` | all text, all borders (13.5:1 on paper) |
| Good, DeltaGlider | `--teal` / `--teal-ink` | `#2a9d8f` / `#17695f` | fills / text and links (5.6:1) |
| Cost, plain bucket, warning | `--tomato` / `--tomato-ink` | `#e4572e` / `#b23a16` | fills / text (5.2:1) |
| Highlight | `--mustard` | `#f2b33d` | marker underline, stars, the one emphasis of a view |
| A full copy | `--kraft` | `#dba66a` | bars and boxes that mean "stored whole" |
| Neutral accent | `--denim` | `#3d5a80` | secondary data series |

Measured: teal and tomato as text on paper are 2.9:1 and 3.2:1, so they are
fill colours only. Text uses the `-ink` variants. On a teal or tomato fill the
label is ink (4.7:1 and 4.3:1 at bold 16 px or larger) or the fill uses the
`-ink` variant with white text (6.3:1). A contrast test guards every pair.

Colour means one thing everywhere: teal is DeltaGlider and a saving, tomato is
cost and risk, kraft is a full copy, mustard is "look here". Cyan, fuchsia and
slate go away.

### 3.2 Line, shape, depth

- One ink border, 2.5 px, on every card, button, input, table and code panel.
- Corners are slightly uneven (a hand-cut look) through one irregular
  `border-radius` token set. No SVG filter on HTML boxes: it blurs text and is
  slow in Safari. The wobble filter stays inside the SVG drawings.
- Depth is a hard ink shadow, offset 4 to 6 px, no blur. Nothing glows,
  nothing is translucent, nothing has a gradient.
- Only drawings and "taped" items (photos, sticky notes) tilt, by at most
  1.5 degrees. Text blocks never tilt.
- Section breaks are a hand-drawn ground line with grass tufts (the one from
  the hero), not a hairline rule.

### 3.3 Type

| Role | Font | Notes |
|---|---|---|
| Headlines | Fraunces (variable, soft and "wonk" axes) | warm storybook serif; also the headline font of the product's `editorial` theme |
| Body | Nunito | round terminals match the round line caps of the drawings; 17 px base, ink colour |
| Notes, captions, labels in drawings | Patrick Hand | hand lettering; never for a paragraph |
| Code | JetBrains Mono | unchanged |

Rules: body text is never under 16 px and never grey on paper (one muted ink
at 7:1 for captions). No negative tracking. One marker-underlined phrase per
headline at most. All four fonts are self-hosted and subset.

### 3.4 Components (the kit)

Each one replaces a cold pattern and carries a metaphor.

| New component | Replaces | Metaphor |
|---|---|---|
| `Spread` | `.section` / `.section-alt` bands | two facing pages: words on one, picture on the other; the sides alternate |
| `Chapter` label ("1. The bill") | pill eyebrow with a dot | chapters of a book |
| `Button` | flat cyan button, ghost button | a wooden block: ink border, hard shadow, the shadow closes on press |
| `Bubble` | FAQ cards, objection quote box | Pip asks in a speech bubble, Delta answers |
| `StickyNote` | tip and callout boxes | a note stuck on the page |
| `PriceTag` | pricing plan rows | a paper tag on a string |
| `Signpost` | "Next step" link rows | the signpost prop: two or three arms, each a destination |
| `Ledger` | bordered data tables | ruled ledger paper; a verdict cell shows a small Delta face (happy, worried), with the word beside it |
| `Chalkboard` | dark code and terminal panels | a board in ink brown with chalk-white text; the same in both themes |
| `Photo` | screenshot tiles with soft shadow | a photo taped to the page, with a hand-written caption |
| `Stamp` | status pills ("Complete", "Excellent") | a rubber stamp |
| `BigNumber` | mono stat blocks ("61,400%") | hand-lettered figure with a marker underline |
| `ScaleBars` | cold bar charts | kraft boxes against teal slices, drawn to scale, storybook paint |

The Glyph icon tiles go away. A feature gets a small scene (160 × 130) or
nothing.

### 3.5 Themes

Paper by day is the default. Night stays as an option: the room is dark
(warm ink brown, not navy) and the drawings stay lit paper, like a book under
a lamp. Night changes only the page, the text and the card colours.

### 3.6 Motion

Only the small loops that exist (wobble, steam, scarf flutter), and the button
press. No hover lifts, no parallax, no scroll effects. `prefers-reduced-motion`
stops all of it.

## 4. Narrative: every page is one story

Story beats, in this order: the worry, the turn, the proof, the honest catch,
the next step. One picture or one number per section, a heading that states
the claim, at most three sentences before the detail.

### Home (11 sections become 8 chapters)

| Chapter | Feeling | Content | Visual |
|---|---|---|---|
| Hero | "My bucket grows and I pay for the same bytes again" | headline, one sentence, the docker command, two buttons | the two pages (exists) |
| 1. The trick | curiosity | one copy plus the changes | `ScaleBars`: ten kraft boxes against one box and nine slices, to scale |
| 2. You get your file back | fear of corruption | the read path and the SHA-256 check | read-path scenes (exist) |
| 3. Will it work on my files? | doubt | the fit table as five rows with a Delta face; the format lookup | Delta sorting boxes into "delta well" and "stored whole" piles |
| 4. What you change | fear of effort and lock-in | one line of config; verified reads, one binary, no lock-in | Pip turns one arm of a signpost |
| 5. The catch | suspicion | slower uploads, same downloads, one more service | stopwatch scene |
| 6. What else Delta does | "is that all?" | six jobs, each one a small scene (key, padlock, wheelbarrow, calendar, belt, laptop) | six scenes replace six icon tiles |
| 7. See it, ask it | proof | screenshots as taped photos, the video, the five questions as bubbles | `Photo`, `Bubble` |
| 8. What you pay | relief | free to 15 TB, one flat plan | piggy panel (exists) |

Moved out of the hero: the feature sentence (to chapter 6) and the "in
production" paragraph (to chapter 7 as one taped note with the 1.71 TB to
134 GB figure).

### Other pages

| Page | Change |
|---|---|
| How it works | Already a story. Restyle only: `Chalkboard` for the bucket listing; "Where it does not help" as three boxes with a worried Delta. |
| Build artifacts | `BigNumber` for 61,400%. The speed table becomes a `Ledger` with a stopwatch scene. The results table gets stamps. The five migration steps become a path with five small scenes. |
| Encryption | Four bullet walls become four spreads: how it works (key-custody scenes exist), custody (Pip keeps the key), "What we don't claim" (three crossed-out badges, plain words), the four-week evaluation as a calendar path. The sidebar becomes taped reference notes. Tone stays sober: this page sells to security teams. |
| Pricing | The calculator becomes a bill: inputs on a form sheet, the result on the torn-paper `Bill` with the saving in teal. The provider chart uses `ScaleBars`. Plans are four `PriceTag`s. The 13 FAQ entries become `Bubble`s in three groups (licence, counting, cost). The two long legal sections stay plain text. |
| Support | Included items: three scenes replace three icon cards. The timeline becomes a calendar path with Pip walking it. "We don't do" lists keep plain crosses. Testimonials become taped notes. |
| Case study | A travel journal: the author's first-person text stays, the results table gets stamps, each pitfall is a `StickyNote` with a warning sign, the wheelbarrow panel opens it. |
| Case studies index | Journal cover card (exists), restyled. |
| 404 | Exists. Restyle the buttons. |
| Docs | Tools, not stories. Paper page, ink text, Fraunces headings, `Chalkboard` code, `StickyNote` callouts, `Ledger` tables, plain sidebar. The index page gets one small scene per group in place of the icon tiles. Reference and how-to pages get no characters (current rule, kept). Mermaid and shiki themes move to the paper palette. |
| Header | Solid paper, ink bottom line, no blur. Delta is the logo mark. The active link has a marker underline. |
| Footer | Pip and Delta wave on a ground line above the link columns. |
| Social image, favicon, video poster | Redrawn from the hero page one. |

## 5. Engineering

### 5.1 Tokens

`theme.css` stays the only file with colour literals. It shrinks: the brand
alpha tiers, glow, fade, scrim, glass and footer-gradient tokens go. The
`--sb-*` primitives stay as they are (the drawings read only those; the
`sb.test.ts` guard stays). UI role tokens (`--paper`, `--ink`, `--teal-ink`…)
point at the primitives. Old token names are deleted, not aliased, so a
missed consumer fails the build check instead of rendering cyan.

### 5.2 Guards (fix the class, not the site)

Added to `designSystem.test.ts`:

- No `backdrop-filter`, `blur(`, `gradient(`, or a `box-shadow` with a blur
  radius in any `.css` or `.astro` file.
- No font size under 16 px for running text (labels have one named token).
- No negative `letter-spacing`.
- Contrast: every text role on every surface role, in both themes, at 4.5:1.
- No `fonts.googleapis.com` in the build output.
- Every `var(--x)` read is defined (catches a deleted token).

### 5.3 Files

| File | Work |
|---|---|
| `styles/theme.css` (280 lines) | rewrite |
| `styles/global.css` (464) | rewrite: type, links, buttons, tables, code, sections |
| `styles/docs.css` (1110) | restyle; largest single file |
| `styles/calculator.css` (785) | restyle; highest risk, it has live behaviour |
| `styles/fitFigure.css`, `ScaleChart`, `StorageScale`, `CompressionResultsTable` | redraw as `ScaleBars` / `Ledger` |
| `SiteHeader`, `SiteFooter`, `BaseLayout`, `DocsLayout` | restyle; self-hosted fonts |
| `Glyph.astro` | delete after its six users move to scenes |
| `components/kit/` (new) | the 13 components of 3.4 |
| `pages/design/system.astro` (new, noindex) | the design sheet: every token and component, both themes |
| `lib/highlight.ts`, mermaid config | paper themes |
| `docs/dev/storybook-characters.md` | add the belt prop and the three newest panels |
| `docs/dev/site-design-language.md` (new) | the spec: section 3 of this plan, kept current |

### 5.4 New drawing work

About 20 scenes and 3 panels: six "jobs" scenes, three support scenes, five
migration-step scenes, four docs-group scenes, the sorting scene, the
stopwatch scene, the calendar path, the footer strip, the social image.
New poses: Pip `think` (hand on chin) and `point`; Delta `shrug`. All go on
the model sheet first.

## 6. Phases

Each phase ends with the gates (`vitest`, `astro check`, `astro build`), a
browser review of every changed page at 1280 px and 390 px in both themes,
then a push to `main`, which deploys.

| Phase | Deliverable | Result on the live site |
|---|---|---|
| 0. Design sheet | `/design/system`: tokens, fonts, the 13 components, day and night. No public page changes. | nothing visible; the review point for the look |
| 1. Foundation | new `theme.css` and `global.css`, fonts, header, footer, buttons, tables, code, guards | every page is on paper with ink type; layouts unchanged |
| 2. Home | the 8 chapters | the story page |
| 3. Pricing | bill calculator, price tags, bubbles | |
| 4. How it works, Build artifacts, Encryption | spreads, ledgers, paths | |
| 5. Support, case studies, 404 | paths, journal, notes | |
| 6. Docs | docs chrome, index scenes, code and diagram themes | |
| 7. Finish | social image, favicon, poster, screenshots retaken in the product's light `editorial` theme, dead CSS and tokens removed, spec docs current | |

Phase 1 is the only risky cut: between phase 1 and the page phases, old page
sections sit on the new paper. They stay readable (tokens carry the colours)
but look plain. Phases 2 to 6 are independent and can ship in any order.

## 7. Risks

| Risk | Answer |
|---|---|
| Storybook looks unserious to a security buyer | Sober words, exact numbers, plain legal and licence text, no characters on reference pages. The encryption page keeps its "what we don't claim" section in plain type. |
| Serif headlines and hand lettering hurt legibility | Hand lettering only for labels. Fraunces only at 20 px and larger. Size and contrast guards. |
| The calculator breaks | Restyle only; no change to `pricing.ts` or its tests. Check every input state in the browser. |
| Four font families slow the first paint | Self-host, subset to Latin, `font-display: swap`, preload the two above-the-fold files. Budget: under 150 KB of fonts. |
| A missed token renders unstyled | Old tokens are deleted and the "every var is defined" guard fails the build. |
| Night theme doubles the work | Night changes three surface roles and the text roles only. The drawings and the kit do not branch on the theme. |

## 8. Decisions taken (change any before phase 0)

1. Paper by day is the default; night stays as an option.
2. Fonts: Fraunces, Nunito, Patrick Hand, JetBrains Mono, self-hosted.
3. The primary button is teal (Delta's colour). Tomato always means cost.
4. Docs pages get the paper chrome but no characters outside explanation
   pages.
5. The home page loses three sections as separate blocks (their content moves
   into chapters 6 and 7); no claim or number is dropped.

## 9. Status

Phases 0 to 6 are done and committed (the design sheet, the foundation, and
every page). Phase 7 is done except the screenshots, which a separate piece of
work retakes.

Differences from the plan:

- The home page is a hero plus 8 chapters, as planned, but the chapters are
  built from `Band` (full-width chapter) and `Spread` (two-slot). The first
  draft had two copies of `Band` (`HomeBand` and `ProductBand`); they are one
  kit component now, so the kit has 14 components, not 13.
- Docs pages keep their own chrome in `docs.css`; only the paper, ink, tables
  and code were restyled (decision 4 of section 8).
- The social image, the video poster and the favicon are drawn by one internal
  page, `/design/brand`, from the cast components, and rendered by
  `npm run render:brand`. The poster is a drawing, not a frame of the video.
- `--rule` stays as the hairline between table rows. A card, a button or an
  input never uses it.
- A few tokens that nothing read any more were deleted (`--r-pill`,
  `--media-ink`, `--media-veil-strong`, `--media-button-bg`, `--doc-rule`), and
  so were two unused font files.
