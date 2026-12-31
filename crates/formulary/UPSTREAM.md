# upstream

Vendored from [`ophymx/formulary`](https://github.com/ophymx/formulary) at `05dcb3863345169905abc5f91369e3669992373f`
(version 0.3.0, MIT OR Apache-2.0; the STIX Two Math test font is SIL OFL 1.1).

What changed here:

- `read-fonts` 0.43.3 → 0.47.0, `skrifa` 0.46 → 0.50.0 and `harfrust` 0.13 → 0.16.2, so the math parser, metrics,
  shaping and the rest of `cetak-buku` share one font stack (`harfrust` and `usvg` already use those versions).
- Adapted to the `harfrust` 0.16 shaping API and the newer `read-fonts` coverage and GSUB types.
- The WPT corpus test finds `sandbox/wpt/mathml` (or `WPT_MATHML`), fetched by `tools/fetch-wpt.sh`.
- Added the UA stylesheet's 1px inline padding to `mfrac`, fixed `<ms>` vs `<mtext>` space-like handling, and
  kept token source text as word boxes for `Page::words` (empty-width accents included).
- The WPT corpus's linear-scaling invariant accounts for that absolute 1px `mfrac` padding.
