# implementation

How `cetak-buku` draws, what it knows of [EPUB 3.4](#the-target), and what is [left](#later). How to test it and
compare it with Chrome is in [comparing.md](comparing.md).

## what books need

From the first 17 books in `sandbox/our-epub`, of 12 publishers, most of them from Kobo:

| books | pages | what they use |
| --- | --- | --- |
| 9 comics, one of them a magazine with 585 pages | fixed | one image for each page, which is copied and not drawn |
| Sora & Haena! v01 | fixed | 193 of 211 pages have text with a place in `px`, in 43 fonts of the book, some turned or skewed |
| 4 novels in English | flowing | paragraphs, headings, images, lists, `em` and `pt` |
| 3 novels in Japanese | flowing | vertical text, furigana, numbers that stand upright in it, and the names `serif-ja` and `sans-serif-ja` |

Four more novels came later, all from Yen Press, one of them from BookWalker, and two webtoons from Kadokawa, whose
pages are all one image.

None has a roll, as that is too new. The books of the W3C have four, and our own tests get some.

- The Japanese novels have about 2000 rules each, from a template that both of their publishers use, and few of the
  rules match anything. No novel uses `float`, tables or marks next to text, though the template has rules for them.
  So only a rule that matches something on the page can make it fail.
- None of the novels has a font. All rely on the ones of the reader.
- Kobo adds a script to each page and a `span` around each sentence. Neither changes how a page looks.
- None needs a script.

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
| roll layouts, new in 3.4: pages of the same width below each other without a gap, as webtoons are | should | yes |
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

Older webtoons from Japan have `rendition:flow` as `scrolled-continuous` with fixed pages. They are rolls too.

Few devices support much of this, so books use little of it. That is why the list of CSS comes from
books, and not from the specification.

## the crates

`cetak-buku` takes one document of a book and gives pages as pixels. It does not unpack books, find pages,
write files or use the network. What it needs, it asks the caller for by the name in the book. So a book that is not
trusted cannot reach anything else, and a test does not need an EPUB.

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

What CSS says is not valid is skipped, as a browser does. `width:1468` without a unit is in each page from Kobo. The
same goes for `-o-transform`, while `-webkit-transform` is another name for `transform`.

A font that is missing or broken is told too. For fixed pages, text in another font does not fit into its place.

The other pages of a book can still be drawn. That is up to the caller.

## fixed pages

Done, apart from what is told below. All 211 pages of the book from Kobo are drawn, and 12182 of its 12183 words that
could be compared are less than a pixel from where Chromium 159 has them. With what came later, 79 of the 87 books of
the W3C that show something are drawn.

Lines are as high as `hhea` in the font says, also if the font asks for the values in `OS/2`. Chromium does that on
macOS, and with the others the text of that book is a fifth of its size too high in the bubbles.

All that the book from Kobo has:

- `position`, `top`, `left`, `width`, `height`, `margin`, `overflow` and `z-index`
- `display` as `block`, `inline`, `inline-block` and `none`
- `font-family` with `@font-face`, `font-size`, `color`, `opacity`, `letter-spacing`, `word-spacing` and
  `white-space`
- `transform` with `rotate` and `skewX`
- `img`, `svg` with an `image`, and colors behind them

And what the specification has around it:

- Rolls. The specification only asks for one strip without gaps, and says nothing about files, as it is about
  screens. So all documents are drawn as wide as the widest one, and are saved as one image each. Put below each
  other they are the strip, with no row missing or twice. One that is higher than 16384 has to be cut there, which is
  `MAX_SIDE`. For now it fails, and says so.
- The layout of the book and of each document, and images in the spine.
- WOFF, WOFF2 and scrambled fonts. Unscrambling needs SHA-1 of the identifier of the book.

The page is drawn on the pixels of its largest image, so the image keeps every pixel that has no text on it.

## novels

Done. All pages of the eight novels in English are drawn, in about 2 seconds and with less than 350 MB of memory for
each book. On the seven that were compared, more than 99% of the words are less than a pixel from where Chromium 159
has them. The others are mostly on a line that ends one word earlier or later, as the widths differ by a few
hundredths of a pixel.

- Paragraphs, headings, lists, and images between text
- `text-align` with `justify`, `text-indent`, `line-height`, bold and italic
- Where a line may break, from `icu_segmenter`
- Borders of all kinds and round corners, but not for images
- Tables as in CSS 2.1 and Chromium, with borders that become one, captions, and cells in more than one row or column.
  None of the books here has one, so they are only compared on pages made for that. A page ends between two rows. A
  header is only on the first page, and a row that is higher than a page is an error if it has more than one cell.
- `float` and `clear`, as in Chromium. A page never ends in the middle of a float, and one that is higher than a page
  is an error. No book here has one on a page, so they are only compared on pages made for that.
- `::first-letter`, with the marks around it as in Chromium, so also large letters with text around them
- `::before` and `::after` with texts, `attr()`, counters and quotation marks, which `<q>` also gets
- Pages: their size and margins, what stays together, `orphans` and `widows`, and breaks before a chapter

### black

Some books have the black of a press as the color of their text. In Sora & Haena! it is `#231f1f`, as the text was
taken from what was made for printing. An EPUB does not have the color spaces that would say what black became. So with
`Painter::fix_black`, a color of the CSS becomes black if all of its channels are at most 40, and not more than 16
apart. That has the blacks of InDesign (35, 31, 32), Japan (35, 24, 21) and Europe (29, 29, 27), and leaves
`#333` alone, which is meant to be gray. Pixels of images and shapes in an SVG are not changed.

### what the book does not say

A book that says something else wins, except for the margins.

| what | default |
| --- | --- |
| margins | none, `Paper::margin` says them |
| size of text | 12 pt, which is the 16 px of browsers |
| height of a line | `normal`, so what the font says |
| side of the text | `start`, so not justified |
| colors | black on white |

8% of the width of the page is a good start. At 1424x2000, that leaves 25 lines of about 57 letters in Times with the
`line-height` of 140% that one of the books has. 6% looks cramped, and 10% loses a line.

- The margins are those of the caller, as readers add them. Those in `@page` are not used, as they are 0 in the two
  books that have one, and the text would touch the edge. Those of `body` come on top, but not the 8 px that browsers
  have.
- `hyphens: auto` is drawn without hyphens, which CSS allows. All Japanese novels have it.

### fonts

As browsers do, for each character: the fonts in `font-family` in their order, then those of the system for the
language of the text, then any that has the character. If there is none, the page fails and names the character.

| name | font | without it, such as on Linux |
| --- | --- | --- |
| `serif`, `cursive`, and no name at all | Times New Roman | Liberation Serif, then what fontconfig says |
| `sans-serif` | Arial | Liberation Sans, then the same |
| `monospace` | Courier New | Liberation Mono, then the same |
| `fantasy` | Impact | as `sans-serif` |

These are what Chrome Headless Shell 159 takes on a Mac, except for `monospace`, which is Menlo there. All of them come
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

## Japanese

Done, apart from what is told below. All pages of the three novels in Japanese are drawn, in about 4 seconds for each.
Of their 401,000 characters, 99.7% are less than a pixel from where Chromium 159 has them, and 14 lines end somewhere
else.

- Vertical text with `writing-mode`, `text-orientation` and `text-combine-upright`
- Furigana with `ruby`, and `text-emphasis`
- Which characters may not start or end a line
- Names of sides that go with the text, such as `margin-block-start`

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

Chromium does not know `-epub-text-underline-position`, but the template of the Japanese novels uses it to have its
lines on the right side of the text, so it counts here.

Not supported:

- `sideways-*` in a line of other vertical text, or the other way around.
- `text-transform: full-size-kana`. `full-width` is there, which Chromium does not know.
- A paragraph with lines that go another way than those of the page. Something in a line can have them, as the template
  puts images in the middle of the page with that.

## mathml

Done for presentation MathML, with the vendored [`formulary`](../crates/formulary) crate. The `<math>` subtree is
serialized from the page's tree, parsed with MathML Core error recovery, and laid out with OpenType MATH metrics from a
font that has them: the author's first CSS font is used for its glyphs even without a MATH table, with MATH constants
coming from a CSS font that has MATH, then an installed math font (STIX Two Math, Latin Modern Math, Cambria Math, Noto
Sans Math and others), then the bundled STIX Two Math (SIL OFL 1.1). A CSS `font-family` on a descendant selects its
own face (its own MATH table when it has one) and is inherited through its MathML subtree. Characters missing from a
selected face fall back to that face's CSS font stack, its formula MATH face and the system's fonts for that character;
only when none has the glyph is it an error. Arabic token text is an error; malformed XML is an error. Structurally
invalid elements lay out as `mrow` with MathML Core's warnings, keeping their user-agent styling where it matters (an
invalid `mfrac` keeps its 1px padding and compact, auto-added children; `merror` reserves its 1px red border). Ink
extents are signed, so over/underbars and accents use the real glyph edge, and radicals shrink their box to the MathML
Core line target while the stretched glyph may hang below it.

- Inline `<math>` is an atom in a line and sits on its baseline. `<math display="block">` and CSS `display: block math`
  are block boxes, centered on the page and filling the line width. `display: math` and `display: inline math` are
  inline. CSS on the math element uses the ordinary box model (size, margins, padding, borders, backgrounds, radius,
  transforms, effects, flex, grid, floats, `::first-line` and so on). Inside the formula, CSS `color`,
  `background-color`, `font-family`, `font-size`, `visibility`, `direction`, `text-transform`, `math-style`,
  `math-shift`, `math-depth`, `padding`, `border` (solid, dashed and dotted edges), `margin`, `width`,
  `height` (including percentages on out-of-flow boxes), `position: relative` and `position: absolute` with
  `left`/`right`/`top`/`bottom`/`inset`, `clip-path: inset()`, `background-clip` as the border box, and `box-sizing`
  are carried into the math layout; `color`, `background-color` and `font-size` also override the corresponding
  presentation attributes. CSS physical and font-relative length units (`cm`, `mm`, `in`, `pc`, `q`, `rem`, `ch`,
  `cap`, `ic`, `lh`, `rlh`) are accepted in MathML lengths.
- The display list (glyph ids, rules, backgrounds) is painted with our outlines and `vello_cpu`, so formulas stay
  sharp at any DPI and share the page's scale. Its token text goes into `Page::words`.
- Supported: token elements (`mi`, `mn`, `mo`, `mtext`, `ms`), `mrow`, `mfrac` (including `linethickness` and
  invalid-structure recovery),
  `msqrt`/`mroot`, `msub`/`msup`/`msubsup`, `munder`/`mover`/`munderover` (accents, movable limits), `mmultiscripts`,
  `mtable`/`mtr`/`mtd` (alignment and spans), `mspace`, `mstyle`, `mpadded`, `mphantom`, `merror`,
  `semantics`/`maction`, and legacy `mfenced`. Operator dictionary spacing and forms, stretchy fences and large
  operators (including stretch through embellished wrappers), math variants, script-level `ssty` alternates, colors
  and backgrounds, and right-to-left mirrored rows.
- `mtext`, `annotation` and `annotation-xml` keep HTML phrasing children (styled coloured inline boxes and text) and
  HTML `::first-line`/`::first-letter` work on HTML elements inside `mtext`; display-math elements do not contribute
  a first line or letter to their ancestors. Visible annotations render as `mtext`; hidden ones are dropped.
  `USE_TYPO_METRICS` in a font's OS/2 table selects its typographic line-height.
- Per MathML Core, line breaking inside a formula is ignored (`white-space: nowrap`): a long formula is one box, and
  in a flowing book it is scaled down to fit. Not supported: Arabic-script token content, line breaks inside a
  formula (`<br>` becomes a space in `mtext`), and the rest of CSS on elements inside the formula.

## later

What a book may have and we do not draw, sorted by how likely manga and novels are to need it. EPUB 3.4 says that a
reader should support the CSS that browsers have, so nearly all of it counts. None of it stops one of the 26 books in
the sandbox, so the order is a guess for others. The most useful comes first in each group.

### 1. missed without a word

Each item is either drawn, partial, or refused. `done` means that it is drawn, and [what it
found](comparing.md#what-it-found) has what is still wrong with it:

| # | item | status | notes |
| --- | --- | --- | --- |
| 1 | `hyphens` | partial | `none` and `manual` work for soft hyphens. `auto` uses `hypher` for 11 common languages (`en`, `fr`, `de`, `it`, `es`, `pt`, `nl`, `pl`, `ru`, `uk`, `sv`). CJK (`ja`, `zh`, `ko`) breaks per character via `icu_segmenter` rather than hyphenation. Other languages stay unhyphenated. |
| 2 | CSS nesting | done | `div { p { … } }`, `&.alt`, `> span`, and nested `@media` / `@supports`. |
| 3 | closed `<details>` | done | Hides its content (including direct text nodes) and keeps only its first `<summary>`. |
| 4 | Japanese spacing | done | `text-autospace` adds a 1/8em gap between wide CJK and ASCII letters/digits, `text-spacing-trim` trims brackets and stops (`normal`, `trim-start`, `trim-both`, `trim-all`, `space-all`), and `hanging-punctuation` lets end stops hang (`allow-end`, `force-end`, `last`). |
| 5 | wrapping / shape / tabs / box-decoration-break | done | `shape-outside` (`circle`, `ellipse`, `inset`, `polygon`), `text-wrap` / `text-wrap-mode` / `text-wrap-style` (`balance` for 2–6 lines with no floats), `tab-size` stops, and `box-decoration-break: clone` across line and page breaks. |
| 5 | logical corners | done | `border-start-start-radius` and the other logical corners follow the writing mode. |
| 5 | underline gaps | done | Underlines skip descenders via `text-decoration-skip-ink` (`auto`, `none`, `all`). |

### 2. likely in a book

| # | item | status | notes |
| --- | --- | --- | --- |
| 1 | selectors | done | `:nth-child()` (with `of`), `:nth-last-child()`, `:nth-of-type()`, `:nth-last-of-type()`, `:first-of-type`, `:last-of-type`, `:only-child`, `:only-of-type`, `:empty`, `:is()`, `:where()`, `:not()` with selector lists, `:has()`, `:lang()` and `:scope`. |
| 2 | `@supports` | done | Declarations, `not` / `and` / `or`, and `selector()`. |
| 2 | `@layer` | done | Cross-sheet ordering, anonymous/nested layers, and reversed `!important` layers. |
| 2 | `@container` | done | `container-type`, `container-name`, `container` shorthand, named and anonymous queries, `min-`/`max-` and range syntax, `inline-size`/`block-size`/`width`/`height`/`orientation`, `not`/`and`/`or`, and nested `@container` (up to 3 layout passes). |
| 3 | background images and shorthand | done | `url(...)` images, `background-clip` (including `text`), `background-origin`, `background-size: contain`/`cover`, and the `background` shorthand. |
| 4 | `border-radius` with `overflow` / images | done | Clips `overflow` containers, `<img>` and `<svg>`. |
| 5 | `text-shadow`, `box-shadow`, `text-stroke` | done | Outer and inset `box-shadow` and `text-shadow` (with `vello_cpu` Gaussian blur), `-webkit-text-stroke` and `-webkit-text-fill-color`. |
| 6 | inline `position: relative` / `sticky`, `vertical-align: top` / `bottom` | done | For inline elements in a line. |
| 7 | `::first-line`, `::marker`, images in `content` and list markers | done | `::first-line`, `::marker`, `list-style-image: url(...)`, and `content: url(...)`. |
| 8 | block with another writing mode | done | Works for in-flow and out-of-flow (`absolute` / `fixed`) blocks. |
| 9 | block inside styled inline | done | Splits the inline box around block children so outer edges stay only on the first/last parts. |

### 3. sometimes

| # | item | status | notes |
| --- | --- | --- | --- |
| 1 | `outline`, `aspect-ratio` and `object-position` | done | `outline` shorthand and longhands draw outside the border box (solid, dashed, dotted, double, respecting `border-radius` and `outline-offset`). `aspect-ratio` applies to blocks, out-of-flow boxes, inline-blocks, and replaced elements. `object-position` positions `<img>`, `<svg>`, and `content: url(...)`. |
| 2 | font features | done | `font-feature-settings`, `font-kerning`, `font-variant-ligatures`, `font-variant-numeric`, `font-variant-east-asian`, `font-variant-position`, `font-variation-settings`, `font-stretch`, `font-size-adjust`, and `petite-caps`, `all-petite-caps`, `unicase`, and `titling-caps` via `harfrust`. |
| 3 | `initial-letter` and ruby properties | done | `initial-letter` floats and scales `::first-letter` (with raised cap offset when sink is smaller than size). `ruby-align`, `ruby-merge`, `ruby-overhang`, and `ruby-position: inter-character` are supported. |
| 4 | columns | done | `columns` with its longer forms, `column-gap`, `column-rule`, `column-fill`, `column-span`, and `break-*` for columns, also with `-webkit-`, in all directions, and from one page to the next. Columns in columns, `column-span` on something that is not directly in the box, a new page in columns, and a `float` that is higher than a column are refused. |
| 5 | `scale`, `rotate` and `translate` properties | done | Applied before `transform` in CSS Transforms 2 order (`translate`, `rotate`, `scale`, `transform`), respecting `transform-origin`. Fixes the silent drop of `translate`. |
| 6 | other gradients, vertical gradients, and `border-image` | done | `radial-gradient`, `conic-gradient`, `repeating-*` gradients, and gradients behind vertical text are done, and go on from one page to the next. So is `border-image` with all of its parts, also with `-webkit-`, but not on an element in more than one line. `-webkit-linear-gradient` and the other old forms, and a hint between two colors are refused. |
| 7 | `clip-path`, `mask`, `filter` and blend modes | partial | `clip-path` (all shapes but `shape()`, with `padding-box` and such), `isolation`, all 16 `mix-blend-mode` values, and `filter` (`blur`, `drop-shadow`, `opacity`) are done, also for a part of a line. `clip-path: url()`, `mask`, `background-blend-mode`, `-webkit-box-reflect` and color-matrix `filter` functions are refused, and so are these effects on an element in a line that has a block, a float or an absolute position in it. |
| 8 | SVG gaps | partial | Filters and small capitals in an SVG are refused; `<foreignObject>` only draws simple sized, coloured HTML boxes and refuses other HTML, and `<switch>` selects a supported child. Its text is drawn by `usvg` with our choice of fonts; if a text has letters of two scripts, all of them take the font of the second one if that has them all, where a browser uses two fonts. |
| 9 | `text-overflow: ellipsis` | done | In each direction. A text of its own, such as `text-overflow: "-"`, is refused. |
| 9 | `<fieldset>`, `<legend>` and `<dialog>` | done | The legend is on the border. A legend in a `<fieldset>` with `overflow` is refused. A closed dialog is not there. |
| 10 | unusual table captions | refused | A caption of a table that is in a line, in `flex` or `grid`, or has `position: absolute`. |

### 4. rare

1. Colors made from another one with `from`, and `currentcolor` in `color-mix()`.
2. `calc()` where only a number can be, such as in `z-index`, and its larger functions such as `round()` and `mod()`.
3. String markers (`list-style-type: "<string>"`) and `arabic-indic`, `persian`, `hebrew`, `armenian`, `georgian`,
   `cjk-ideographic`, and `disclosure-*` counters are done, and so is `<ol reversed>`. `counter-reset: reversed()`,
   `@counter-style` and a gradient as the marker are refused.
4. `word-break: auto-phrase`, and the fonts of the system by name, such as `font: caption`.
5. `-webkit-box`, the older `flex`.
6. `subgrid`, `masonry` and `last baseline`.
7. `perspective`, a `matrix3d()` that has one, `zoom`, `clip` and `offset-path`. All other 3D transforms are done.

### 5. large, for other kinds of books

1. Text from right to left, such as Arabic and Hebrew. **Done** (`unicode-bidi` already in `Cargo.lock` + `harfrust`
   RTL shaping; supports `direction`, `unicode-bidi`, `dir` attribute, `<bdi>`, `<bdo>`, logical properties,
   `text-align`/`text-indent`, wrapped inline start/end borders, `::first-line` backgrounds, outside/inside list
   markers, RTL `table` columns, and RTL `flex`/`grid` via `taffy`).
2. `<object>`, `<embed>` and forms. `<iframe>` is partial: a local HTML frame is drawn at its size and an `#id` fragment scrolls it, but scripts and events never run.

### 6. never

Scripts with `<canvas>`, video, sound and animations. 17 of the books have scripts, and are drawn without them.

## flex and grid

`display: flex` and `grid` have their places from [`taffy`](https://github.com/DioxusLabs/taffy) (MIT), which is only
layout. Everything else is ours:

- `src/boxes.rs` reads the properties, and `src/layout/flex.rs` calls `taffy` for one box at a time. It asks how large
  each thing in the box is, and our own layout answers. Text, tables, floats and Japanese stay ours.
- Only its features `std`, `calc`, `flexbox` and `grid` are used, which bring nothing that was not there before.
- It never sees that a text is vertical, as our layout already has everything on its side by then.
- On pages, things next to each other are a row like that of a table. A page can end between rows and not in one, and
  a row that is higher than a page is an error.
- At most 40 of these boxes can be in each other, as each one takes a lot of the stack.

`subgrid`, `masonry`, `last baseline`, and an absolute position in an area of a grid are not supported, and neither is
`-webkit-box`, which is an older `flex` with other rules.

## sticky

Nothing scrolls here. On a page with a fixed size such a box moves away from the edges as its rule says, as in a
browser that shows the top of the page. In a novel it stays where it is.

