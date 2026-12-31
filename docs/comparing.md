# comparing

How to find out whether a page is drawn right: [our own tests](#our-own-tests), [Chrome](#comparing-with-chrome) and the
[books of the W3C](#the-tests-of-the-w3c).

## our own tests

- Small pages in the crate, each for one thing, with a font that has a free licence. Books stay in
  `sandbox`, which is not in git.
- For each one, the place of every word as the browser has it, saved as numbers. That is done once, so tests
  never need a browser.
- Pixels are not compared with the browser. The sides of letters are never the same. A changed picture of our own is
  shown instead, to look at.
- Broken input: documents that are cut off, circles of links, fonts and images that are damaged, and huge sizes. None
  may panic, hang or need more memory than the largest page allows.

## comparing with Chrome

`scripts/compare.py` finds what our own tests do not: things that are drawn, but not right. It needs
[uv](https://docs.astral.sh/uv/), builds the example `draw` by itself, and puts everything in `target/compare`.
Run it from the root of the project:

```sh
# every small page next to Chrome, 20 seconds
uv run scripts/compare.py pages --chrome path/to/chrome-headless-shell
# only those whose name starts like this
uv run scripts/compare.py pages bg- sh- --chrome path/to/chrome-headless-shell
# boxes that go on over the end of a page
uv run scripts/compare.py breaks
# values that may hang or crash
uv run scripts/compare.py extreme
# the text of real books, next to an older build
uv run scripts/compare.py books old-draw sandbox/books/*.epub --every 3
```

**`pages`** draws each page of `scripts/compare.json` with both, and lists the worst first. `pixels` is how many
of the 48,000 CSS pixels are clearly not the same, and `words` how many words are more than 0.6 pixels off. Then look
at `pages/side-00.png` and the ones after it, as numbers do not say who is right.

- It needs the path of a Chrome Headless Shell in `--chrome`. Take `chrome-headless-shell` from
  [Chrome for Testing](https://googlechromelabs.github.io/chrome-for-testing/).
- A new page is a new line in the JSON file: a name, its CSS and what is in `<body>`. `QQ` is a picture with four
  colors, `TT` a small tile and `SV` an SVG. One thing for each page is best, as one that is refused hides the rest.
- The pages use fonts of macOS, so the numbers are only worth something there.
- Both draw with 300 DPI. A page whose images do not have that size has its size listed as wrong.
- Chrome on a Mac makes letters bolder than the font says. The pages turn that off with `-webkit-font-smoothing`. With
  that, both have the same amount of black, to 0.3 percent.

These are not bugs:

- A word that is "not there" while `pixels` is 0. It is in two parts for one of the two, as after a first letter or with
  a hyphen in it.
- Dashes of a border or an outline that start at another place.
- Words that break at another place with `hyphens: auto`, as Chrome has other dictionaries.
- `:lang()` with a list or `*`, `hanging-punctuation: allow-end` and `text-spacing-trim: trim-all`. Chrome does not have
  them, and we follow the specification.

**`breaks`** has nothing to compare with, so look at `breaks/sheet.png`. It has the first three pages of each.

**`extreme`** ends with an error if a page needs more than 10 seconds or crashes. To refuse one is fine.

**`books`** shows whether a change did something to real books. Keep the program from before it first, under a new name,
as macOS stops a program that was written over:

```sh
cargo build --release -p cetak-buku --example draw
cp target/release/examples/draw old-draw
```

It lists how many pages look different and how many words moved. Pages that differ stay in `books/<number>-old` and
`-new`. `--every 3` takes each third document, and needs a minute for the sample books.

## the tests of the W3C

[`w3c/epub-tests`](https://github.com/w3c/epub-tests) has 206 small books for 3.4, each for one sentence of the
specification. They are not in git. To have them:

```sh
git clone --depth 1 https://github.com/w3c/epub-tests.git sandbox/epub-tests
```

87 of them are about something that can be seen, and the rest is about links, sound, scripts, and what a library
shows. The example `render` wants a zip, and `nmanga epub render` takes the folders in `tests` as they are.

The text of a test says when it passes, and there are no pictures to compare with. So someone has to look at each one
once.

For how text flows, there is something to compare with. Chrome prints a document to a PDF with `Page.printToPDF` and a
size and margins in `@page`, and `nmanga pdf render` draws that. A chapter of an English novel became 32 pages, and
one of a Japanese novel 65, with furigana and the frame around its title.

## what it found

Updated on 2026-12-31, after looking for what was ignored or drawn wrong without a message, and with columns. Of 389
pages, **307** match Chrome Headless Shell (205 of the first 269, 49 of the next 58, and 53 of the 62 for columns and
`<hr>`), **0** hang, **0** crash, and **1** is refused (`wm-table`). Of the 40 `extreme` pages, 36 are drawn, and
`tile-tiny`, `border-image-thin`, `columns-in-columns` and `columns-low-empty` are refused. No page and no word of the
sample books changed (each 6th document of them), and 193 of the 209 books of the W3C are drawn as before.

### fixed

- **Ignored or wrong without a message:**
  - A block that is higher than a page and has `opacity` or `transform` lost all text after its first page. It goes
    on now, and one that is turned stays in one piece if it fits on a page.
  - Backgrounds go on from where the page before ended, and do not start again on each page. One with `no-repeat` is
    on the page where its place is.
  - `clip-path` takes `path()`, `rect()`, `xywh()`, `evenodd`, `calc()` and the boxes, cuts the shadow of its own box,
    and has the right sides in vertical text (`cp-*`).
  - Blending stops at a box with `isolation`, `z-index`, `transform`, `opacity` or such (`bl-*`).
  - Filters are one after the other in the order that they have, and go along with a box that is turned (`fi-*`).
  - `opacity`, `filter`, `clip-path` and `mix-blend-mode` on a part of a line take its background too (`in-*`).
  - 3D transforms, and `calc()` with angles and functions such as `sin()` (`t3-*`).
  - `text-overflow: ellipsis` (`ell*`). A line from right to left that is too wide goes over the left end.
  - `<fieldset>` with `<legend>` (`fs-*`), a closed `<dialog>`, `inset`, `outset`, `groove` and `ridge` for `outline`
    (`ol-3d`), and the size of the triangles of `<summary>` and lists (`ls-open`, `details` 934 → 524 px).
  - An SVG behind a box or next to a list that has its own `width` and `height` was drawn into a corner of its place
    (`bg-svgsize`).
  - `vertical-lr` text in a block of `vertical-rl` had its lines the wrong way around, and is refused now.
  - With `box-decoration-break: clone`, the borders and paddings where a page ends and the next one starts had no room,
    so text was over them (`breaks/clone`, `breaks/vertical-clone`). If they leave no room for a line, it is an error.
  - An `<hr>`, and each border with `inset`, `outset`, `groove` or `ridge` without a color, had the color of the text
    (`hr`, `border-3d`).
  - The words of a page are in the order of the text, and not in the one in which they are drawn.
- **Hangs and crashes:** `tab-in-code`, `tabs-past`, `tab-1000`, `nth-of`, `nesting-lists`, and `shadow-inset`
  (`vello_common` blur/pad clamp). `vertical-tall` and `vertical-wide` now refuse with an error instead of silently
  cutting text off.
- **Shadows and vertical backgrounds:** outer `box-shadow` cutout (`sh-*`, `st-half`, `sh-alpha`), sharp spread corners
  (`sh-spread`), `push_clip_layer` for inset shadows (`sh-inset`, `st-inset2`), vertical background orientation
  (`vbg-*`, `bg-vertical`), and vertical `box-shadow` / `text-shadow` rotation in both `vertical-rl` and `vertical-lr`
  (`vsh`, `v-shadow-lr`).
- **Layout and pagination:** `overflow` + `border-radius` corners square off across page breaks; `text-wrap: balance`
  aligns inside the full box width (`bal-*`, `balance` up to 10 lines); `shape-outside: inset(... round ...)` parses
  (`shape-inset`); `aspect-ratio` works in flex, grid, height-only `atom()` floats, content growth, and `auto <ratio>`
  (`ar-*`, `ar-grid`); `cqw`/`cqh`/`cqi`/`cqb`/`cqmin`/`cqmax` units resolve against `size` vs `inline-size`
  containers with 5-pass stabilization and float tolerance (`cq`, `cq-min`, `cq-nest`, `cq-named-nest`, `cq-layer`).
- **Backgrounds, `content`, and markers:** `viewBox`-only SVG backgrounds use default-object-size `contain` scaling
  (`bg-svgcover`); mixed text + image `content` (`content`, `content2`) and `list-style: inside <image>` (`marker`);
  outside `::marker` height pushes the item baseline down and SVG markers scale to `0.625em` (`marker`, down from
  2544 px to 320 px); SVG backgrounds (`bg-svg`).
- **`::first-line`, `initial-letter`, and font stretch:** full line-1 shaping, line-height, `text-transform`,
  `letter-spacing`, `word-spacing`, `font-weight`, `text-decoration`, `var(...)`, and `div::first-line` propagation
  (`fl`, `fl-size`, `fl-lh`, `fl-upper`, `fl-space`, `fl-wspace`, `fl-bold`, `fl-color`, `fl-nested`,
  `fl-indent`, `fl-just`, `vfl`, `fl-vars` 18 px); `initial-letter` uses actual `FontUnit::Line` height and vertical
  CJK em ratio (`il-v` 3332 → 1367 px / 1 word, `il-2` 610 → 183 px, `il-25` 1567 → 969 px, `il-3`/`il-drop`
  2457 → 1623 px, `il-32` 1944 → 1311 px, `il-raise` 1433 → 994 px), shifts line 1 down instead of negative
  `margin-top`, clears inherited `text-indent` on `::first-letter`, and consumes `text-indent` once it moves an
  `initial-letter` float (`drop-ind` 0 px; Chrome 147 double-indents `il-ind` by `2em`); static `font-stretch` families
  (`ff-stretch` 0 px).
- **Individual transforms, gradients, list styles, and effects:** `translate`, `rotate`, and `scale` (fixing the
  silent drop of `translate`; `tr-indiv` 0/0); `radial-gradient`, `conic-gradient` (rotated via `paint_transform` to
  avoid `vello_cpu`'s 0/2π seam clamp), `repeating-linear-gradient`, `repeating-radial-gradient`,
  `repeating-conic-gradient`, and gradients behind vertical text (`grad-radial` 0/0, `grad-conic` 0/0, `grad-vert`
  0/0); `list-style-type: "<string>"` and `arabic-indic`, `persian`, `hebrew`, `armenian`, `georgian`,
  `cjk-ideographic`, `disclosure-*` counters (`list-extra` 0 px); `clip-path` (`circle`, `ellipse`, `inset`,
  `polygon`), all 16 `mix-blend-mode` values, and `filter` (`blur`, `drop-shadow`, `opacity`) (`fx-clip` 0/0,
  `fx-blend` 0/0, `fx-filter` 7 px).
- **RTL and bidi:** `direction` / `unicode-bidi` CSS properties, HTML `dir="ltr"|"rtl"|"auto"`, `<bdi>` (`isolate`),
  `<bdo>` (`bidi-override` / `isolate-override`), `harfrust` RTL shaping with Arabic joining/harakat, Hebrew niqqud,
  bracket mirroring, `<br>` preserving open overrides, UAX #9 Rule L1/L2 visual line reordering, logical properties
  flipped in RTL, `text-align` / `text-indent` / `::first-line` backgrounds anchored on the right, wrapped inline
  start/end edges flipped per element direction, logical word text order in `Piece::Text::words`, outside/inside list
  markers, RTL `table` column reversal, RTL `flex`/`grid` via `taffy`, logical `float`/`clear`
  (`inline-start`/`inline-end`, with `initial-letter` defaulting to `inline-start`), `box-decoration-break: clone`
  edge accounting in bidi lines, and `white-space: pre-wrap` hanging spaces in RTL. Of 32 RTL/bidi pages, **26** match
  Chrome 147 at `0 px / 0 words` (`rtl-ar`, `rtl-he`, `rtl-mixed`, `ltr-mixed`, `rtl-parens`, `rtl-bdo`, `rtl-bdi`,
  `rtl-auto`, `rtl-wrap`, `rtl-align`, `rtl-logical`, `rtl-inline`, `rtl-wrap-span`, `rtl-flex`, `rtl-br`,
  `rtl-float`, `rtl-nest`, `rtl-justify`, `rtl-table`, `rtl-clone`, `rtl-prewrap`, `rtl-embed-iso`,
  `rtl-table-colspan`, `rtl-inline-split`, plus `rtl-ol-out`, `rtl-harakat`, `rtl-join-span`, `rtl-punct-num`, and
  `rtl-dropcap` at `0 px`).
- **Text, inlines, and chrome:** `box-decoration-break: clone` reserves leading/trailing edges and wrap width (`clone`,
  `vclone`); `position: relative` and `vertical-align` shift open multi-line inline backgrounds (`breaks/relative`);
  wrapped inline backgrounds slice horizontally across lines (`bg-inline` 17 px / 0 words); `position: relative` inline
  boxes act as containing blocks for `position: absolute` children (`rel-abs` 0/0, `rel-abs2` 0/0, `rel-inline`
  359 px); split-inline `position: relative` offsets inner blocks (`bi2` 2 px / 0 words); block-inside-inline keeps
  sibling text on the same line (`bi`, `bi-bg`, `bi-before`, `bi-plain`); `border-radius` on images with padding clips
  at the image (`rad-img`); `outline: auto` draws a 2 px rounded focus ring straddling the box edge (`ol-auto` 0/0),
  and inline `outline` (`ol-inline`, `ol-nested`); `<details><summary>` draws a path disclosure triangle (`details`
  1454 → 934 px); `drop-fl` keeps `::first-letter` blue under `::first-line { color: red }` (0 px); `pwid` disables
  `text-spacing-trim` (`ff-ja` 0/0); `petite-caps` / `all-petite-caps` fall back to `smcp` / `c2sc` (`ff-petite`
  1412 → 285 px); `paint-order: stroke fill` (`stroke`); `background-attachment: fixed` (`bgfix`); `font-size-adjust`
  metrics and `from-font` (`ff-adjust`); `font-variant` multi-keyword shorthand (`ff-short`, `ff-combo`); Skia `wght`
  axis scale guard (`ff-var`).

### still open

| what | pages |
| --- | --- |
| `initial-letter` `il-ind` (Chrome 147 double-indents `T` by `2em` while ours indents by `1em` per CSS Inline 3 §2.5), ~0.7 px cap-height/width difference on `il-*`, and `il-v` bounding box (`縦` only). | `il-*`, `il-v` |
| Small-caps height/width differences (`fl2`, `fl-caps`, `ff-petite` 285 px, `ff-allsmall` 853 px). | `fl2`, `fl-caps`, `ff-petite`, `ff-allsmall` |
| Ruby vertical headroom differs from Chrome 147 by ~6 px on `line-height: normal` paragraphs (`ru-*`, kept as-is to preserve the 99.7% real-novel match), `ru-v` obeys `ruby-overhang: none` while Chrome 147 ignores it (wrapping `字` to column 2), `ruby-position: inter-character` is unsupported in Chrome 147, and `ruby-merge` does not visually merge yet. | `ru-*`, `ru-v` |
| `text-spacing-trim` differs where Chrome lacks full CSS Text 4 support (`trim-start`, `trim-both`, `space-first`). | `tr-*`, `trim-*` |
| `rel-inline` is off by +8.9 px (Chrome 147 anchors `right: 0` to `b`'s unshifted line-1 end instead of its `left: 10px`-shifted padding box), `sh-inline` has a 260 px shadow difference, and `marker` (`four`) is off by +1.0 px. | `rel-inline`, `sh-inline`, `marker` |
| A `drop-shadow()` on a part of a text that has more than one line is over the line before, as each line is drawn on its own. | `in-lines` |
| A background that goes on from one column to the next starts the height of the upper border too late in Chrome. | `col-box` |
| A text that is too short for both `orphans` and `widows` is cut in columns, as in Chrome, but not at the end of a page. | |
| `…` in vertical text is in the middle of the line, where Chrome has it more to the left. | `ell-vert` |
| A box in the middle can be half a pixel off, as Chrome starts boxes at whole pixels. | `dialog` |
| The marker of `list-style: inside` with `disclosure-*` is a letter of the font, which is smaller. | |
| `box-shadow` clipping across cut edges on page breaks (`shadow`, `vertical-novel`). | `shadow`, `vertical-novel` |
| `rtl-first-line` background height differs by 1–2 device px (< 0.7 CSS px) on Geeza Pro (`x` bounds match identically), `rtl-list` outside bullet is ~0.96 CSS px off, `rtl-underline` has 12 px diff, and `rtl-harakat` / `rtl-ol-out` report `+4.0` / `+1.0` vertical box offsets at 0 diff px. | `rtl-first-line`, `rtl-list`, `rtl-underline`, `rtl-harakat`, `rtl-ol-out` |
| `<details>` default `"Details"` label (intentionally omitted per `closed_details_hides_its_content`), `balance` (751 px; UA-defined), `shape-inset` (490 px), and `wm-table` (vertical `display: table-cell` still refused per `a_page_says_what_it_cannot_draw`). | `details`, `balance`, `shape-inset`, `wm-table` |

