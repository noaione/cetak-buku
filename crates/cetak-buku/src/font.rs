//! Finds the font for each character, and places glyphs.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use crate::families::{JAPANESE, KOREAN, SIMPLIFIED, TRADITIONAL, of_language};
use fontdb::{Database, FaceInfo, ID, Source as Place};
use harfrust::font::Source as Bytes;
use harfrust::font::glyph::outline::{DrawMemory, DrawOptions, PathSink};
use harfrust::font::metrics::LineBox;
use harfrust::font::variation::Variation;
use harfrust::{Buffer, Direction, Feature, Font, GlyphId, ShapeOptions, ShaperFont, Tag, shape};
use icu_properties::CodePointSetData;
use icu_properties::props::Emoji;
use read_fonts::model::glyph::bitmap::{BitmapSource, Origin, Pixels as FontPixels};
use read_fonts::model::glyph::color::PaintSink;
use usvg::{FontData, FontFamily, FontKey, FontResolver};
use vello_cpu::kurbo::{Affine, BezPath};

use crate::css::{FontFace, Source};
use crate::style::{Caps, FontStyle, FontUnit, LineHeight, LineStyle, Property, Style, Thickness};
use crate::{Files, PaintError, open};
use formulary::MathFont;

/// Math fonts of the systems, for text in `<math>` when the book has no math font.
const MATH_FONTS: &[&str] = &[
    "STIX Two Math",
    "Latin Modern Math",
    "Cambria Math",
    "Noto Sans Math",
    "DejaVu Math TeX Gyre",
    "STIXGeneral",
];

/// The math font that `formulary` ships for tests, used when no system math font is installed.
const STIX_TWO_MATH: &[u8] = include_bytes!("../../formulary/fonts/STIXTwoMath-Regular.otf");

/// What has the characters that text fonts do not, such as arrows and stars.
const SYMBOLS: &[&str] = &[
    "Apple Symbols",
    "Segoe UI Symbol",
    "DejaVu Sans",
    "Noto Sans Symbols",
    "Noto Sans Symbols2",
    "Arial Unicode MS",
];

/// What has colored or bitmap characters, such as emoji.
const EMOJI: &[&str] = &[
    "Apple Color Emoji",
    "Noto Color Emoji",
    "Segoe UI Emoji",
    "Segoe UI Symbol",
    "Twemoji Mozilla",
    "EmojiOne Color",
    "Noto Emoji",
];

/// What stands for a kind of font, as in a browser. Those of Liberation have letters of the same width
/// as the ones before them, for computers without those.
const GENERIC: &[(&str, &[&str])] = &[
    ("serif", &["Times New Roman", "Liberation Serif"]),
    ("sans-serif", &["Arial", "Liberation Sans"]),
    ("monospace", &["Courier New", "Liberation Mono"]),
    ("cursive", &["Times New Roman", "Liberation Serif"]),
    ("fantasy", &["Impact", "Arial", "Liberation Sans"]),
];

/// What `taken` calls the characters that the fonts of a text do not have.
const OTHERS: &str = "other characters";

/// How many bytes a font can have once it is unpacked.
const MAX_FONT: u32 = 128 << 20;

/// From here on a font is bold.
const BOLD: u16 = 600;

/// Where a bitmap glyph goes and how large it is, in its font's own pixels.
#[derive(Debug, Clone, Copy)]
pub struct BitmapMetrics {
    pub width: u32,
    pub height: u32,
    pub ppem_x: u16,
    pub ppem_y: u16,
    pub x_bearing: i32,
    pub y_bearing: i32,
    pub inner_x_bearing: i32,
    pub inner_y_bearing: i32,
    /// Whether the inner bearings are of the top left or bottom left corner.
    pub top_left: bool,
    pub units_per_em: u16,
    pub mask: bool,
}

/// The pixels of a bitmap glyph, as its font stores them.
pub enum BitmapPixels {
    Png(Vec<u8>),
    Rgba(Vec<u8>),
    Mask(Vec<u8>),
}

pub struct BitmapGlyphData {
    pub pixels: BitmapPixels,
    pub metrics: BitmapMetrics,
}

static NEXT_FACE: AtomicUsize = AtomicUsize::new(1);

/// A font at any size.
#[derive(Clone)]
pub struct Face {
    font: Font,
    /// A number of its own, so that caches can tell two faces apart.
    id: usize,
    /// The font has a table of bitmaps, whatever the glyph.
    has_bitmaps: bool,
    /// The font has outlines of its own, so its monochrome bitmaps are hints only.
    has_outlines: bool,
    /// Its number in the file.
    index: u32,
    /// For a font of the system.
    name: String,
    /// What the font does not have itself, and is made from its normal letters.
    pub fake: Fake,
    /// The variation settings that `font` has, so that another setting keeps the others.
    variations: Vec<Variation>,
    /// How far lines are apart, as parts of the size of the text: above and below the baseline, and
    /// what is between them.
    line: [f64; 3],
    /// How thick the font wants a line under the text to be.
    underline: Option<f64>,
    x_height: f64,
    cap_height: Option<f64>,
}

/// Letters that are made bold or slanted, as browsers do for a font without such ones.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Fake {
    pub bold: bool,
    pub slanted: bool,
}

/// How far a slanted letter goes to the right for each pixel up.
const SLANT: f64 = 0.25;

/// How a letter stands in its line.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Stand {
    /// On its baseline, which is on its side in vertical text.
    Along,
    /// Upright in vertical text, and as wide as this times what it is.
    Upright(f64),
}

impl Stand {
    /// What is `right` and `down` of a place, as a letter sees it.
    pub fn from(self, x: f64, y: f64, right: f64, down: f64) -> (f64, f64) {
        match self {
            Self::Along => (x + right, y + down),
            // A line goes down the page, and the next one is on its left.
            Self::Upright(times) => (x + down, y - right * times),
        }
    }
}

/// The place of a line of text around its baseline, in whole pixels, as Chromium has it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Metrics {
    pub ascent: f64,
    pub descent: f64,
    pub gap: f64,
    pub x_height: f64,
}

impl Metrics {
    /// Those of vertical text, where all letters are around the middle of a line.
    pub fn central(self) -> Self {
        let height = self.ascent + self.descent;
        let descent = (height / 2.0).floor();
        Self {
            ascent: height - descent,
            descent,
            ..self
        }
    }
}

/// A line that is drawn with the text, from its top, where the baseline is 0.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Line {
    pub top: f64,
    /// Not in whole pixels yet.
    pub thickness: f64,
    pub style: LineStyle,
    /// How far below its top that of the second one of a double line is, or the middle of a wave.
    pub second: f64,
    /// Whether it goes through the text, and so is on top of it.
    pub through: bool,
    /// Whether it leaves gaps where glyph outlines cross it.
    pub skip_ink: bool,
}

/// A glyph from where the last one ended, in pixels, with y going up.
#[derive(Debug, Clone, Copy)]
pub struct Glyph {
    pub id: u32,
    pub x: f64,
    pub y: f64,
    pub advance: f64,
    /// Which byte of the text it is for.
    pub at: usize,
}

impl Face {
    fn new(font: Font) -> Option<Self> {
        let metrics = font.metrics();
        let em = f64::from(metrics.units_per_em);
        if em <= 0.0 {
            return None;
        }
        let is_there =
            |line: &LineBox| line.ascender.to_f64() != 0.0 || line.descender.to_f64() != 0.0;
        // OS/2 `USE_TYPO_METRICS` asks for typographic metrics when present.
        let typo = metrics
            .use_typo_metrics
            .then(|| metrics.typo_line.filter(is_there))
            .flatten();
        let hhea = typo.or_else(|| metrics.hhea_line.filter(is_there));
        let line = hhea.or_else(|| metrics.h_line())?;
        let of = |value: f64| value / em;
        let style = font.style_metrics();
        let underline = style
            .underline
            .as_ref()
            .map(|one| of(one.thickness.to_f64()));
        let x_height = metrics.x_height.map(|x| x.to_f64()).filter(|&x| x > 0.0);
        let has_bitmaps = !font.bitmap_strikes().is_empty();
        let has_outlines = !font.outline_glyphs().is_empty();
        Some(Self {
            id: NEXT_FACE.fetch_add(1, Ordering::Relaxed),
            has_bitmaps,
            has_outlines,
            line: [
                of(line.ascender.to_f64()),
                -of(line.descender.to_f64()),
                of(line.line_gap.to_f64()),
            ],
            underline: underline.filter(|&thickness| thickness > 0.0),
            x_height: x_height.map_or(0.5, of),
            cap_height: metrics
                .cap_height
                .map(|cap| of(cap.to_f64()))
                .filter(|&cap| cap > 0.0),
            fake: Fake::default(),
            variations: Vec::new(),
            name: String::new(),
            index: 0,
            font,
        })
    }

    /// The font for text of this size that looks like `want`, where `look` is what it is without a change.
    fn fitted(&self, size: f64, want: Look, look: Look) -> Self {
        let axes = self.font.axes();
        let has = |tag: &[u8; 4]| axes.get_by_tag(Tag::new(tag)).is_some();
        let set = |tag: &[u8; 4], value| Variation::new(Tag::new(tag), value);
        let size = has(b"opsz").then(|| set(b"opsz", size as f32));
        // Only map CSS 100..900 weights onto fonts whose `wght` axis uses that scale
        // (Skia uses ~0.48..3.2 with default 1.0, so passing 400 clamped it to ultra-bold).
        let weight = axes
            .get_by_tag(Tag::new(b"wght"))
            .filter(|axis| axis.max_value() > 10.0)
            .map(|axis| {
                set(
                    b"wght",
                    f32::from(want.weight).clamp(axis.min_value(), axis.max_value()),
                )
            });
        let fake = Fake {
            bold: want.weight >= BOLD && look.weight < BOLD && weight.is_none(),
            slanted: want.slanted && !look.slanted,
        };
        let all: Vec<Variation> = size.into_iter().chain(weight).collect();
        let found = match all.is_empty() {
            true => None,
            false => Self::new(self.font.instance_builder().variations(all.clone()).build()),
        };
        match found {
            Some(found) => Self {
                id: self.id,
                fake,
                variations: all,
                name: self.name.clone(),
                index: self.index,
                ..found
            },
            None => Self {
                fake,
                ..self.clone()
            },
        }
    }

    /// Where its file is in memory, which no other one has.
    fn bytes(&self) -> Option<*const u8> {
        self.data().map(|data| data.as_ptr())
    }

    /// The bytes that this font was read from, when it has a flat file.
    pub(crate) fn data(&self) -> Option<&[u8]> {
        match self.font.source() {
            Bytes::Blob(data) => Some(data.as_ref()),
            Bytes::TableFunction(_) => None,
        }
    }

    /// Its number in the file.
    pub(crate) fn face_index(&self) -> u32 {
        self.index
    }

    /// Whether this is the same face in the same state, although it may be
    /// another `Arc`.
    pub(crate) fn same_face(&self, other: &Self) -> bool {
        self.bytes() == other.bytes()
            && self.index == other.index
            && self.fake == other.fake
            && self.variations == other.variations
    }

    /// Whether this font can lay out MathML.
    fn has_math(&self) -> bool {
        self.data()
            .is_some_and(|data| MathFont::probe(data, self.face_index()))
    }

    /// How thick the line around each letter is that makes it bold.
    pub fn bolder(&self, size: f64) -> Option<f64> {
        // The numbers of Skia: a 24th of small text, and a 32nd of large one.
        let part = (size.clamp(9.0, 36.0) - 9.0) / 27.0;
        let times = 1.0 / 24.0 + part * (1.0 / 32.0 - 1.0 / 24.0);
        self.fake.bold.then_some(size * times)
    }

    pub fn metrics(&self, size: f64) -> Metrics {
        if self.apple_emoji() {
            let ascent = self.emoji_ascent(size);
            let ratio = match self.line[0] {
                0.0 => 0.3125,
                one => self.line[1] / one,
            };
            let descent = ascent * ratio;
            return Metrics {
                ascent: ascent.round(),
                descent: descent.round(),
                gap: 0.0,
                x_height: self.x_height * size,
            };
        }
        let [ascent, descent, gap] = self.line.map(|part| part * size);
        Metrics {
            ascent: ascent.round(),
            descent: descent.round(),
            gap: gap.max(0.0).round(),
            x_height: self.x_height * size,
        }
    }

    /// Whether this is Apple's color emoji font, whose CoreText metrics grow differently at small sizes.
    fn apple_emoji(&self) -> bool {
        self.name.to_ascii_lowercase().contains("apple color emoji")
    }

    /// The ascent CoreText gives Apple's emoji at `size`: more than an em below 24 px.
    fn emoji_ascent(&self, size: f64) -> f64 {
        if size <= 16.0 {
            size * 1.25
        } else if size <= 24.0 {
            12.0 + size * 0.5
        } else {
            size
        }
    }

    /// How long one of a unit is that comes from the font.
    pub fn unit(&self, unit: FontUnit, style: &Style) -> f64 {
        let em = style.em();
        let wide = |letter: char| {
            let glyphs = self
                .has(letter)
                .then(|| self.shape(letter.encode_utf8(&mut [0; 4]), em, true));
            let glyphs = glyphs.and_then(Result::ok);
            glyphs.map(|glyphs| glyphs.iter().map(|glyph| glyph.advance).sum())
        };
        match unit {
            FontUnit::Zero => wide('0').unwrap_or(em / 2.0),
            FontUnit::Kanji => wide('水').unwrap_or(em),
            FontUnit::Small => self.x_height * em,
            FontUnit::Capital => self
                .cap_height
                .map_or(self.metrics(em).ascent, |cap| cap * em),
            FontUnit::Line => match style.line_height {
                LineHeight::Normal => {
                    let metrics = self.metrics(em);
                    metrics.ascent + metrics.descent + metrics.gap
                }
                LineHeight::Times(times) => times * em,
                LineHeight::Is(length) => length.value,
            },
        }
    }

    /// How thick a line next to text of this size is, as browsers have it.
    pub fn thickness(&self, thickness: Thickness, size: f64) -> f64 {
        let found = match thickness {
            Thickness::Auto => size / 10.0,
            Thickness::Font => self.underline.unwrap_or(0.1) * size,
            Thickness::Is(length) => length.value.round(),
        };
        found.max(1.0)
    }

    pub fn has(&self, letter: char) -> bool {
        self.font.charmap().map_unicode(letter).is_some()
    }

    pub fn x_height(&self) -> f64 {
        self.x_height
    }

    /// Applies `font-stretch` (`wdth`) and `font-variation-settings` when supported by this font.
    pub fn with_variations(self: &Arc<Self>, stretch: f64, custom: &[([u8; 4], f64)]) -> Arc<Self> {
        if (stretch - 100.0).abs() < f64::EPSILON && custom.is_empty() {
            return Arc::clone(self);
        }
        let axes = self.font.axes();
        let mut all = self.variations.clone();
        let mut changed = false;
        let mut set = |tag: &[u8; 4], value: f32| {
            let tag = Tag::new(tag);
            if axes.get_by_tag(tag).is_none() {
                return;
            }
            match all.iter_mut().find(|one| one.tag == tag) {
                Some(one) if one.value == value => {}
                Some(one) => {
                    one.value = value;
                    changed = true;
                }
                None => {
                    all.push(Variation::new(tag, value));
                    changed = true;
                }
            }
        };
        if (stretch - 100.0).abs() >= f64::EPSILON {
            set(b"wdth", stretch as f32);
        }
        for &(tag, value) in custom {
            set(&tag, value as f32);
        }
        if !changed {
            return Arc::clone(self);
        }
        match Self::new(self.font.instance_builder().variations(all.clone()).build()) {
            Some(found) => Arc::new(Self {
                id: self.id,
                fake: self.fake,
                variations: all,
                name: self.name.clone(),
                index: self.index,
                ..found
            }),
            None => Arc::clone(self),
        }
    }

    /// The glyphs for `text` from left to right. Without `ligatures`, each letter has its own.
    pub fn shape(&self, text: &str, size: f64, ligatures: bool) -> Result<Vec<Glyph>, PaintError> {
        self.place(text, size, ligatures, false, false, Caps::Normal, &[])
    }

    /// The same with the small capitals and OpenType feature overrides of the style.
    pub fn shape_with(
        &self,
        text: &str,
        size: f64,
        ligatures: bool,
        caps: Caps,
        extra: &[([u8; 4], u32)],
    ) -> Result<Vec<Glyph>, PaintError> {
        self.place(text, size, ligatures, false, false, caps, extra)
    }

    /// Shapes `text` from right to left (visual glyph order, logical byte clusters).
    pub fn shape_rtl_with(
        &self,
        text: &str,
        size: f64,
        ligatures: bool,
        caps: Caps,
        extra: &[([u8; 4], u32)],
    ) -> Result<Vec<Glyph>, PaintError> {
        self.place(text, size, ligatures, false, true, caps, extra)
    }

    /// Whether the font has its own small capital for a letter.
    pub fn has_small(&self, letter: char, caps: Caps) -> Result<bool, PaintError> {
        let text = letter.to_string();
        let ids = |caps| {
            let all = self.place(&text, 1.0, true, false, false, caps, &[]);
            all.map(|all| all.iter().map(|one| one.id).collect::<Vec<_>>())
        };
        Ok(ids(caps)? != ids(Caps::Normal)?)
    }

    /// The glyphs for `text` from top to bottom, from the middle of the line. Each advance goes down.
    pub fn shape_down(&self, text: &str, size: f64) -> Result<Vec<Glyph>, PaintError> {
        self.place(text, size, true, true, false, Caps::Normal, &[])
    }

    /// The same with OpenType feature overrides.
    pub fn shape_down_with(
        &self,
        text: &str,
        size: f64,
        extra: &[([u8; 4], u32)],
    ) -> Result<Vec<Glyph>, PaintError> {
        self.place(text, size, true, true, false, Caps::Normal, extra)
    }

    #[allow(clippy::too_many_arguments)]
    fn place(
        &self,
        text: &str,
        size: f64,
        ligatures: bool,
        down: bool,
        rtl: bool,
        caps: Caps,
        extra: &[([u8; 4], u32)],
    ) -> Result<Vec<Glyph>, PaintError> {
        let mut buffer = Buffer::new();
        buffer.push_str(text);
        buffer.guess_segment_properties();
        if down {
            buffer.set_direction(Direction::TopToBottom);
        } else if rtl {
            buffer.set_direction(Direction::RightToLeft);
        } else {
            buffer.set_direction(Direction::LeftToRight);
        }
        let off = |tag: &[u8; 4]| Feature::new(Tag::new(tag), 0, ..);
        let on = |tag: &[u8; 4]| Feature::new(Tag::new(tag), 1, ..);
        let mut features = match ligatures {
            true => Vec::new(),
            false => vec![off(b"liga"), off(b"clig")],
        };
        match caps {
            Caps::Normal => {}
            Caps::Small => features.push(on(b"smcp")),
            Caps::AllSmall => {
                features.push(on(b"smcp"));
                features.push(on(b"c2sc"));
            }
            Caps::Petite => features.push(on(b"pcap")),
            Caps::AllPetite => {
                features.push(on(b"pcap"));
                features.push(on(b"c2pc"));
            }
            Caps::Unicase => features.push(on(b"unic")),
            Caps::Titling => features.push(on(b"titl")),
        }
        for &(tag, value) in extra {
            features.push(Feature::new(Tag::new(&tag), value, ..));
        }
        let options = ShapeOptions::new().features(&features);
        shape(&ShaperFont::new(&self.font), &mut buffer, options)
            .map_err(|error| PaintError::Text(format!("cannot place `{text}`: {error}")))?;
        let times = size / f64::from(self.font.metrics().units_per_em);
        let emoji_times = match self.apple_emoji() {
            true => self.emoji_ascent(size) / f64::from(self.font.metrics().units_per_em),
            false => times,
        };
        let advance = |raw: i32| {
            let raw = f64::from(raw);
            match self.apple_emoji() {
                true => (raw * emoji_times).round(),
                false => raw * times,
            }
        };
        let infos = buffer.glyph_infos().iter();
        let all = infos
            .zip(buffer.glyph_positions())
            .map(|(info, place)| Glyph {
                id: info.glyph_id,
                x: f64::from(place.x_offset) * times,
                y: f64::from(place.y_offset) * times,
                advance: match down {
                    true => -advance(place.y_advance),
                    false => advance(place.x_advance),
                },
                at: info.cluster as usize,
            });
        Ok(all.collect())
    }

    /// Adds the outline of a glyph to `path`, with its baseline at `y`.
    pub fn outline(
        &self,
        glyph: u32,
        size: f64,
        (x, y): (f64, f64),
        stand: Stand,
        path: &mut BezPath,
    ) {
        let Some(outline) = self.font.outline_glyphs().get(GlyphId::new(glyph)) else {
            return;
        };
        let mut pen = Pen {
            path,
            x,
            y,
            times: size / f64::from(self.font.metrics().units_per_em),
            slant: if self.fake.slanted { SLANT } else { 0.0 },
            stand,
            mirror: None,
        };
        // A glyph that is damaged is left out, as others do.
        let _ = outline.draw(&DrawOptions::new(), DrawMemory::default(), &mut pen);
    }

    /// Adds the outline of a math glyph to `path`, flipping it around its advance when `mirrored`.
    pub fn outline_math(
        &self,
        glyph: u32,
        size: f64,
        (x, y): (f64, f64),
        mirrored: bool,
        advance: f64,
        path: &mut BezPath,
    ) {
        let Some(outline) = self.font.outline_glyphs().get(GlyphId::new(glyph)) else {
            return;
        };
        let mut pen = Pen {
            path,
            x,
            y,
            times: size / f64::from(self.font.metrics().units_per_em),
            slant: 0.0,
            stand: Stand::Along,
            mirror: mirrored.then_some(advance),
        };
        let _ = outline.draw(&DrawOptions::new(), DrawMemory::default(), &mut pen);
    }

    /// Where the font's design grid is in the text: its baseline at `(x, y)`, `size` pixels to the em.
    pub(crate) fn glyph_place(&self, size: f64, (x, y): (f64, f64), stand: Stand) -> Affine {
        let times = size / f64::from(self.font.metrics().units_per_em);
        let slant = if self.fake.slanted { SLANT } else { 0.0 };
        let (a, b, c, d) = match stand {
            Stand::Along => (times, 0.0, times * slant, -times),
            Stand::Upright(turn) => (0.0, -times * turn, -times, -times * slant * turn),
        };
        Affine::new([a, b, c, d, x, y])
    }

    /// A number that tells this face from the others.
    pub(crate) fn id(&self) -> usize {
        self.id
    }

    /// Whether this font stores bitmaps.
    pub(crate) fn has_bitmaps(&self) -> bool {
        self.has_bitmaps
    }

    /// Whether a glyph is stored as a color painting, such as the layers of COLR.
    pub fn is_color(&self, glyph: u32) -> bool {
        self.font.color_glyphs().get(GlyphId::new(glyph)).is_some()
    }

    /// The bitmap of a glyph, from the largest strike the font has.
    pub fn bitmap_glyph(&self, glyph: u32) -> Option<BitmapGlyphData> {
        if !self.has_bitmaps {
            return None;
        }
        let strikes = self.font.bitmap_strikes();
        let source = strikes.source();
        // Monochrome bitmaps of a font with outlines are hints: browsers draw
        // the outlines and leave the bitmaps to a caller that wants them.
        if source == Some(BitmapSource::Ebdt) && self.has_outlines {
            return None;
        }
        let bitmap = strikes.select_bitmap(GlyphId::new(glyph), None)?;
        let mask = matches!(bitmap.pixels(), FontPixels::Mask(_));
        let pixels = match bitmap.pixels() {
            FontPixels::Png(data) => BitmapPixels::Png(data.to_vec()),
            FontPixels::Bgra(bgra) => {
                let mut data = Vec::with_capacity(bgra.data().len());
                for pixel in bgra.data().as_chunks::<4>().0 {
                    let (b, g, r, a) = (pixel[0], pixel[1], pixel[2], pixel[3]);
                    let plain = |value: u8| {
                        if a == 0 {
                            0
                        } else {
                            ((u16::from(value) * 255 + u16::from(a) / 2) / u16::from(a)).min(255)
                                as u8
                        }
                    };
                    data.extend([plain(r), plain(g), plain(b), a]);
                }
                BitmapPixels::Rgba(data)
            }
            FontPixels::Mask(mask) => {
                let total = usize::try_from(bitmap.width())
                    .ok()?
                    .checked_mul(usize::try_from(bitmap.height()).ok()?)?;
                let mut alpha = vec![0u8; total];
                if !mask.decode_into(&mut alpha) {
                    return None;
                }
                BitmapPixels::Mask(alpha)
            }
        };
        let mut y_bearing = bitmap.y_bearing();
        // CoreText hangs Apple's emoji an eighth of an em below the baseline, and
        // Chrome on macOS takes it from there, though the font does not say so.
        if source == Some(BitmapSource::Sbix)
            && self.apple_emoji()
            && bitmap.inner_x_bearing() == 0
            && bitmap.inner_y_bearing() == 0
        {
            y_bearing -= i32::from(self.font.units_per_em() / 8);
        }
        Some(BitmapGlyphData {
            pixels,
            metrics: BitmapMetrics {
                width: bitmap.width(),
                height: bitmap.height(),
                ppem_x: bitmap.ppem_x(),
                ppem_y: bitmap.ppem_y(),
                x_bearing: bitmap.x_bearing(),
                y_bearing,
                inner_x_bearing: bitmap.inner_x_bearing(),
                inner_y_bearing: bitmap.inner_y_bearing(),
                top_left: matches!(bitmap.origin(), Origin::TopLeft),
                units_per_em: self.font.units_per_em(),
                mask,
            },
        })
    }

    /// Paints a color glyph, if it has one, into `sink`.
    pub fn paint_color(&self, glyph: u32, sink: &mut impl PaintSink) -> Result<bool, String> {
        let Some(color) = self.font.color_glyphs().get(GlyphId::new(glyph)) else {
            return Ok(false);
        };
        color
            .paint(sink)
            .map(|()| true)
            .map_err(|error| format!("{error:?}"))
    }

    /// The default palette of a color font, when it has one.
    pub fn palette(&self) -> Vec<[u8; 4]> {
        self.font
            .palettes()
            .get(0)
            .map(|palette| {
                palette
                    .colors()
                    .iter()
                    .map(|one| [one.red, one.green, one.blue, one.alpha])
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The outline of a glyph in font units, with y up.
    pub fn outline_units(&self, glyph: u32) -> Option<BezPath> {
        let outline = self.font.outline_glyphs().get(GlyphId::new(glyph))?;
        let mut path = BezPath::new();
        let mut pen = RawPen(&mut path);
        let _ = outline.draw(&DrawOptions::new(), DrawMemory::default(), &mut pen);
        Some(path)
    }

    /// The bounds of what a color glyph paints, in font units.
    pub fn color_bounds(&self, glyph: u32) -> Option<[f32; 4]> {
        let color = self.font.color_glyphs().get(GlyphId::new(glyph))?;
        let extents = color.extents().ok()?;
        Some([
            extents.x_bearing,
            extents.y_bearing,
            extents.width,
            extents.height,
        ])
    }
}

struct RawPen<'a>(&'a mut BezPath);

impl PathSink for RawPen<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to((f64::from(x), f64::from(y)));
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to((f64::from(x), f64::from(y)));
    }

    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.0
            .quad_to((f64::from(cx), f64::from(cy)), (f64::from(x), f64::from(y)));
    }

    fn curve_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
        self.0.curve_to(
            (f64::from(ax), f64::from(ay)),
            (f64::from(bx), f64::from(by)),
            (f64::from(x), f64::from(y)),
        );
    }

    fn close(&mut self) {
        self.0.close_path();
    }
}

struct Pen<'a> {
    path: &'a mut BezPath,
    x: f64,
    y: f64,
    times: f64,
    slant: f64,
    stand: Stand,
    /// Mirrors a math glyph around its advance box when set.
    mirror: Option<f64>,
}

impl Pen<'_> {
    fn at(&self, x: f32, y: f32) -> (f64, f64) {
        let mut right = (f64::from(x) + f64::from(y) * self.slant) * self.times;
        let down = -f64::from(y) * self.times;
        if let Some(advance) = self.mirror {
            right = advance - right;
        }
        self.stand.from(self.x, self.y, right, down)
    }
}

impl PathSink for Pen<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.path.move_to(self.at(x, y));
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.path.line_to(self.at(x, y));
    }

    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.path.quad_to(self.at(cx, cy), self.at(x, y));
    }

    fn curve_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
        self.path
            .curve_to(self.at(ax, ay), self.at(bx, by), self.at(x, y));
    }

    fn close(&mut self) {
        self.path.close_path();
    }
}

/// How heavy a font is, and whether it is not upright.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Look {
    weight: u16,
    slanted: bool,
}

impl Look {
    fn of(style: &Style) -> Self {
        Self {
            weight: style.font_weight,
            slanted: style.font_style != FontStyle::Normal,
        }
    }

    fn of_system(face: &FaceInfo) -> Self {
        Self {
            weight: face.weight.0,
            slanted: face.style != fontdb::Style::Normal,
        }
    }
}

/// A font of the system, and the size and look that it has.
type Fitted = (ID, u64, Look);

/// What text is in, which decides about the fonts that a book does not name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextKind<'a> {
    /// Its language, as in `lang`.
    pub language: &'a str,
    /// Whether any other font will do if there is none with the name that the book has. Text on top of an
    /// image would not fit into its place.
    pub flows: bool,
}

/// The fonts of the system and those of a book, which are only read once.
#[derive(Default)]
pub struct Fonts {
    system: OnceLock<Database>,
    /// What comes before the usual fonts, by the name in the book or the kind, in small letters.
    own: Vec<(String, Vec<ID>)>,
    installed: Mutex<HashMap<ID, Option<Arc<Face>>>>,
    fitted: Mutex<HashMap<Fitted, Arc<Face>>>,
    /// By the path in the book.
    book: Mutex<HashMap<String, Option<Arc<Face>>>>,
    /// The first font of the system that has a character, for those that no other one has.
    any: Mutex<HashMap<char, Option<ID>>>,
    /// The math font that is bundled with the crate.
    bundled_math: OnceLock<Option<Arc<Face>>>,
    /// What was asked for that is not the name of a font, and what it became.
    taken: Mutex<BTreeSet<(String, String)>>,
}

/// What the text of an element can be drawn with, the best first.
pub type Stack = Vec<Arc<Face>>;

impl Fonts {
    /// The names that are no fonts, such as `serif` and `ja` for a language, with the font of this
    /// computer that was used for each.
    pub fn taken(&self) -> Vec<(String, String)> {
        lock(&self.taken).iter().cloned().collect()
    }

    /// Takes an installed font before the usual ones for `family`.
    pub fn use_installed(&mut self, family: &str, name: &str) -> Result<(), PaintError> {
        let faces: Vec<&FaceInfo> = self.named(name).collect();
        let ids: Vec<ID> = faces.iter().map(|face| face.id).collect();
        // One that cannot be read is told now, and not left out later.
        self.like(faces, &Style::default())?;
        if ids.is_empty() {
            return Err(PaintError::Font(format!(
                "the font `{name}` is not installed"
            )));
        }
        self.own.push((family.to_ascii_lowercase(), ids));
        Ok(())
    }

    /// Takes a font from its file before the usual ones for `family`.
    pub fn use_file(&mut self, family: &str, data: Vec<u8>) -> Result<(), PaintError> {
        let broken =
            || PaintError::Font("the file is not a font, is damaged, or has no name in it".into());
        let data = unpack(data).ok_or_else(broken)?;
        self.system();
        let system = self.system.get_mut().ok_or_else(broken)?;
        let ids = system.load_font_source(Place::Binary(Arc::new(data.clone())));
        let name = |id: ID| Some(system.face(id)?.families.first()?.0.clone());
        let first = ids.first().ok_or_else(broken)?;
        Face::new(Font::new(data, 0).ok_or_else(broken)?).ok_or_else(broken)?;
        // A file can have more than one font, such as the narrower one of a Japanese font.
        let same = ids.iter().copied().filter(|&id| name(id) == name(*first));
        let family = family.to_ascii_lowercase();
        // The bold and the slanted letters of a font are often files of their own.
        let mut before = self.own.iter_mut();
        match before.find(|(one, ids)| *one == family && name(ids[0]) == name(*first)) {
            Some((_, ids)) => ids.extend(same),
            None => {
                let ids = same.collect();
                self.own.push((family, ids));
            }
        }
        Ok(())
    }

    /// The fonts that were asked for in place of `family`.
    fn of_caller(&self, family: &str, style: &Style) -> Stack {
        let name = family.to_ascii_lowercase();
        let has = |name: &str| self.own.iter().any(|(one, _)| one == name);
        let kind = match &*name {
            "serif-ja" | "serif-ja-v" => "serif",
            "sans-serif-ja" | "sans-serif-ja-v" => "sans-serif",
            // They are the same without a choice too.
            "cursive" if !has(&name) => "serif",
            other => other,
        };
        let own = self.own.iter().filter(|(one, _)| one == kind);
        let faces = own.filter_map(|(_, ids)| {
            let faces = ids.iter().filter_map(|&id| self.system().face(id));
            let found = self.like(faces.collect(), style).ok()??;
            self.note(&name, &found);
            Some(found)
        });
        faces.collect()
    }

    fn system(&self) -> &Database {
        self.system.get_or_init(|| {
            let mut system = Database::new();
            system.load_system_fonts();
            system
        })
    }

    /// The fonts that `style` asks for, and then the one for text without a font.
    pub fn stack(
        &self,
        style: &Style,
        text: TextKind,
        faces: &[FontFace],
        files: &Files,
    ) -> Result<Stack, PaintError> {
        let mut stack = Vec::new();
        let look = |face: &FontFace| {
            let (least, most) = face.weight;
            Look {
                weight: style.font_weight.clamp(least, most),
                slanted: face.style != FontStyle::Normal,
            }
        };
        let want = Look::of(style);
        let mut generic = false;
        for family in style.font_family.iter() {
            let own = faces
                .iter()
                .filter(|one| one.family.eq_ignore_ascii_case(family));
            let own = best(own, want, look);
            let callers = match own {
                Some(_) => Vec::new(),
                None => self.of_caller(family, style),
            };
            let is_ours = !callers.is_empty();
            stack.extend(callers);
            let found = if let Some(face) = own {
                self.of_book(face, files).map(|found| {
                    let is = look(face);
                    // The axis of its weight only goes as far as the rule says.
                    let within = Look {
                        weight: is.weight,
                        ..want
                    };
                    let mut fitted = found.fitted(style.em(), within, is);
                    fitted.fake.bold = want.weight >= BOLD && is.weight < BOLD;
                    Some(Arc::new(fitted))
                })
            } else if let Some(names) = generic_names(family, text.language) {
                generic = true;
                self.generic(family, &names, style, is_ours)
            } else if is_ours {
                Ok(None)
            } else {
                self.by_name(family, style)
            };
            match found {
                Ok(found) => stack.extend(found),
                // Only the first one is for all of the text.
                Err(error) if stack.is_empty() => return Err(error),
                Err(_) => {}
            }
        }
        if stack.is_empty() && !generic && !style.font_family.is_empty() && !text.flows {
            return Err(PaintError::Font(format!(
                "the font `{}` is not in the book and not installed",
                style.font_family.join("`, `")
            )));
        }
        if !generic {
            let names = generic_names("serif", text.language).unwrap_or_default();
            let callers = self.of_caller("serif", style);
            let is_ours = !callers.is_empty();
            stack.extend(callers);
            match self.generic("serif", &names, style, is_ours) {
                Ok(found) => stack.extend(found),
                Err(error) if stack.is_empty() => return Err(error),
                Err(_) => {}
            }
        }
        match stack.is_empty() {
            true => Err(PaintError::Font("no font is installed for text".into())),
            false => Ok(stack),
        }
    }

    /// The glyph face and MATH-table face for a `<math>` element. A font-family the author named is
    /// used for glyphs even without a MATH table; a CSS font with MATH, a system math font or the
    /// bundled STIX Two Math supplies the MATH constants.
    pub fn math_faces(
        &self,
        style: &Style,
        text: TextKind,
        faces: &[FontFace],
        files: &Files,
    ) -> Result<MathFaces, PaintError> {
        let stack = self.stack(style, text, faces, files).unwrap_or_default();
        let math = stack
            .iter()
            .find(|face| face.has_math())
            .cloned()
            .or_else(|| {
                MATH_FONTS.iter().find_map(|name| {
                    self.by_name(name, &Style::default())
                        .ok()
                        .flatten()
                        .filter(|face| face.has_math())
                })
            })
            .or_else(|| {
                self.bundled_math
                    .get_or_init(|| {
                        let font = harfrust::Font::new(STIX_TWO_MATH.to_vec(), 0)?;
                        Face::new(font).map(Arc::new)
                    })
                    .clone()
            })
            .ok_or_else(|| PaintError::Font("no math font is installed or bundled".into()))?;
        // A font-family inherited from the surrounding HTML does not replace
        // the math font: MathML Core's UA rule gives math its own font. Only
        // a CSS font-family declared on the math element itself chooses the
        // glyph face even when it lacks a MATH table.
        let glyph = if style.specified(Property::FontFamily) {
            stack.first().cloned().unwrap_or_else(|| Arc::clone(&math))
        } else {
            Arc::clone(&math)
        };
        Ok((glyph, math, stack))
    }

    /// A font for a character that none of the ones for its text has.
    pub fn other(&self, letter: char, style: &Style, text: TextKind) -> Option<Arc<Face>> {
        // Those for private use are something else in each font.
        if matches!(u32::from(letter), 0xE000..=0xF8FF | 0xF0000..) {
            return None;
        }
        let has = |found: Result<Option<Arc<Face>>, _>| found.ok()?.filter(|face| face.has(letter));
        let families = of_language(text.language);
        // Most characters of China are also in Japanese fonts, but not the other way around.
        let families = match u32::from(letter) {
            0x1100..=0x11FF | 0x3130..=0x318F | 0xAC00..=0xD7FF => Some(KOREAN),
            0x3040..=0x30FF => Some(JAPANESE),
            _ => families.or_else(|| is_cjk(letter).then_some(JAPANESE)),
        };
        let sans = usize::from(is_sans(style));
        let all = [
            families,
            Some(JAPANESE),
            Some(SIMPLIFIED),
            Some(TRADITIONAL),
        ];
        let all = all.into_iter().flatten().filter(|_| is_cjk(letter));
        let names = all.flat_map(|families| families[sans].iter());
        let is_emoji = CodePointSetData::new::<Emoji>().contains(letter);
        let emoji = is_emoji.then_some(EMOJI).into_iter().flatten();
        let mut names = emoji.chain(names).chain(SYMBOLS);
        let found = names.find_map(|name| has(self.by_name(name, style)));
        let found = found.or_else(|| {
            let system = self.system();
            let mut any = lock(&self.any);
            let id = any.entry(letter).or_insert_with(|| {
                let plain = |face: &&FaceInfo| {
                    face.style == fontdb::Style::Normal && face.weight == fontdb::Weight::NORMAL
                };
                let not_last = |face: &&FaceInfo| {
                    face.families.iter().all(|(name, _)| {
                        !name.eq_ignore_ascii_case(".LastResort")
                            && !name.eq_ignore_ascii_case("LastResort")
                    })
                };
                let mut faces = system.faces().filter(plain).filter(not_last);
                let found =
                    faces.find(|face| read(system, face, None).is_some_and(|one| one.has(letter)));
                found.map(|face| face.id)
            });
            has(self.of_system(system.face((*id)?)?, style))
        })?;
        self.note(OTHERS, &found);
        Some(found)
    }

    fn note(&self, asked: &str, face: &Face) {
        lock(&self.taken).insert((asked.to_owned(), face.name.clone()));
    }

    /// The first of `names` that is installed, or what the system has for text. If it comes after one of
    /// the caller, it is only for the characters that one does not have.
    fn generic(
        &self,
        asked: &str,
        names: &[&str],
        style: &Style,
        is_second: bool,
    ) -> Result<Option<Arc<Face>>, PaintError> {
        let kind = asked.to_ascii_lowercase();
        let asked = match is_second {
            true => OTHERS,
            false => &kind,
        };
        for name in names {
            if let Some(face) = self.by_name(name, style)? {
                self.note(asked, &face);
                return Ok(Some(face));
            }
        }
        // On Linux, fontconfig says what these are.
        let family = match kind.as_str() {
            "monospace" => fontdb::Family::Monospace,
            "sans-serif" | "sans-serif-ja" | "sans-serif-ja-v" | "fantasy" => {
                fontdb::Family::SansSerif
            }
            _ => fontdb::Family::Serif,
        };
        let found = self.by_name(self.system().family_name(&family), style)?;
        if let Some(face) = &found {
            self.note(asked, face);
        }
        Ok(found)
    }

    /// All fonts with this name.
    fn named(&self, name: &str) -> impl Iterator<Item = &FaceInfo> {
        let is_same = move |face: &&FaceInfo| {
            let mut names = face.families.iter();
            names.any(|(one, _)| one.eq_ignore_ascii_case(name))
                || face.post_script_name.eq_ignore_ascii_case(name)
        };
        self.system().faces().filter(is_same)
    }

    fn by_name(&self, name: &str, style: &Style) -> Result<Option<Arc<Face>>, PaintError> {
        self.like(self.named(name).collect(), style)
    }

    /// The one of `all` that looks like `style` the most.
    fn like(
        &self,
        mut all: Vec<&FaceInfo>,
        style: &Style,
    ) -> Result<Option<Arc<Face>>, PaintError> {
        // Of two that look the same the first one is taken. Ornaments can have the name of the letters that
        // they are for, with one more word in this one.
        all.sort_by_key(|face| face.post_script_name.len());
        // The narrow ones often have the same name; only filter them out for normal stretch.
        let want_stretch = style.font_stretch;
        if (want_stretch - 100.0).abs() < 1.0 {
            let is_normal = |face: &&FaceInfo| face.stretch == fontdb::Stretch::Normal;
            let normal = all.iter().any(is_normal);
            all.retain(|face| !normal || is_normal(face));
        }
        let stretch_pct = |s: fontdb::Stretch| match s {
            fontdb::Stretch::UltraCondensed => 50.0,
            fontdb::Stretch::ExtraCondensed => 62.5,
            fontdb::Stretch::Condensed => 75.0,
            fontdb::Stretch::SemiCondensed => 87.5,
            fontdb::Stretch::Normal => 100.0,
            fontdb::Stretch::SemiExpanded => 112.5,
            fontdb::Stretch::Expanded => 125.0,
            fontdb::Stretch::ExtraExpanded => 150.0,
            fontdb::Stretch::UltraExpanded => 200.0,
        };
        let want = Look::of(style);
        let found = all.into_iter().min_by_key(|face| {
            let look = Look::of_system(face);
            let sd = ((stretch_pct(face.stretch) - want_stretch).abs() * 10.0) as u32;
            (
                sd,
                look.slanted != want.slanted,
                look.weight.abs_diff(want.weight),
            )
        });
        match found {
            Some(found) => self.of_system(found, style),
            None => Ok(None),
        }
    }

    fn of_system(&self, info: &FaceInfo, style: &Style) -> Result<Option<Arc<Face>>, PaintError> {
        let want = Look::of(style);
        let key = (info.id, style.em().to_bits(), want);
        if let Some(found) = lock(&self.fitted).get(&key) {
            return Ok(Some(Arc::clone(found)));
        }
        let system = self.system();
        let mut installed = lock(&self.installed);
        if !installed.contains_key(&info.id) {
            // Many files have more than one font, and are large.
            let is_same = |id: &ID| {
                let face = system.face(*id).and_then(|face| path_of(&face.source));
                face.is_some() && face == path_of(&info.source)
            };
            let mut others = installed.iter().filter(|(id, _)| is_same(id));
            let other = others.find_map(|(_, face)| face.clone());
            installed.insert(info.id, read(system, info, other.as_deref()));
        }
        let Some(Some(face)) = installed.get(&info.id) else {
            let name = info.families.first().map_or("", |(name, _)| name);
            return Err(PaintError::Font(format!(
                "the font `{name}` cannot be read"
            )));
        };
        let face = Arc::new(face.fitted(style.em(), want, Look::of_system(info)));
        lock(&self.fitted).insert(key, Arc::clone(&face));
        Ok(Some(face))
    }

    fn of_book(&self, face: &FontFace, files: &Files) -> Result<Arc<Face>, PaintError> {
        let mut reason = String::from("it names no file");
        for source in &face.sources {
            match source {
                Source::Local(name) => {
                    let plain = Style::default();
                    if let Ok(Some(found)) = self.by_name(name, &plain) {
                        return Ok(found);
                    }
                    reason = format!("`{name}` is not installed");
                }
                Source::Url(url) => {
                    let Some(file) = open(files, &face.base, url) else {
                        reason = format!("{url} is not in the book");
                        continue;
                    };
                    let mut book = lock(&self.book);
                    let found = book.entry(file.path.clone()).or_insert_with(|| {
                        Face::new(Font::new(unpack(file.data)?, 0)?).map(Arc::new)
                    });
                    match found {
                        Some(found) => return Ok(Arc::clone(found)),
                        None => reason = format!("{} is damaged", file.path),
                    }
                }
            }
        }
        Err(PaintError::Font(format!(
            "the font `{}` cannot be used: {reason}",
            face.family
        )))
    }
}

/// The glyph face, MATH face and CSS stack for a math element.
type MathFaces = (Arc<Face>, Arc<Face>, Vec<Arc<Face>>);

/// The font part of a style, without the `Rc` values that `usvg`'s resolver cannot hold.
#[derive(Clone)]
struct FaceStyle {
    families: Vec<String>,
    weight: u16,
    style: FontStyle,
}

impl FaceStyle {
    fn of(font: &usvg::Font) -> Self {
        let name = |family: &FontFamily| match family {
            FontFamily::Serif => "serif".to_owned(),
            FontFamily::SansSerif => "sans-serif".to_owned(),
            FontFamily::Cursive => "cursive".to_owned(),
            FontFamily::Fantasy => "fantasy".to_owned(),
            FontFamily::Monospace => "monospace".to_owned(),
            FontFamily::Named(name) => name.clone(),
        };
        Self {
            families: font.families().iter().map(name).collect(),
            weight: font.weight(),
            style: match font.style() {
                usvg::FontStyle::Normal => FontStyle::Normal,
                usvg::FontStyle::Italic => FontStyle::Italic,
                usvg::FontStyle::Oblique => FontStyle::Oblique,
            },
        }
    }

    fn to_style(&self) -> Style {
        Style {
            font_family: self.families.clone().into(),
            font_weight: self.weight,
            font_style: self.style,
            ..Style::default()
        }
    }
}

/// A part of an SVG text that one font can draw, with made small capitals when needed.
#[derive(Debug, Clone, PartialEq)]
pub struct SplitRun {
    /// What to write, with letters made large for small capitals.
    pub text: String,
    /// The private family name that chooses its font, if it is not the first one.
    pub family: Option<String>,
    /// Whether it is made from the large letters of the font, at a smaller size.
    pub small: bool,
    /// Its bytes in the text that it came from.
    pub from: usize,
    pub to: usize,
}

/// The fonts for the text of an SVG, which are those that the same text would have on a page.
pub struct Chosen<'a> {
    fonts: &'a Fonts,
    faces: &'a [FontFace],
    files: &'a Files<'a>,
    text: TextKind<'a>,
    /// By their keys.
    all: Mutex<Vec<Arc<Face>>>,
    /// Private family names that choose one face, with the style that it came from.
    pseudo: Mutex<HashMap<String, (FontKey, FaceStyle)>>,
    /// Whether the second pass has already chosen a face for every character.
    no_fallback: AtomicBool,
    /// `usvg` leaves out a text without a font, which a page has to say.
    problem: Mutex<Option<PaintError>>,
}

impl<'a> Chosen<'a> {
    pub fn new(
        fonts: &'a Fonts,
        faces: &'a [FontFace],
        files: &'a Files<'a>,
        text: TextKind<'a>,
    ) -> Self {
        Self {
            fonts,
            faces,
            files,
            text,
            all: Mutex::default(),
            pseudo: Mutex::default(),
            no_fallback: AtomicBool::new(false),
            problem: Mutex::default(),
        }
    }

    pub fn problem(self) -> Option<PaintError> {
        self.problem
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn say(&self, error: PaintError) {
        lock(&self.problem).get_or_insert(error);
    }

    fn key(&self, face: Arc<Face>) -> FontKey {
        if face.fake != Fake::default() {
            self.say(PaintError::Unsupported {
                what: "bold or slanted text with a font that has no such letters".into(),
                element: "an SVG".into(),
            });
        }
        let mut all = lock(&self.all);
        let is_same = |one: &Arc<Face>| one.index == face.index && one.bytes() == face.bytes();
        let at = all.iter().position(is_same).unwrap_or_else(|| {
            all.push(face);
            all.len() - 1
        });
        FontKey(at as u64)
    }

    pub fn face(&self, key: FontKey) -> Option<Arc<Face>> {
        lock(&self.all).get(key.0 as usize).cloned()
    }

    fn stack(&self, style: &Style) -> Stack {
        let found = self.fonts.stack(style, self.text, self.faces, self.files);
        found.unwrap_or_else(|error| {
            self.say(error);
            Stack::new()
        })
    }

    fn pseudo_of(&self, font: &usvg::Font) -> Option<(FontKey, FaceStyle)> {
        for family in font.families() {
            let FontFamily::Named(name) = family else {
                continue;
            };
            if !name.starts_with("__cetak_face_") {
                continue;
            }
            if let Some(found) = lock(&self.pseudo).get(name) {
                return Some(found.clone());
            }
        }
        None
    }

    fn style_of(&self, font: &usvg::Font) -> Style {
        self.pseudo_of(font)
            .map_or_else(|| style_of(font), |(_, style)| style.to_style())
    }

    /// Stops `usvg` from replacing a whole text chunk with one fallback face.
    pub fn stop_fallback(&self) {
        self.no_fallback.store(true, Ordering::Relaxed);
    }

    fn pseudo_name(&self, key: FontKey, face_style: &FaceStyle) -> String {
        let name = format!("__cetak_face_{}", key.0);
        lock(&self.pseudo).insert(name.clone(), (key, face_style.clone()));
        name
    }

    /// Splits an SVG text into the faces that have each of its characters, so that a fallback font
    /// does not take the letters of another script with it.
    pub fn split_runs(&self, font: &usvg::Font, text: &str, small_caps: bool) -> Vec<SplitRun> {
        let face_style = self
            .pseudo_of(font)
            .map_or_else(|| FaceStyle::of(font), |(_, style)| style);
        let style = face_style.to_style();
        let stack = self.stack(&style);
        if stack.is_empty() {
            return vec![SplitRun {
                text: text.to_owned(),
                family: None,
                small: false,
                from: 0,
                to: text.len(),
            }];
        }
        let primary = self.key(Arc::clone(&stack[0]));
        let mut runs: Vec<(FontKey, bool, String, usize, usize)> = Vec::new();
        let mut last_face: Option<Arc<Face>> = None;
        for (at, letter) in text.char_indices() {
            let end = at + letter.len_utf8();
            let joins = crate::layout::joins(letter);
            let face = match &last_face {
                Some(last) if joins => Arc::clone(last),
                _ => {
                    let found = stack.iter().find(|face| face.has(letter));
                    let blank = letter.is_whitespace() || letter.is_control() || joins;
                    match found {
                        Some(found) => Arc::clone(found),
                        None if blank => match &last_face {
                            Some(last) => Arc::clone(last),
                            None => Arc::clone(&stack[0]),
                        },
                        None => {
                            if let Some(other) = self.fonts.other(letter, &style, self.text) {
                                other
                            } else {
                                if !letter.is_whitespace() && !letter.is_control() {
                                    self.say(PaintError::Font(format!(
                                        "no font has `{letter}` (U+{:04X}) in an SVG",
                                        u32::from(letter)
                                    )));
                                }
                                Arc::clone(&stack[0])
                            }
                        }
                    }
                }
            };
            last_face = Some(Arc::clone(&face));
            let key = self.key(Arc::clone(&face));
            let made = small_caps
                && letter.is_lowercase()
                && !face.has_small(letter, Caps::Small).unwrap_or(false);
            let shown = match made {
                true => letter.to_uppercase().collect::<String>(),
                false => letter.to_string(),
            };
            let same = runs
                .last()
                .is_some_and(|(last_key, last_made, ..)| *last_key == key && *last_made == made);
            if same {
                if let Some(last) = runs.last_mut() {
                    last.2.push_str(&shown);
                    last.4 = end;
                }
            } else {
                runs.push((key, made, shown, at, end));
            }
        }
        runs.into_iter()
            .map(|(key, small, text, from, to)| {
                let family = match key == primary {
                    true => None,
                    false => Some(self.pseudo_name(key, &face_style)),
                };
                SplitRun {
                    text,
                    family,
                    small,
                    from,
                    to,
                }
            })
            .collect()
    }
}

impl FontResolver for Chosen<'_> {
    fn select_font(&self, font: &usvg::Font) -> Option<FontKey> {
        if let Some((key, _)) = self.pseudo_of(font) {
            return Some(key);
        }
        let first = self.stack(&style_of(font)).into_iter().next()?;
        Some(self.key(first))
    }

    fn select_fallback(&self, letter: char, font: &usvg::Font, _: &[FontKey]) -> Option<FontKey> {
        if self.no_fallback.load(Ordering::Relaxed) {
            return None;
        }
        let style = self.style_of(font);
        let stack = self.stack(&style).into_iter();
        let mut stack = stack.filter(|face| face.has(letter));
        let other = || self.fonts.other(letter, &style, self.text);
        if let Some(found) = stack.next().or_else(other) {
            return Some(self.key(found));
        }
        if !letter.is_whitespace() && !letter.is_control() {
            self.say(PaintError::Font(format!(
                "no font has `{letter}` (U+{:04X}) in an SVG",
                u32::from(letter)
            )));
        }
        None
    }

    fn load(&self, key: FontKey) -> Option<FontData> {
        let face = self.face(key)?;
        match face.font.source() {
            Bytes::Blob(data) => Some(FontData::new(data.clone(), face.index)),
            Bytes::TableFunction(_) => None,
        }
    }
}

/// What the font of a text in an SVG is on a page.
fn style_of(font: &usvg::Font) -> Style {
    FaceStyle::of(font).to_style()
}

/// The fonts for a name that stands for a kind of font, in the language of the text.
fn generic_names(family: &str, language: &str) -> Option<Vec<&'static str>> {
    let lower = family.to_ascii_lowercase();
    // The names that readers in Japan have, with `v` for vertical text.
    match lower.as_str() {
        "serif-ja" | "serif-ja-v" => return Some(JAPANESE[0].to_vec()),
        "sans-serif-ja" | "sans-serif-ja-v" => return Some(JAPANESE[1].to_vec()),
        _ => {}
    }
    let (_, names) = GENERIC.iter().find(|(name, _)| *name == lower)?;
    let own = of_language(language).map(|families| match lower.as_str() {
        "serif" | "cursive" => families[0],
        "sans-serif" | "fantasy" => families[1],
        // Letters of the same width are there for the code in a book, which is in English.
        _ => &[],
    });
    let own = own.unwrap_or_default().iter();
    Some(own.chain(*names).copied().collect())
}

fn is_sans(style: &Style) -> bool {
    let mut names = style
        .font_family
        .iter()
        .map(|name| name.to_ascii_lowercase());
    let known = names.find(|name| name.starts_with("sans-serif") || name.starts_with("serif"));
    known.is_some_and(|name| name.starts_with("sans"))
}

fn is_cjk(letter: char) -> bool {
    matches!(
        u32::from(letter),
        0x1100..=0x11FF | 0x2E80..=0x9FFF | 0xAC00..=0xD7FF | 0xF900..=0xFAFF | 0xFE30..=0xFE4F
            | 0xFF00..=0xFFEF | 0x20000..=0x3FFFF
    )
}

/// The font that is in a WOFF or WOFF2, which are only packed. Others stay as they are.
fn unpack(data: Vec<u8>) -> Option<Vec<u8>> {
    let is_second = match data.first_chunk()? {
        b"wOFF" => false,
        b"wOF2" => true,
        _ => return Some(data),
    };
    // It says how large the font in it is, which could be anything.
    let size = u32::from_be_bytes(*data.get(16..)?.first_chunk()?);
    if size > MAX_FONT {
        return None;
    }
    let font = match is_second {
        true => wuff::decompress_woff2(&data),
        false => wuff::decompress_woff1(&data),
    };
    font.ok()
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn path_of(place: &Place) -> Option<&Path> {
    match place {
        Place::File(path) | Place::SharedFile(path, _) => Some(path),
        Place::Binary(_) => None,
    }
}

/// `other` is a font that is in the same file.
fn read(system: &Database, face: &FaceInfo, other: Option<&Face>) -> Option<Arc<Face>> {
    // Not from memory that is shared with the file, which would need `unsafe`.
    let font = match (
        other.map(|other| other.font.source()),
        path_of(&face.source),
    ) {
        (Some(Bytes::Blob(data)), _) => Font::new(data.clone(), face.index),
        (_, Some(path)) => Font::new(std::fs::read(path).ok()?, face.index),
        _ => {
            let data = system.with_face_data(face.id, |data, _| data.to_vec())?;
            Font::new(data, face.index)
        }
    };
    let name = face.families.first().map(|(name, _)| name.clone());
    let found = Face::new(font?)?;
    Some(Arc::new(Face {
        name: name.unwrap_or_default(),
        index: face.index,
        ..found
    }))
}

/// The font of a family that looks like `want` the most.
fn best<T: Copy>(all: impl Iterator<Item = T>, want: Look, look: impl Fn(T) -> Look) -> Option<T> {
    all.min_by_key(|&one| {
        let look = look(one);
        (
            look.slanted != want.slanted,
            look.weight.abs_diff(want.weight),
        )
    })
}
