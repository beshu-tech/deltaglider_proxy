# Site design language

The marketing site is one picture book. This page is the short spec. The plan
is `docs/plan/site-storybook-restyle.md`. The live sheet of every token and
component is `/design/system` (it has a `noindex` tag and is not in the
sitemap or the navigation).

## Paper, ink and colour

- `marketing/src/styles/theme.css` is the only file with colour literals. The
  `--sb-*` primitives are the palette of the drawings. The role tokens point at
  them, and every stylesheet and component reads only role tokens.
- Day paper is the default. Night is `[data-theme='dark']`: the page, the text
  and the card colours go warm dark brown, and the drawings stay lit paper. The
  header toggle stores the choice under `dgp-theme`.
- Surfaces: `--paper`, `--paper-deep` (every second spread), `--paper-white`
  (cards, tables, inputs). Text: `--ink`, `--ink-soft` (captions).
- Colour means one thing. Teal is DeltaGlider and a saving. Tomato is cost and
  risk. Mustard is "look here". Kraft is a full copy. Denim is a second data
  series.
- Bright fills (`--teal`, `--tomato`, `--mustard`, `--kraft`, `--denim`) are
  never text on paper. Text and links use `--teal-ink`, `--tomato-ink`,
  `--mustard-ink` and `--denim-ink`. Text on a fill uses `--on-bright`,
  `--on-denim`, `--on-teal-ink` or `--on-tomato-ink`.
- Washes (`--teal-wash` and the others) are solid pale fills behind text.

## Line and depth

- Every card, button, input, table and code panel has one ink border of
  `--border-w` (2.5 px).
- Corners use the uneven radius tokens `--r-sm` and `--r-md`. No pill radius, no
  other radius value (a circle, `50%`, is the only exception).
- `--rule` is a hairline for the dividers between rows inside an inked table.
  It is never the border of a card, a button or an input.
- Depth is a hard offset shadow (`--shadow-sm`, `--shadow`, `--shadow-lg`) with
  no blur. Nothing glows, nothing is translucent, nothing has a gradient.
- Only taped items (`Photo`, `StickyNote`) and drawings tilt, by at most 1.5
  degrees. Text blocks never tilt.

## Type

| Role | Font | Token |
|---|---|---|
| Headlines | Fraunces (soft axis) | `--font-display` |
| Body, 17 px | Nunito | `--font-sans` |
| Labels and captions | Patrick Hand | `--font-hand` |
| Code | JetBrains Mono | `--font-mono` |

All four are self-hosted under `marketing/public/fonts/` and load with
`font-display: swap`. Running text is never under 16 px. Tracking is never
negative.

## Kit

The kit is in `marketing/src/components/kit/`: `Spread`, `Chapter`, `Button`,
`Bubble`, `StickyNote`, `PriceTag`, `Signpost`, `Ledger`, `Chalkboard`,
`Photo`, `Stamp`, `BigNumber`, `ScaleBars` and `Band`. Each one reads only role tokens.
Two kit components lay out a chapter. `Band` is a full-width chapter on paper
or deeper paper (`shell={false}` when the content brings its own `.shell`);
inside it `.band-pair` puts words beside a picture and `.band-wide` adds a
full-width block below. `Spread` is the two-slot form (words and `picture`
slot, `flip` swaps the sides). Pages never define their own band.

Page-level helpers outside the kit each serve one section and are built from
the kit: `HeroStory`, `StorageScale` (with `ScaleChart`), `ControlPlane`,
`DropIn`, `HomeShots`, `DemoVideo` and `QuickstartTerminal` (home);
`WorkloadFitTable`, `CompressionResultsTable` and `MechanismExplanation`
(tables and figures); `TestimonialsBlock` and `CustomerSegmentBlock` (quotes).
A helper that two pages need moves into the kit.

Code and terminals are chalkboards: ink brown with chalk text, the same in both
themes (the shiki theme in `lib/highlight.ts` matches `--board`).

## Brand art

The social image (`public/og-default.jpg`, 1200 by 630), the video poster
(`public/deltaglider-demo-poster.jpg`) and the favicon PNGs and ICO are drawn
by `src/pages/design/brand.astro` with the same cast components, and by
`public/favicon.svg`. Run `npm run render:brand` (needs Playwright and a running
preview, see the header of `scripts/render-brand.mjs`) after a change to either
source, and commit the output.

## Motion

Only the small drawing loops and the button press (the shadow closes). No hover
lifts. `prefers-reduced-motion` stops everything.

## Guards

`marketing/src/lib/styleGuards.test.ts` fails on blur, gradients, glow shadows,
text under 16 px, negative tracking, a text pair under 4.5:1 in either theme, a
Google Fonts request and an undefined `var(--x)`. `designSystem.test.ts` keeps
colour literals in `theme.css`.
