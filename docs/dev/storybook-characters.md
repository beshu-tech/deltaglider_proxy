# Storybook characters

The website tells its story with two characters drawn like a children's picture
book. Every drawing comes from the components in
`marketing/src/components/storybook/`, so a character looks the same on every
page. The model sheet at `/design/characters` shows every pose, mood, prop and
colour. It is not linked from the site, it has a `noindex` tag, and the
sitemap leaves it out.

## The cast

**Pip, the engineer.** Pip is the reader's stand-in: the person who pays for the
bucket and feels the result.

- A big round head (radius 28) on a short pear-shaped body. The head is about
  two fifths of the standing height (150 units).
- Brown mop of hair with one spring curl on top. The curl is Pip's signature;
  never draw Pip without it.
- Teal jumper, denim trousers, tomato shoes, and a tomato scarf with mustard
  stripes. The loose end of the scarf moves with the pose and flutters when
  Pip panics.
- Mitten hands with no fingers.

**Delta, the proxy.** Delta is the DeltaGlider mark on legs: the brand polygon
at twice its size, in teal, with stick arms, stick legs and tomato shoes.
Delta does the work. It carries the slices (the deltas) that it makes.

## Construction rules

- One ink outline on every shape: `--sb-ink`, 3 units wide, round joins and
  caps. A limb is a wide ink stroke under a narrower colour stroke
  (`Limb.astro`).
- Flat colour inside the outline. No gradients and no soft shadows.
- The inked art goes through the `sb-wobble` filter, which makes the lines
  look hand-drawn. Text never goes through it, so it stays readable.
- A page is cream paper (`--sb-paper`) with the grain filter, an ink border
  and a hard ink shadow offset by 6 units. Pages may tilt by up to 1.5 degrees.
- Lettering uses Patrick Hand (`--sb-font`). `global.css` loads it on
  every page, self-hosted.
- The palette is the `--sb-*` tokens in `marketing/src/styles/theme.css`. It
  is the same in light and dark themes, because the pages are printed paper.
  Storybook components read no other colour.

## Poses and moods

A pose is a skeleton in `sb.ts`: hip, neck, head, tilt, two legs, two arms
(each a start, a bend and an end) and the path of the scarf. The body, the
limbs, the hands and the shoes are drawn from those points, so a new pose is
one new table entry.

| Pip pose | Use |
|---|---|
| `stand` | Neutral, introductions |
| `push` | Straining against something too big |
| `sit` | Relaxed, with a mug |
| `lift` | Holding something above the head (an upload) |
| `present` | Holding something out (the key) |
| `cheer` | Arms up, a win |
| `think` | Hand on the chin, head cocked: weighing a trade-off |
| `point` | One arm out to the side, at the thing shown (`flip` points right) |

| Delta pose | Use |
|---|---|
| `stand` | Neutral |
| `carry` | Holding a slice above the head (`DELTA_CARRY_Y`) |
| `wave` | Greeting |
| `hold` | One arm out with a tool (the magnifier) |
| `shrug` | Both hands up and out: "it depends" |

Every face is `Face.astro`, so a mood reads the same on Pip, Delta and the
weather.

| Mood | Eyes | Mouth | Extras |
|---|---|---|---|
| `calm` | Dots | Small smile | Cheeks |
| `happy` | Closed arcs | Open D | Cheeks |
| `proud` | Closed arcs, raised brows | Wide smile | Cheeks |
| `worried` | Dots, brows raised inside | Wavy line | Cheeks, sweat drops on Pip |
| `panic` | White rings with pupils, high brows | Open O | Sweat drops on Pip |

## Props and symbols

- **Box:** one full stored copy. Kraft carton, tape and a paper label with the
  version and the size.
- **Slice:** one delta. A thin teal bar, the colour of Delta.
- **Bill:** what the bucket costs. White paper with a torn edge, the total in
  tomato (bad) or teal (good).
- **Weather:** a worried rain cloud over a bad outcome, a smiling sun over a
  good one.
- **Pail:** an S3 bucket. It holds boxes and slices, or scrambled blocks when
  the bucket holds ciphertext.
- **Laptop:** the S3 client. **Key, padlock:** encryption. **Magnifier and
  tick:** the SHA-256 check. **Signpost:** the choice between a delta and a
  whole file. **Question marks:** someone who cannot read the data, or a
  page that is not there.
- **Wheelbarrow:** a migration. **Stopwatch:** CPU time. **Piggy bank and
  coin:** money kept. **Calendar:** the 30-day trial.

Drawings come in two sizes:

- **Scenes** (`drawings/Scene.astro`, 160 × 130): the small panels of the
  step drawings, with HTML captions next to them and no text inside. The
  step drawings are the write path, the read path, key custody, where it
  sits, the backends, versioning, the compute tax and the migration routes.
  A step drawing that compares two things joins them with a word (`joiner`,
  for example "vs" or "or") instead of an arrow.
- **Panels** (`storybook/Panel.astro`, 320 × 220): one larger page for a
  page hero, in `components/stories/`: the 404 page, pricing, the support
  trial and the case study (`MigrationStory`, which takes its two bucket
  labels as props).

The docs pages get their drawings from `marketing/src/lib/docDrawings.ts`.
A slot puts a drawing before a heading, or in place of a mermaid diagram that
tells the same story (`{ mermaid: n }`). The markdown stays plain, so the
product's own docs viewer and GitHub still show the mermaid diagram. Reference
and how-to pages get no drawings: their screenshots and tables are the
illustration.

Every number in a drawing must be one the page states elsewhere. The hero
uses the same 91 MB, 148 KB, 910 MB and 92.3 MB as the "What ten releases do
to a bucket" chart.

## Adding a drawing

1. Use the filters by id (`url(#sb-wobble)`, `url(#sb-grain)`). Every page
   defines them once, in a hidden SVG that `BaseLayout.astro` renders; never
   add a second copy.
2. Draw a page, then place the cast with `Pip`, `Delta`, `Box`, `Bill` and
   `Weather`. Use an existing pose and mood. If none fits, add a pose to
   `sb.ts` and to the model sheet.
3. Give the `<figure>` a `role="img"` and an `aria-label` that tells the
   story in words, and mark the SVG `aria-hidden`.
4. Check the drawing on the model sheet and at phone width.
