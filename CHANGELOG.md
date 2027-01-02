# changelog

All notable changes to this project are documented in this file.
The format follows [Keep a Changelog](https://keepachangelog.com/), and the
project adheres to [Semantic Versioning](https://semver.org/).

## [Unreleased]

Nothing yet!

## [0.0.1] - 2027-01-02

The first version.

### Added

- **Fixed pages:** text, SVG and images where the book puts them, on the pixels of the art. An image that is all of a
  page keeps its pixels. Rolls are drawn as one strip of pages with the same width.
- **Novels:** text on as many pages as it needs, with a size, margins and DPI of your choice. Lists, tables, floats,
  `shape-outside`, columns, flex, grid and large first letters work, and so do `orphans`, `widows` and breaks.
- **Japanese:** vertical text in both directions, furigana, emphasis marks, upright numbers, and the spacing of brackets
  and stops.
- **Forms:** static `progress`/`meter`, buttons, closed `select`s, common `input`s (text-like, `password`, checkbox,
  radio, submit/reset/button, image and hidden) and `textarea`, with native-like state colors and CSS box styling.
  List-box selects, native picker inputs, scripts and form submission are refused.
- **`shape-outside`:** `path()`, `shape()`, `url(...)` alpha masks with intrinsic image size, and `margin-box`,
  `border-box`, `padding-box` and `content-box` reference boxes, along with basic shapes.
- **Pagination and mixed writing modes:** captions in inline, flex, grid and absolutely positioned tables; table,
  flex and grid rows and floats higher than a page or column are cut across pages or columns; blocks, table cells,
  positioned and sticky boxes work in mixed writing modes, and a tall block with another writing mode is cut across
  pages.
- **Effects:** CSS masks with gradients/images, alpha or luminance modes, mask composites, `mask-clip: no-clip`,
  `mask-box-image`/`-webkit-mask-box-image`; `background-blend-mode`; `-webkit-box-reflect`; the full set of CSS color
  filters (brightness, contrast, grayscale, hue-rotate, invert, saturate and sepia) and SVG `filter: url()` references;
  `clip-path` shapes including `shape()`, SVG references (also transformed or in another file) and effects on inline
  boxes around blocks, floats and absolute boxes. Masked inline text follows line fragments and reflections do not
  wrap inline text, as in browsers.
- **SVG:** every filter primitive (blur, drop shadow, offset, flood, color matrix, component transfer, composite, blend,
  merge, morphology, convolution, displacement, image, tile, turbulence and lighting), including rotated and skewed
  transforms; small capitals (real or synthesized), per-script fallback fonts, `<switch>` conditions, and HTML inside
  `<foreignObject>` laid out with the page engine and drawn as shapes and glyph outlines, including images, conic
  gradients, masks, filters, nested SVG and MathML. Its words are in `Page::words`. Cases SVG cannot express are
  rasterized for that object; an `iframe` inside `<foreignObject>` and overly wide rotated filters are refused with an
  error.
- **Frames:** local HTML/XHTML `<iframe>` documents and `srcdoc` are drawn at their CSS box size and the page's
  resolution, with the browser border, transparent canvas and `#id` anchor scrolling. Scripts and events never run,
  and nesting is limited to four.
- **MathML:** presentation MathML with fractions, radicals, scripts, limits, tables, stretchy operators, colors and
  backgrounds, legacy `mfenced` and `ms`, and MathML Core error recovery. It uses a vendored `formulary` and the same
  fonts as the page, including CSS fonts without a MATH table, per-element `font-family` faces and per-glyph fallback;
  CSS `color`, `background-color`, `font-family`, `font-size`, box padding/border/margin/size, dashed and dotted
  borders, `position: relative`/`absolute` out-of-flow boxes, visibility, direction, text transform, MathML
  style/shift/depth properties and physical/font-relative length units inside math are carried over. CSS effects on
  elements inside a formula - gradients and images, `border-radius`, `box-shadow`, `outline`, `opacity`, transforms,
  `clip-path`, masks, filters, blending, isolation, `text-shadow` and `text-decoration` - are drawn in formula groups,
  and explicit `<br>` line breaks use the font's line height. HTML phrasing content and pseudo-elements work in
  `mtext`, annotations render when visible, `USE_TYPO_METRICS` is honoured, and SVG `foreignObject`/`switch` and local
  `iframe`s are drawn where possible. Missing glyphs with no fallback and Arabic token text are refused with an error.
- **Other languages:** Arabic and Hebrew from right to left, and hyphens for 11 languages; the `extra-hyphenation` crate feature enables the rest of `hypher`'s languages.
- **Fonts:** TrueType, OpenType, WOFF and WOFF2 of the book, and those of the system for each language.
  `Painter::taken` says which ones were used.
- **Color and bitmap glyphs:** `COLR` v0 and v1 color glyphs with solid, linear, radial and sweep gradients,
  transforms, clip boxes, palette alpha and composite modes; `sbix` and `CBDT` bitmap glyphs, monochrome `EBDT` when
  the font has no outlines, emoji fallback, text shadows on them, and mixed text whose emoji follow Chrome's
  small-size metrics and words stay whole across fallback faces. Color glyphs in SVG `<foreignObject>` are rasterized
  with the object.
- **Fonts of your choice:** `Painter::use_font` and `Painter::use_font_file` put an installed font or a file before the
  usual ones, for `serif` and the like or for a font that the book asks for and does not have.
- **Cascade:** CSS layers work across style sheets, including anonymous and nested layers, and `revert-layer` rolls
  back to the previous layer. `@scope` matches rules only inside its roots and `to` limits, including `:scope` and
  nested scopes.
- **Other CSS values and layout:** relative colors (`rgb(from ...)` and other spaces) and `color-mix()` with
  `currentcolor`; numeric `calc()` and `abs()`, `mod()`, `rem()`, `round()`, `hypot()` and `tan2()`; system font
  keywords (`font: caption`, `icon`, `menu`, `message-box`, `small-caption`, `status-bar`); `clip: rect()`;
  absolute grid items placed in their grid areas; `empty-cells: hide`; `-webkit-box` with its older `box-*`
  properties; and inside list markers on items that start with a block.
- **Black:** `Painter::fix_black` makes text black that print files left at the dark gray of black ink on paper, such as
  (35, 31, 32).
- **Words:** `Page::words` has each word and where it is.
- **Errors:** what cannot be drawn says what and in which element, instead of a page that looks wrong.
- **Your own image library:** `Images` and `Picture` are all that a project has to write. `examples/library` does it for
  `gambaran`.
- **`cetak-buku-epub`:** `Book` reads the zip of an EPUB, with its language, the order of its pages and whether they are
  fixed, flow or are a roll. It puts scrambled fonts right, says which files are protected, and has the links inside a
  book, the encodings of its text and a small XML reader as modules.
- **Examples:** `render` draws a whole book, and `draw` some pages of an unpacked one.
- **Python bindings (`cetak-buku-python`):** `Book`, `Painter`, `Page`, `Word`, `Options`, `Paper`, `PageLayout`,
  `size_of`, and typed exceptions built with `pyo3`/`maturin` (CPython 3.12+ stable ABI and 3.14t/3.15 free-threaded),
  backed by `gambaran` for EPUB 3.4 raster images (AVIF, GIF, JPEG, JPEG XL, PNG, WebP) and pinned `png` for PNG output,
  plus CI and private PyPI release workflows.
