# implementation

How `cetak-buku` draws, what it knows of [EPUB 3.4](#the-target), and what is [left](#later). How to test it and
compare it with Chrome is in [comparing.md](comparing.md).

## what books use

Books fall into a few practical shapes:

- Fixed-layout comics are mostly one image per page, with text and sometimes SVG placed in CSS pixels, turned or
  skewed, often with several embedded fonts.
- Flowing novels use paragraphs, headings, images, lists, tables, floats, columns, flex, grid, borders, first letters
  and page breaks.
- Vertical Japanese books add vertical writing, furigana, emphasis marks, upright digits, logical sides and rules for
  brackets and line ends. Their style sheets are large and mostly unused.
- Rolls are fixed pages stacked without a gap. Some older webtoons use `rendition:flow: scrolled-continuous` with
  fixed pages and count as rolls too.

Some storefronts add scripts and a `span` around each sentence to fixed-layout pages; neither changes how a page looks.
None of the sample books needs a script, and books without embedded fonts use the reader's fonts.

## the target

[EPUB 3.4](https://www.w3.org/TR/epub-34/) and what it asks of [reading systems](https://www.w3.org/TR/epub-rs-34/).
In December 2026 both are drafts of a candidate recommendation, so look at their change logs again before a release.
Most books are older, and what 3.4 calls outdated is still in them.

"Must" and "should" are the words of the specification for a reading system. This is not one: it makes images. So
the target is all that can be seen on a page, and not to be conforming.

| what | 3.4 | here |
| --- | --- | --- |
| AVIF and JPEG XL images, new in 3.4 | must | up to the image library of the caller |
| GIF, JPEG, PNG and WebP images | must | the same |
| roll layouts, new in 3.4: pages of the same width below each other without a gap | should | yes |
| one page for each document of a fixed layout, and nothing drawn outside of its size | must | yes |
| the size of a page from `viewport`, also if it is not quite valid, or from the `viewBox` of an SVG | must | yes |
| documents that are an SVG | must | yes, with [what it has](#fixed-pages) |
| images that are a page on their own, with a document as the `fallback` | may | yes |
| a layout for each document, as `rendition:layout-pre-paginated` in a flowing book | must | yes |
| fonts as TrueType, OpenType, WOFF and WOFF2 | must | yes |
| scrambled fonts, outdated | should | yes |
| flowing layouts | must | yes |
| `-epub-` names of properties, outdated | should | yes |
| vertical text, furigana and marks next to text | should | yes |
| MathML | must | yes, with [what it has](#mathml) |
| all of CSS that browsers have | should | only what books use |
| scripts, sound and video | should | never |

Few devices support much of this, so books use little of it. That is why the list of CSS comes from books, and not from
the specification.

## the crates

`cetak-buku` takes one document of a book and gives pages as pixels. It does not unpack books, find pages, write files
or use the network. What it needs, it asks the caller for by the name in the book. So a book that is not trusted cannot
reach anything else, and a test does not need an EPUB.

- In: the document, a way to read the other files of the book, the size of the page, and the fonts to use for those
  that are missing.
- In: something that opens and resizes images, as the traits `Images` and `Picture`. The crate has no image library, so
  another project can use it with its own.
- Out: the pages, and what could not be drawn. A page has the image that is under all of it, if there is one, and the
  pixels on top of that. `Pixels::flat` makes both one.

`cetak-buku-epub` reads the package and its order of pages, and puts scrambled fonts right. It knows nothing of
drawing, and `cetak-buku` nothing of it. Copying pages that are only an image, the size of a page of a novel, and
saving are up to the caller.

All that another project needs is in `examples/library/mod.rs`, which the tests use too.

`cargo run -p cetak-buku --example draw -- folder page.xhtml` draws pages of a book that is unpacked, and says where
each word is. `cargo run -p cetak-buku-epub --example render -- book.epub folder` draws a whole book.

It works in five steps, and each can be tested without the next one:

1. **Read** the document into a tree.
2. **Style**: read the CSS, and find what each element gets.
3. **Shape**: fonts, and the glyphs of each piece of text.
4. **Lay out**: a place for each box and line, and for flowing books, pages.
5. **Paint** boxes, images and glyphs.

### what it is made of

| part | crate |
| --- | --- |
| documents | `quick-xml` |
| CSS | `cssparser`, MPL-2.0 |
| which rule is for an element | our own, as the selectors are simple |
| finding fonts | `fontdb` |
| placing glyphs and their outlines | `harfrust` |
| color and bitmap glyphs | `read-fonts` |
| layout | our own |
| places in `flex` and `grid` | `taffy`, MIT |
| painting | `vello_cpu` and `kurbo` |
| images | whatever the caller has |
| WOFF and WOFF2 | `wuff`, MIT |
| shapes and text of SVG | `usvg`, painted by our own |
| `data:` links | `data-url` |
| where a line may break | `icu_segmenter` |
| which characters stand upright in vertical text | `icu_properties` |
| MathML | vendored `formulary`, MIT or Apache-2.0 |

`harfrust` stays at the version that `usvg` has, so that there are not two.
`blitz` does all of this, but is a beta and has `stylo`, the whole CSS engine of Firefox. `taffy` is only called for
`flex` and `grid`, see [below](#flex-and-grid).

## when something is not supported

A page that looks nearly right is worse than none, as nobody finds it among 200. Each property is one of these:

- **Drawn**.
- **Without a look**, such as `cursor`. It is left out and not told.
- **Not supported**. The page fails, and the message has the property, its value and the element. This only counts
  if it is on an element that can be seen, and would change something.

What CSS says is not valid is skipped, as a browser does, such as a unitless nonzero `width` or an unknown prefixed
property with no standard equivalent.

A font that is missing or broken is told too. For fixed pages, text in another font does not fit into its place.

The other pages of a book can still be drawn. That is up to the caller.

## fixed pages

Done. Fixed-layout books with positioned text and SVG draw as expected. Against
Chromium on macOS, nearly every comparable word lands within a pixel; lines are as high as `hhea` in the font says,
also if the font asks for the values in `OS/2`.

A typical fixed page uses:

- `position`, `top`, `left`, `width`, `height`, `margin`, `overflow` and `z-index`
- `display` as `block`, `inline`, `inline-block` and `none`
- `font-family` with `@font-face`, `font-size`, `color`, `opacity`, `letter-spacing`, `word-spacing` and `white-space`
- `transform` with `rotate` and `skewX`
- `img`, `svg` with an `image`, and colors behind them

And the specification has:

- Rolls. The specification only asks for one strip without gaps, and says nothing about files, as it is about screens.
  So all documents are drawn as wide as the widest one, and are saved as one image each. Put below each other they
  are the strip, with no row missing or twice.
- The layout of the book and of each document, and images in the spine.
- WOFF, WOFF2 and scrambled fonts. Unscrambling needs SHA-1 of the identifier of the book.

The page is drawn on the pixels of its largest image, so the image keeps every pixel that has no text on it.

## novels

Done. Flowing books draw paragraphs, headings, lists, images, tables, floats, columns, flex, grid, first letters and
page breaks. Compared with Chromium, almost all words land within a pixel; the rest are mostly on a line that ends one
word earlier or later, as glyph widths differ by hundredths of a pixel.

- Paragraphs, headings, lists, and images between text
- `text-align` with `justify`, `text-indent`, `line-height`, bold and italic
- Where a line may break, from `icu_segmenter`
- Borders of all kinds and round corners, also for images
- Tables as in CSS 2.1 and Chromium, with borders that become one, captions, and cells in more than one row or column.
  A page ends between two rows, and a header is only on the first page.
- `float` and `clear`, as in Chromium. A page never ends in the middle of a float.
- `::first-letter`, with the marks around it as in Chromium, so also large letters with text around them
- `::before` and `::after` with texts, `attr()`, counters and quotation marks, which `<q>` also gets
- Pages: their size and margins, what stays together, `orphans` and `widows`, and breaks before a chapter

### black

Some print-derived books encode press black as dark neutral gray, such as `#231f1f` or values like `35, 31, 32` and
`29, 29, 27`. An EPUB does not have the color spaces that would say what black became. So with `Painter::fix_black`, a
CSS color becomes black if all of its channels are at most 40 and not more than 16 apart; `#333` stays gray, as it is
meant to be. Pixels of images and shapes in an SVG are not changed.

### what the book does not say

A book that says something else wins, except for the margins.

| what | default |
| --- | --- |
| margins | none, `Paper::margin` says them |
| size of text | 12 pt, which is the 16 px of browsers |
| height of a line | `normal`, so what the font says |
| side of the text | `start`, so not justified |
| colors | black on white |

- The margins are those of the caller, as readers add them. Those in `@page` are not used, as they are 0 in the books
  that have one and the text would touch the edge. Those of `body` come on top, but not the 8 px that browsers have.
- `hyphens: auto` hyphenates words in the languages listed in [later](#later), while Japanese and other CJK text
  breaks between characters without hyphens. Other languages stay unhyphenated unless the crate is built with the
  `extra-hyphenation` feature, which CSS allows. All Japanese novels have it.

### fonts

As browsers do, for each character: the fonts in `font-family` in their order, then those of the system for the
language of the text, then any that has the character. If there is none, the page fails and names the character.

| name | font | without it, such as on Linux |
| --- | --- | --- |
| `serif`, `cursive`, and no name at all | Times New Roman | Liberation Serif, then what fontconfig says |
| `sans-serif` | Arial | Liberation Sans, then the same |
| `monospace` | Courier New | Liberation Mono, then the same |
| `fantasy` | Impact | as `sans-serif` |

These are what Chrome Headless Shell takes on macOS, except for `monospace`, which is Menlo there. All of them come
with macOS and Windows, and the letters of Liberation have the same widths, so the lines of a book in English break at
the same places on all three. A name that is not installed is skipped.

- Text in Japanese, Chinese and Korean takes the lists in `families`, with Hiragino, Yu, Noto and others. The language
  is the `lang` of the text, or that of the book. For Japanese and Korean the browser takes the first ones of the
  lists too, but it draws Chinese with a Japanese font.
- `serif-ja`, `serif-ja-v`, `sans-serif-ja` and `sans-serif-ja-v` are names for the Japanese lists, not fonts.
- Text in those languages still differs between systems. So `Painter::taken` says which fonts it took.
- `Painter::use_font` and `Painter::use_font_file` put fonts of the caller before all of these, but not before those of
  the book. They can also stand for a font that the book asks for and does not have.
- Bold and slanted letters are made from the normal ones if a font has none, as browsers do.

It is done when no text of a book is missing or cut off, also between two pages. A test compares the text of the
pages with that of the book.

## japanese

Done. Japanese books draw vertical text, furigana, emphasis marks, upright numbers and line-end rules. Against
Chromium, almost all characters land within a pixel; a few line ends fall elsewhere.

- Vertical text with `writing-mode`, `text-orientation` and `text-combine-upright`
- Furigana with `ruby`, and `text-emphasis`
- Which characters may not start or end a line
- Names of sides that go with the text, such as `margin-block-start`
- `text-transform: full-width` and `full-size-kana`

Vertical text is laid out as if its lines went from left to right, with the sides of each box turned, and only the
drawing turns it back. So there is one layout for both. `vertical-lr` is laid out the same way, and then each page puts
its boxes and lines in the other order, from the left. A line itself stays as it is, as furigana is on its right in
both. `sideways-rl` and `sideways-lr` are horizontal text that is only drawn on its side.

As in Chromium:

- Brackets and stops next to each other lose their empty half, and so does a bracket that would not fit at the end of
  a line.
- Furigana that is longer than its text goes over the text around by up to half of its size, and moves lines apart that
  have no room for it. The padding of the box that a line is in is room too, but its border is not. What is free
  between two boxes is only for the first line of a box, and not if that is in one more box.

Not as in Chromium: the marks of `text-emphasis` in `sideways-lr` are over the text, as furigana is. An absolutely
placed box without a height has the same room for furigana as any other.

Chromium does not know `-epub-text-underline-position`, but Japanese books use it to have their lines on the right
side of the text, so it counts here.

## mathml

Done for presentation MathML, with the vendored [`formulary`](../crates/formulary) crate. The `<math>` subtree is
serialized from the page's tree, parsed with MathML Core error recovery, and laid out with OpenType MATH metrics from a
font that has them: the first CSS font is used for its glyphs even without a MATH table, with MATH constants coming
from a CSS font that has MATH, then an installed math font (STIX Two Math, Latin Modern Math, Cambria Math, Noto Sans
Math and others), then the bundled STIX Two Math (SIL OFL 1.1). A CSS `font-family` on a descendant selects its own
face and is inherited through its MathML subtree. Characters missing from a selected face fall back to that face's CSS
font stack, its formula MATH face and the system's fonts for that character; only when none has the glyph is it an
error. Malformed XML is an error. Structurally invalid elements lay out as `mrow` with MathML Core's warnings, keeping
their user-agent styling where it matters. Ink extents are signed, so over/underbars and
accents use the real glyph edge, and radicals shrink their box to the MathML Core line target while the stretched glyph
may hang below it.

- Inline `<math>` is an atom in a line and sits on its baseline. `<math display="block">` and CSS `display: block math`
  are block boxes, centered on the page and filling the line width. `display: math` and `display: inline math` are
  inline. CSS on the math element uses the ordinary box model (size, margins, padding, borders, backgrounds, radius,
  transforms, effects, flex, grid, floats, `::first-line` and so on). Inside the formula, CSS `color`,
  `background-color`, `font-family`, `font-size`, `font-weight`, `font-style`, `font-stretch`, `visibility`,
  `direction`, `text-transform`, `math-style`, `math-shift`, `math-depth`, `padding`, `border`, `margin`,
  `width`, `height` (including percentages on out-of-flow boxes), `position: relative` and `position: absolute` with
  `left`/`right`/`top`/`bottom`/`inset`, and `box-sizing` are carried into the math layout; `color`,
  `background-color` and `font-size` also override the corresponding presentation attributes. CSS background images
  and gradients, `border-radius`, `box-shadow`, `outline`, `opacity`, `transform`, `translate`, `rotate`, `scale`,
  `transform-origin`, `clip-path`, `mask`, CSS `filter` functions and SVG `filter: url()` references, isolation and
  `mix-blend-mode`, `text-shadow` and `text-decoration` on elements inside a formula are painted in groups around
  their glyphs, rules, backgrounds and borders, in the order and clipping of the page's effects. A root `<math>`
  element's box effects are painted with the ordinary box around the formula and its text effects still apply to its
  glyphs. CSS physical and font-relative length units (`cm`, `mm`, `in`, `pc`, `q`, `rem`, `ch`, `cap`, `ic`, `lh`,
  `rlh`) are accepted in MathML lengths.
- The display list (glyph ids, rules, backgrounds) is painted with our outlines and `vello_cpu`, so formulas stay
  sharp at any DPI and share the page's scale. Its token text goes into `Page::words`.
- Supported: token elements (`mi`, `mn`, `mo`, `mtext`, `ms`), `mrow`, `mfrac` (including `linethickness` and
  invalid-structure recovery), `msqrt`/`mroot`, `msub`/`msup`/`msubsup`, `munder`/`mover`/`munderover` (accents,
  movable limits), `mmultiscripts`, `mtable`/`mtr`/`mtd` (alignment and spans), `mspace`, `mstyle`, `mpadded`,
  `mphantom`, `merror`, `semantics`/`maction`, and legacy `mfenced`. Operator dictionary spacing and forms, stretchy
  fences and large operators (including stretch through embellished wrappers), math variants, script-level `ssty`
  alternates, colors and backgrounds, and right-to-left mirrored rows.
- `mtext`, `annotation` and `annotation-xml` keep HTML phrasing children (styled coloured inline boxes and text) and
  HTML `::first-line`/`::first-letter` work on HTML elements inside `mtext`; display-math elements do not contribute
  a first line or letter to their ancestors. Visible annotations render as `mtext`; hidden ones are dropped.
  `USE_TYPO_METRICS` in a font's OS/2 table selects its typographic line-height.
- Per MathML Core, automatic line breaking inside a formula is ignored (`white-space: nowrap`): a long formula is one
  box, and in a flowing book it is scaled down to fit. An explicit `<br>` breaks the line inside phrasing content one
  line-height apart (`line-height: normal` uses the font's ascent, descent and gap), and breaks with nothing between
  them do not add an empty line, as in Chromium.

## forms

Static form controls are drawn with native-like defaults, the CSS box model and state selectors (`:disabled`,
`:enabled`, `:checked`, `:placeholder-shown`, `:required` and `:optional`):

- `progress` and `meter` draw a rounded track and value fill. Values and bounds are clamped, and a meter picks its
  good, warning or bad color from `low`, `high` and `optimum`.
- Buttons, submit/reset/button inputs draw their label centered. A closed `select` draws the selected option (or the
  first) and an arrow; its width fits the widest option.
- Text-like inputs (`text`, `search`, `email`, `url`, `tel`, `number`), `password`, checkboxes, radios, image inputs
  and hidden inputs draw their value, placeholder or check mark. `textarea` wraps text to its content width and uses
  `cols`/`rows` for its default size.
- The native-looking chrome is an approximation; `form-basic` in the comparison suite tracks the remaining
  differences.

## later

What a book may have, sorted by how likely manga and novels are to need it. EPUB 3.4 says that a reader should
support the CSS that browsers have, so nearly all of it counts. Each item is `done`, `partial` or `refused`: `done`
means that it is drawn, though it can still differ from Chromium as [what it found](comparing.md#what-it-found) says;
`partial` means that part of the value is drawn or silently left out; `refused` fails the page with an error, see
[when something is not supported](#when-something-is-not-supported).

### 1. missed without a word

| # | item | status | notes |
| --- | --- | --- | --- |
| 1 | `hyphens` | done | `none` and `manual` work for soft hyphens. `auto` uses `hypher` for 11 common languages (`en`, `fr`, `de`, `it`, `es`, `pt`, `nl`, `pl`, `ru`, `uk`, `sv`). CJK (`ja`, `zh`, `ko`) breaks per character via `icu_segmenter` rather than hyphenation. Other languages stay unhyphenated unless the crate is built with the `extra-hyphenation` feature, which enables the rest of `hypher`'s patterns. |
| 2 | CSS nesting | done | `div { p { … } }`, `&.alt`, `> span`, and nested `@media` / `@supports`. |
| 3 | closed `<details>` | done | Hides its content (including direct text nodes) and keeps only its first `<summary>`. |
| 4 | Japanese spacing | done | `text-autospace` adds a 1/8em gap between wide CJK and ASCII letters/digits, `text-spacing-trim` trims brackets and stops (`normal`, `trim-start`, `trim-both`, `trim-all`, `space-all`), and `hanging-punctuation` lets end stops hang (`allow-end`, `force-end`, `last`). |
| 5 | wrapping / shape / tabs / box-decoration-break | done | `shape-outside` (`circle`, `ellipse`, `inset`, `polygon`), `text-wrap` / `text-wrap-mode` / `text-wrap-style` (`balance` for 2–6 lines with no floats), `tab-size` stops, and `box-decoration-break: clone` across line and page breaks. |
| 6 | logical corners | done | `border-start-start-radius` and the other logical corners follow the writing mode. |
| 7 | underline gaps | done | Underlines skip descenders via `text-decoration-skip-ink` (`auto`, `none`, `all`). |
| 8 | `text-transform: full-width` and `full-size-kana` | done | `full-width` widens ASCII letters and digits; `full-size-kana` enlarges small kana. Chromium does not know `full-width`. |

### 2. likely in a book

| # | item | status | notes |
| --- | --- | --- | --- |
| 1 | selectors | done | `:nth-child()` (with `of`), `:nth-last-child()`, `:nth-of-type()`, `:nth-last-of-type()`, `:first-of-type`, `:last-of-type`, `:only-child`, `:only-of-type`, `:empty`, `:is()`, `:where()`, `:not()` with selector lists, `:has()`, `:lang()` and `:scope`. |
| 2 | `@supports` | done | Declarations, `not` / `and` / `or`, and `selector()`. |
| 3 | `@layer` | done | Cross-sheet ordering, anonymous/nested layers, and reversed `!important` layers. |
| 4 | `@container` | done | `container-type`, `container-name`, `container` shorthand, named and anonymous queries, `min-`/`max-` and range syntax, `inline-size`/`block-size`/`width`/`height`/`orientation`, `not`/`and`/`or`, and nested `@container` (up to 3 layout passes). |
| 5 | background images and shorthand | done | `url(...)` images, `background-clip` (including `text`), `background-origin`, `background-size: contain`/`cover`, and the `background` shorthand. |
| 6 | `border-radius` with `overflow` / images | done | Clips `overflow` containers, `<img>` and `<svg>`. |
| 7 | `text-shadow`, `box-shadow`, `text-stroke` | done | Outer and inset `box-shadow` and `text-shadow` (with `vello_cpu` Gaussian blur), `-webkit-text-stroke` and `-webkit-text-fill-color`. |
| 8 | inline `position: relative` / `sticky`, `vertical-align: top` / `bottom` | done | For inline elements in a line. |
| 9 | `::first-line`, `::marker`, images in `content` and list markers | done | `::first-line`, `::marker`, `list-style-image: url(...)`, and `content: url(...)`. |
| 10 | block with another writing mode | done | Works for in-flow and out-of-flow (`absolute` / `fixed`) blocks. |
| 11 | block inside styled inline | done | Splits the inline box around block children so outer edges stay only on the first/last parts. |

### 3. sometimes

| # | item | status | notes |
| --- | --- | --- | --- |
| 1 | `outline`, `aspect-ratio` and `object-position` | done | `outline` shorthand and longhands draw outside the border box (solid, dashed, dotted, double, respecting `border-radius` and `outline-offset`). `aspect-ratio` applies to blocks, out-of-flow boxes, inline-blocks, and replaced elements. `object-position` positions `<img>`, `<svg>`, and `content: url(...)`. |
| 2 | font features | done | `font-feature-settings`, `font-kerning`, `font-variant-ligatures`, `font-variant-numeric`, `font-variant-east-asian`, `font-variant-position`, `font-variation-settings`, `font-stretch`, `font-size-adjust`, and `petite-caps`, `all-petite-caps`, `unicase`, and `titling-caps` via `harfrust`. |
| 3 | `initial-letter` and ruby properties | done | `initial-letter` floats and scales `::first-letter` (with raised cap offset when sink is smaller than size). `ruby-align`, `ruby-merge`, `ruby-overhang`, and `ruby-position: inter-character` are supported. |
| 4 | columns | done | `columns` with its longer forms, `column-gap`, `column-rule`, `column-fill`, `column-span`, and `break-*` for columns, also with `-webkit-`, in all directions, and from one page to the next. A `float` higher than a column is cut and continued in the next column. Columns in columns, `column-span` on something that is not directly in the box, a new page in columns, and more than 1000 columns are refused. |
| 5 | `scale`, `rotate` and `translate` properties | done | Applied before `transform` in CSS Transforms 2 order (`translate`, `rotate`, `scale`, `transform`), respecting `transform-origin`. |
| 6 | other gradients, vertical gradients, and `border-image` | done | `radial-gradient`, `conic-gradient`, `repeating-*` gradients, and gradients behind vertical text are done, and go on from one page to the next. So is `border-image` with all of its parts, also with `-webkit-`, but not on an element in more than one line. `-webkit-linear-gradient` and the other old forms, and a hint between two colors are refused. |
| 7 | `clip-path`, `mask`, `filter` and blend modes | done | `clip-path` shapes including `shape()`, same-document, external and transformed SVG `url(#id)` references; `mask` layers (gradients and images with position/size/repeat, origin/clip boxes, `mask-clip: no-clip`, alpha/luminance modes and add/subtract/intersect/exclude composites), `mask-box-image` and `-webkit-mask-box-image`, `isolation`, all 16 `mix-blend-mode` values, `background-blend-mode`, `-webkit-box-reflect` (sides, gap and mask), and the CSS `filter` functions (`blur`, `drop-shadow`, `opacity`, `brightness`, `contrast`, `grayscale`, `hue-rotate`, `invert`, `saturate`, `sepia`) plus SVG `filter: url()` references are done. They work for inline boxes and around blocks, floats and absolute boxes; masks on inline text apply to each line fragment and `-webkit-box-reflect` does not wrap inline text, as browsers do. SVG `<mask>` elements as `mask-image` sources are refused. |
| 8 | SVG gaps | done | SVG `<filter>` primitives `feGaussianBlur`, `feDropShadow`, `feOffset`, `feFlood`, `feColorMatrix`, `feComponentTransfer`, `feComposite`, `feBlend`, `feMerge`, `feMorphology`, `feConvolveMatrix`, `feDisplacementMap`, `feImage`, `feTile`, `feTurbulence` and diffuse/specular lighting are drawn, including rotated and skewed transforms (very wide rotated blurs or morphology kernels are refused). Small capitals use the font's `smcp` or are made at 70%; per-script text takes a face for each run, including synthetic small capitals; `<switch>` takes the first child whose `requiredFeatures`, `requiredExtensions` (MathML) and `systemLanguage` (the page or book language) pass. `<foreignObject>` HTML is laid out by the page engine and emitted as SVG shapes and glyph outlines, with the page or SVG styles, images and backgrounds including conic gradients and tiles, borders and radius, text and decorations, shadows, transforms, opacity, blending, filters (including SVG `filter: url()`), masks and composites, reflections, lists, tables, flex, grid, nested SVG, MathML and references to outer SVG definitions; its words are reported. If something cannot be written as SVG shapes it is rasterized as PNG for that object. An `<iframe>` inside a `<foreignObject>` is refused. |
| 9 | `text-overflow: ellipsis` | done | In each direction. A text of its own, such as `text-overflow: "-"`, is refused. |
| 10 | `<fieldset>`, `<legend>` and `<dialog>` | done | The legend is on the border. A legend in a `<fieldset>` with `overflow` is refused. A closed dialog is not there. |
| 11 | unusual table captions | done | Captions of tables in a line, in `flex` or `grid`, or with `position: absolute` are laid out above or below the table. |
| 12 | MathML Arabic-script token content | refused | Arabic-script token content is refused with an error. |
| 13 | line breaks inside a MathML formula | done | Automatic wrapping is ignored per MathML Core (`white-space: nowrap`) and a long formula scales down to fit in a flowing book; explicit `<br>` breaks phrasing content into line boxes one line-height apart, with consecutive breaks collapsing. |
| 14 | CSS on elements inside a MathML formula | done | The CSS and effects listed under [mathml](#mathml) are drawn on inner formula elements, including backgrounds and gradients, borders and radius, shadows, outline, transforms, opacity, clipping, masks, filters, blending, text-shadow and text-decoration. |
| 15 | rows higher than a page | done | A table row with more than one cell, or a `flex` or `grid` row, that fits on a page stays whole; one higher than a page is cut across pages. |
| 16 | floats higher than a page | done | A float that fits a page or column stays whole; one higher than a page or column is cut across pages or columns. |
| 17 | `shape-outside` path, shape, URL and boxes | done | `path()`, `shape()`, `url(...)` alpha masks with intrinsic image size, and `margin-box`, `border-box`, `padding-box` and `content-box` work along with `circle()`, `ellipse()`, `inset()` and `polygon()`. |
| 18 | mixed writing modes | done | Mixed vertical, horizontal and sideways modes work in blocks, lines, table cells, positioned and sticky boxes, and `vertical-lr` inside `vertical-rl`; a block with another writing mode is cut across pages when it is higher than one. |

### 4. rare

| # | item | status | notes |
| --- | --- | --- | --- |
| 1 | colors made from another one with `from`, and `currentcolor` in `color-mix()` | done | Relative colors (`rgb(from ...)`, `hsl(from ...)`, `oklch(from ...)`, `color(from ...)` and the other CSS Color 4 spaces, with channel calculations) and `color-mix()`/`contrast-color()` with `currentcolor`, including inside `background` and borders. |
| 2 | `calc()` where only a number can be, and its larger functions | done | Numbers and integers in every number property (such as `z-index`, `order`, `opacity`, `font-weight`, `counter-*`, grid lines and ratios), with `abs()`, `mod()`, `rem()`, `round()`, `hypot()`, `sign()` and `tan2()` for numbers, angles and lengths. |
| 3 | string markers, extra counters and `<ol reversed>` | done | String `list-style-type: "<string>"`, `arabic-indic`, `persian`, `hebrew`, `armenian`, `georgian`, `cjk-ideographic` and `disclosure-*` counters, and `<ol reversed>`. |
| 4 | `counter-reset: reversed()`, `@counter-style` and gradient markers | refused | `counter-reset: reversed()` and a gradient marker are refused with an error. The `@counter-style` rule itself is ignored, while a custom `list-style-type` that uses it is refused. |
| 5 | `word-break: auto-phrase`, and system fonts by name | partial | `font: caption`, `icon`, `menu`, `message-box`, `small-caption` and `status-bar` use the system sans font (Arial and its metric-compatible fallbacks, 16px normal), as Chrome Headless on macOS has them. `word-break: auto-phrase` is still refused. |
| 6 | `-webkit-box` | done | `display: -webkit-box` and `-webkit-inline-box`, with the older `-webkit-box-orient`, `-webkit-box-direction`, `-webkit-box-pack`, `-webkit-box-align`, `-webkit-box-flex` and `-webkit-box-ordinal-group` properties mapped onto `flex`. The old flex algorithm is not implemented separately, so detailed intrinsic sizing of the oldest boxes can differ from Chrome. |
| 7 | `subgrid`, `masonry`, `last baseline`, `anchor-center` and absolute grid items | partial | Absolute grid items are drawn in their grid area (including spanning lines, `auto` edges, padding/border and insets). `subgrid`, `masonry`, `last baseline` and `anchor-center` are still refused. |
| 8 | 3D transforms that need a perspective, `zoom`, `clip` and `offset-path` | partial | `clip: rect()` for absolutely and fixed positioned boxes is done (percentages are invalid as in Chrome; combining `clip` with `clip-path` is refused with an error). `perspective`, `matrix3d()` with a perspective component, a three-value `transform-origin`, `zoom` and `offset-path` are still refused. All other 3D transforms are done. |
| 9 | `@scope` | done | Scoped rules with root selector lists, bare scopes, `to` limits and nested `@scope`, including `:scope`. Scope proximity between competing scopes is not resolved; see `docs/comparing.md`. |
| 10 | `backdrop-filter` | refused | Only `none` is accepted. |
| 11 | `empty-cells: hide` | done | In the separate borders model, empty cells do not paint their background or border while their space stays in the table. |
| 12 | `revert-layer` | done | Rolls back the whole cascade layer, including important declarations and custom properties; `inherit`, `initial`, `unset` and `revert` also work. |
| 13 | color and bitmap glyphs | done | `COLR` v0 and v1 glyphs are drawn with solid, linear, radial and sweep gradients, transforms, clip boxes, palette alpha and composite modes. `sbix` PNG and `CBDT`/`EBDT` PNG, BGRA and mask bitmaps are drawn as images, with emoji fonts preferred for `Emoji` characters and `.LastResort` skipped by fallback. Monochrome `EBDT` bitmaps are left to outlines when the font has them, as Chrome does. Text shadows apply to both; color glyphs in SVG `<foreignObject>` are rasterized with the object. Mixed text uses CoreText's small-size metrics and advances for Apple Color Emoji, and a word goes on across a change of face in one text node. |
| 14 | malformed table structures | refused | A table part that is not in a table, text next to cells, and something next to cells or columns are refused with an error. |
| 15 | an inside list marker with no line | done | An inside marker on an item whose first child is a block gets its own line before the block, as in Chrome. Default symbolic markers also include Chrome’s 1em gap. |
| 16 | flex or grid boxes more than 40 deep | refused | At most 40 of these boxes can be in each other, as each takes a lot of the stack. |

### 5. large, for other kinds of books

| # | item | status | notes |
| --- | --- | --- | --- |
| 1 | text from right to left | done | Arabic and Hebrew via `unicode-bidi` and `harfrust` RTL shaping; supports `direction`, `unicode-bidi`, `dir` attribute, `<bdi>`, `<bdo>`, logical properties, `text-align`/`text-indent`, wrapped inline start/end borders, `::first-line` backgrounds, outside/inside list markers, RTL `table` columns, and RTL `flex`/`grid` via `taffy`. |
| 2 | `<object>` and `<embed>` | refused | These elements are not drawn. |
| 3 | static form controls | done | Draws `progress`/`meter`, buttons, closed `select`s, common `input`s and `textarea`; see [forms](#forms). |
| 4 | `select` with `multiple` or `size` above 1 | refused | List-box selects are refused with an error. |
| 5 | `input` types that need a native picker | refused | `file`, `date`, `month`, `week`, `time`, `datetime-local`, `range` and `color` are refused with an error. |
| 6 | `<iframe>` | done | Local documents and `srcdoc` are drawn at their CSS box size with the browser's default border and transparent canvas, at the page's resolution; an `#id` fragment scrolls them, and nesting is limited to four. |
| 7 | rolls higher than `MAX_SIDE` | refused | A roll higher than 16384 CSS pixels cannot be cut into pages and fails with an error (`MAX_SIDE`). |

### 6. never

| # | item | status | notes |
| --- | --- | --- | --- |
| 1 | scripts, `<canvas>`, video, sound, animations, events and form submission | refused | Books that have scripts are drawn without them, scripts, events and form submission never run, and animations never run. |

## flex and grid

`display: flex` and `grid` have their places from [`taffy`](https://github.com/DioxusLabs/taffy) (MIT), which is only
layout. Everything else is ours:

- `src/boxes.rs` reads the properties, and `src/layout/flex.rs` calls `taffy` for one box at a time. It asks how large
  each thing in the box is, and our own layout answers. Text, tables, floats and Japanese stay ours.
- Only its features `std`, `calc`, `flexbox` and `grid` are used, which bring nothing that was not there before.
- It never sees that a text is vertical, as our layout already has everything on its side by then.
- On pages, things next to each other are a row like that of a table. A page can end between rows and not in one.

## sticky

Nothing scrolls here. On a page with a fixed size such a box moves away from the edges as its rule says, as in a
browser that shows the top of the page. In a novel it stays where it is.
