# changelog

All notable changes to this project are documented in this file.
The format follows [Keep a Changelog](https://keepachangelog.com/), and the
project adheres to [Semantic Versioning](https://semver.org/).

## [Unreleased]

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
- **Effects:** CSS masks with gradients/images, alpha or luminance modes and mask composites; `background-blend-mode`;
  `-webkit-box-reflect`; the full set of CSS color filters (brightness, contrast, grayscale, hue-rotate, invert,
  saturate and sepia); SVG `clip-path: url(#id)` references; and effects on inline boxes around blocks, floats and
  absolute boxes. `clip-path: shape()` and CSS `filter: url()` are still refused.
- **SVG:** filters (`feGaussianBlur`, `feDropShadow`, `feOffset`, `feFlood`, `feColorMatrix`, `feComponentTransfer`,
  `feComposite`, `feBlend`, `feMerge`, `feMorphology`, `feConvolveMatrix` and `feDisplacementMap`), small capitals
  (real or synthesized), per-script fallback fonts, `<switch>` conditions, and HTML inside `<foreignObject>` laid out
  with the page engine and drawn as shapes and glyph outlines. Its words are in `Page::words`. Unsupported filter
  primitives and HTML effects are refused with an error.
- **MathML:** presentation MathML with fractions, radicals, scripts, limits, tables, stretchy operators, colors and
  backgrounds, legacy `mfenced` and `ms`, and MathML Core error recovery. It uses a vendored `formulary` and the same
  fonts as the page, including CSS fonts without a MATH table, per-element `font-family` faces and per-glyph fallback;
  CSS `color`, `background-color`, `font-family`, `font-size`, box padding/border/margin/size, dashed and dotted
  borders, `position: relative`/`absolute` out-of-flow boxes, `clip-path: inset()`, visibility, direction, text
  transform, MathML style/shift/depth properties and physical/font-relative length units inside math are carried over.
  HTML phrasing content and pseudo-elements work in `mtext`, annotations render when visible, `USE_TYPO_METRICS` is
  honoured, and SVG `foreignObject`/`switch` and local `iframe`s are drawn where possible. Missing glyphs with no
  fallback and Arabic token text are refused with an error.
- **Other languages:** Arabic and Hebrew from right to left, and hyphens for 11 languages; the `extra-hyphenation` crate feature enables the rest of `hypher`'s languages.
- **Fonts:** TrueType, OpenType, WOFF and WOFF2 of the book, and those of the system for each language.
  `Painter::taken` says which ones were used.
- **Fonts of your choice:** `Painter::use_font` and `Painter::use_font_file` put an installed font or a file before the
  usual ones, for `serif` and the like or for a font that the book asks for and does not have.
- **Black:** `Painter::fix_black` makes text black that print files left at the dark gray of black ink on paper, such as
  (35, 31, 32).
- **Words:** `Page::words` has each word and where it is.
- **Errors:** what cannot be drawn says what and in which element, instead of a page that looks wrong.
- **Your own image library:** `Images` and `Picture` are all that a project has to write. `examples/library` does it for
  `image`.
- **`cetak-buku-epub`:** `Book` reads the zip of an EPUB, with its language, the order of its pages and whether they are
  fixed, flow or are a roll. It puts scrambled fonts right, says which files are protected, and has the links inside a
  book, the encodings of its text and a small XML reader as modules.
- **Examples:** `render` draws a whole book, and `draw` some pages of an unpacked one.
