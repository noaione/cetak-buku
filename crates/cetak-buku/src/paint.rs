//! Puts boxes on top of each other in the order of CSS 2.1, appendix E, and draws them.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};

use vello_cpu::color::{AlphaColor, Srgb};
use vello_cpu::filter_effects::{EdgeMode, Filter, FilterPrimitive};
use vello_cpu::kurbo::{
    self, Affine, BezPath, Cap, CubicBez, Ellipse, ParamCurve, PathEl, Point, Rect as Area, Shape,
    Stroke, StrokeOpts, Vec2,
};
use vello_cpu::peniko::{
    BlendMode as PenikoBlend, ColorStop, Compose, Extend, Fill, Gradient, ImageAlphaType,
    ImageQuality, ImageSampler, Mix,
};
use vello_cpu::{
    Image as Brush, ImageSource, Mask, PixelMetadata, Pixmap, RenderContext, Resources, Tint,
    TintMode,
};

use read_fonts::model::glyph::color::{
    Brush as ColorBrush, ColorStop as ColorStopDef, CompositeMode as ColorComposite,
    Extend as ColorExtend, PaintSink,
};
use read_fonts::types::{BoundingBox as FontBounds, GlyphId as FontGlyph, Matrix as FontMatrix};

use crate::font::{Face, Stand};
use crate::layout::{Fragment, Picture, Piece, Rect, Text};
use crate::math::{self, Item as MathItem};
use crate::pixels::{self, Drawn as Made, Images, Loaded, Pixels};
use crate::style::{
    BasicShape, BgBox, BgImage, BgSize, BlendMode, BorderStyle, BoxReflect, ClipPath, Color,
    FilterOp, GradientKind, ImageSide, Length, LineStyle, ListStyle, MaskComposite, MaskMode,
    ReflectSide, Repeat, ShapeBase, ShapeCommand, SkipInk, Style, Visibility, WritingMode, fitting,
    px,
};
use crate::svg::Svg;
use crate::{Files, PaintError, Word};

/// The longest side of a page.
pub const MAX_SIDE: u32 = 16_384;

/// How often the image behind an element can be there.
const MAX_TILES: f64 = 65_536.0;

/// Letters sit this close to the edge of an image that is all of the page, in CSS pixels.
const NEARLY: f64 = 1.0;

#[derive(Clone)]
enum Clip {
    Rect(Area),
    Path(BezPath, Fill),
}

type Clips = Rc<Vec<(Affine, Clip)>>;

struct Op<'a> {
    place: Affine,
    clips: Clips,
    what: What<'a>,
}

/// Images of style sheets, by the one that names them and the link in it: the index in `images`, the size that
/// it has in CSS pixels, and the aspect ratio of an SVG with no more than that.
pub type BgMap = HashMap<(String, String), (usize, (f64, f64), Option<f64>)>;

enum What<'a> {
    Fill(Area, [u8; 4]),
    Shape(BezPath, [u8; 4]),
    /// The colors in the box, inside of the shape. It can be there again and again along its sides, each as
    /// far from the one before, with an optional extra transform (for elliptical radial gradients).
    Tiles(BezPath, Area, [Option<f64>; 2], Gradient, Affine),
    /// A raster image tiled inside of the shape, or only the part of it between these shares of its sides.
    BgPicture(BezPath, Area, [Option<f64>; 2], usize, Option<Area>),
    /// A rounded box shadow (`blur` is the CSS blur radius, `inset` clips inside the box).
    BoxShadow {
        outer: Area,
        outer_round: [(f64, f64); 4],
        inner: Area,
        inner_round: [(f64, f64); 4],
        blur: f64,
        color: [u8; 4],
        inset: bool,
    },
    Picture(&'a Picture),
    Svg(&'a Svg, Area, Area),
    /// A laid out MathML formula, its content box and the color inherited by its items.
    Math(&'a math::Math, Rect, [u8; 4]),
    Text(&'a Text),
    /// A shape that is only a thin line around.
    Ring(BezPath, [u8; 4]),
    /// Drawn as one, and then made lighter.
    Together(f64, Vec<Op<'a>>),
    /// Drawn through a CSS `mix-blend-mode`.
    Blend(BlendMode, Vec<Op<'a>>),
    /// Drawn through supported CSS `filter` operations, for the size of its box.
    Filtered(Rc<[FilterOp]>, &'a Style, (f64, f64), Vec<Op<'a>>),
    /// Drawn through CSS mask layers.
    Masked {
        layers: Vec<MaskLayer<'a>>,
        composites: Rc<Vec<MaskComposite>>,
        body: Vec<Op<'a>>,
    },
    /// A mirrored copy beside the box, `-webkit-box-reflect`.
    Reflected {
        reflect: Box<BoxReflect>,
        width: f64,
        height: f64,
        mask_ops: Vec<Op<'a>>,
        body: Vec<Op<'a>>,
    },
}

struct MaskLayer<'a> {
    mode: MaskMode,
    ops: Vec<Op<'a>>,
}

/// Where a box is, and what cuts it off.
#[derive(Clone)]
struct State {
    place: Affine,
    clips: Clips,
}

/// What a box has in it, apart from what is positioned.
#[derive(Default)]
struct Group<'a> {
    back: Vec<Op<'a>>,
    floats: Vec<Op<'a>>,
    front: Vec<Op<'a>>,
}

impl<'a> Group<'a> {
    fn join(self) -> Vec<Op<'a>> {
        let mut all = self.back;
        all.extend(self.floats);
        all.extend(self.front);
        all
    }
}

/// The result, before the image under it and the rest are one.
pub struct Drawn {
    /// An image that is all of the page, with its own pixels.
    pub under: Option<Arc<dyn pixels::Picture>>,
    /// What is on top of it, or all of the page.
    pub over: Option<Pixels>,
}

pub fn words(page: &Fragment) -> Vec<Word> {
    let mut order = HashMap::new();
    text_order(page, &mut order);
    let mut all = Vec::new();
    let empty_bg = BgMap::new();
    find_words(&ops(page, &empty_bg), &order, &mut all);
    // What is drawn later is not always what is read later.
    all.sort_by_key(|(at, _)| *at);
    all.into_iter().map(|(_, word)| word).collect()
}

/// Turns the operations of an HTML document inside an SVG `foreignObject` into SVG elements.
/// Everything that cannot be said as shapes and text is refused.
pub(crate) fn svg_fragment(
    page: &Fragment,
    bg_images: &BgMap,
    images: &[Loaded],
    prefix: &str,
    element: &str,
) -> Result<String, PaintError> {
    let all = ops(page, bg_images);
    let mut out = AsSvg {
        prefix,
        element,
        images,
        bg_images,
        next: 0,
        defs: String::new(),
        body: String::new(),
    };
    out.emit_ops(&all)?;
    let mut text = String::new();
    if !out.defs.is_empty() {
        text.push_str("<defs>");
        text.push_str(&out.defs);
        text.push_str("</defs>");
    }
    text.push_str(&out.body);
    if std::env::var_os("CETAK_DEBUG_SVG").is_some() {
        eprintln!("{text}");
    }
    Ok(text)
}

struct AsSvg<'a> {
    prefix: &'a str,
    element: &'a str,
    images: &'a [Loaded],
    bg_images: &'a BgMap,
    next: usize,
    defs: String,
    body: String,
}

fn color_attr(name: &str, color: [u8; 4]) -> String {
    if color[3] == 0 {
        return format!(" {name}=\"none\"");
    }
    let mut out = format!(
        " {name}=\"#{:02x}{:02x}{:02x}\"",
        color[0], color[1], color[2]
    );
    if color[3] < 255 {
        let _ = write!(out, " {name}-opacity=\"{}\"", f64::from(color[3]) / 255.0);
    }
    out
}

fn blend_keyword(mode: BlendMode) -> &'static str {
    match mode {
        BlendMode::Normal => "normal",
        BlendMode::Multiply => "multiply",
        BlendMode::Screen => "screen",
        BlendMode::Overlay => "overlay",
        BlendMode::Darken => "darken",
        BlendMode::Lighten => "lighten",
        BlendMode::ColorDodge => "color-dodge",
        BlendMode::ColorBurn => "color-burn",
        BlendMode::HardLight => "hard-light",
        BlendMode::SoftLight => "soft-light",
        BlendMode::Difference => "difference",
        BlendMode::Exclusion => "exclusion",
        BlendMode::Hue => "hue",
        BlendMode::Saturation => "saturation",
        BlendMode::Color => "color",
        BlendMode::Luminosity => "luminosity",
    }
}

fn crc32(data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for at in 0..256u32 {
        let mut value = at;
        for _ in 0..8 {
            value = if value & 1 != 0 {
                0xedb8_8320 ^ (value >> 1)
            } else {
                value >> 1
            };
        }
        table[at as usize] = value;
    }
    data.iter().fold(u32::MAX, |crc, &byte| {
        table[((crc ^ u32::from(byte)) & 0xff) as usize] ^ (crc >> 8)
    }) ^ u32::MAX
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in data {
        a = (a + u32::from(byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    (b << 16) | a
}

fn base64(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).map_or(0, |&b| u32::from(b));
        let b2 = chunk.get(2).map_or(0, |&b| u32::from(b));
        let value = (b0 << 16) | (b1 << 8) | b2;
        out.push(ALPHABET[((value >> 18) & 63) as usize] as char);
        out.push(ALPHABET[((value >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            ALPHABET[((value >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ALPHABET[(value & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    out.extend_from_slice(&crc32(&out[start..]).to_be_bytes());
}

fn gradient_png(gradient: &Gradient, xform: Affine, tile: Area) -> Result<String, PaintError> {
    let (width, height) = (tile.width(), tile.height());
    if width <= 0.0 || height <= 0.0 {
        return Ok(String::new());
    }
    let area = width * height;
    let factor = (4.0_f64)
        .min((4_000_000.0 / area.max(1.0)).sqrt())
        .max(0.01);
    let across = ((width * factor).ceil() as u32)
        .max(1)
        .min(u32::from(u16::MAX)) as u16;
    let down = ((height * factor).ceil() as u32)
        .max(1)
        .min(u32::from(u16::MAX)) as u16;
    let mut context = RenderContext::new(across, down);
    context.set_transform(Affine::scale_non_uniform(
        f64::from(across) / width,
        f64::from(down) / height,
    ));
    context.set_paint(gradient.clone());
    context.set_paint_transform(xform);
    context.fill_rect(&Area::new(0.0, 0.0, width, height));
    context.flush();
    let mut pixmap = Pixmap::new(across, down);
    context.render(&mut pixmap, &mut Resources::default());
    Ok(png_data_url(Pixels {
        data: pixmap.take_rgba8(vello_cpu::peniko::ImageAlphaType::Alpha),
        size: (u32::from(across), u32::from(down)),
    }))
}

/// Draws a whole fragment to a PNG, for HTML that SVG cannot say as shapes.
pub(crate) fn fragment_png(
    page: &Fragment,
    bg_images: &BgMap,
    images: &[Loaded],
    files: &Files,
    library: &dyn Images,
) -> Result<String, PaintError> {
    let (width, height) = (page.rect.width.max(1.0), page.rect.height.max(1.0));
    let factor = (8.0_f64)
        .min((16_000_000.0 / (width * height)).sqrt())
        .max(0.01);
    let size = (
        ((width * factor).round().max(1.0) as u32).min(u32::from(u16::MAX)),
        ((height * factor).round().max(1.0) as u32).min(u32::from(u16::MAX)),
    );
    let ops = ops(page, bg_images);
    let spare = Spare::default();
    let book = Book {
        images,
        library,
        files,
        bg_images,
    };
    let pixels = render(&ops, book, (size, &spare), Affine::scale(factor), false)?;
    Ok(png_data_url(pixels))
}

fn png_data_url(pixels: Pixels) -> String {
    let (width, height) = pixels.size;
    let mut raw = Vec::with_capacity((width as usize * 4 + 1) * height as usize);
    for y in 0..height as usize {
        raw.push(0);
        let start = y * width as usize * 4;
        raw.extend_from_slice(&pixels.data[start..start + width as usize * 4]);
    }
    let mut zlib = Vec::with_capacity(raw.len() + raw.len() / 65_535 * 5 + 6);
    zlib.extend_from_slice(&[0x78, 0x01]);
    let chunks = raw.chunks(65_535);
    let count = chunks.len();
    for (at, chunk) in chunks.enumerate() {
        zlib.push(if at + 1 == count { 1 } else { 0 });
        let len = chunk.len() as u16;
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(chunk);
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());
    let mut png = Vec::with_capacity(zlib.len() + 128);
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut header = Vec::with_capacity(13);
    header.extend_from_slice(&width.to_be_bytes());
    header.extend_from_slice(&height.to_be_bytes());
    header.extend_from_slice(&[8, 6, 0, 0, 0]);
    png_chunk(&mut png, b"IHDR", &header);
    png_chunk(&mut png, b"IDAT", &zlib);
    png_chunk(&mut png, b"IEND", &[]);
    format!("data:image/png;base64,{}", base64(&png))
}

impl AsSvg<'_> {
    fn unsupported(&self, what: &str) -> PaintError {
        PaintError::Unsupported {
            what: what.to_owned(),
            element: self.element.to_owned(),
        }
    }

    fn emit_ops<'a>(&mut self, all: &[Op<'a>]) -> Result<(), PaintError> {
        for op in all {
            self.emit_op(op)?;
        }
        Ok(())
    }

    fn clip_path(&mut self, clip: &(Affine, Clip)) -> String {
        let id = format!("{}-{}", self.prefix, self.next);
        self.next += 1;
        let (place, shape) = clip;
        let mut path = match shape {
            Clip::Rect(rect) => rect.to_path(0.1),
            Clip::Path(path, _) => path.clone(),
        };
        path.apply_affine(*place);
        let rule = match shape {
            Clip::Path(_, Fill::EvenOdd) => " fill-rule=\"evenodd\"",
            _ => "",
        };
        let _ = write!(
            self.defs,
            "<clipPath id=\"{id}\" clipPathUnits=\"userSpaceOnUse\"><path d=\"{}\"{rule}/></clipPath>",
            path.to_svg()
        );
        id
    }

    fn emit_op<'a>(&mut self, op: &Op<'a>) -> Result<(), PaintError> {
        let mut open = 0;
        for clip in op.clips.iter() {
            let id = self.clip_path(clip);
            let _ = write!(self.body, "<g clip-path=\"url(#{id})\">");
            open += 1;
        }
        let coeffs = op.place.as_coeffs();
        let is_identity = coeffs[0] == 1.0
            && coeffs[1] == 0.0
            && coeffs[2] == 0.0
            && coeffs[3] == 1.0
            && coeffs[4] == 0.0
            && coeffs[5] == 0.0;
        // Their children already carry their own place; only the effect belongs around them.
        let wraps = matches!(
            op.what,
            What::Together(..)
                | What::Blend(..)
                | What::Filtered(..)
                | What::Masked { .. }
                | What::Reflected { .. }
        );
        if !is_identity && !wraps {
            let _ = write!(
                self.body,
                "<g transform=\"matrix({} {} {} {} {} {})\">",
                coeffs[0], coeffs[1], coeffs[2], coeffs[3], coeffs[4], coeffs[5]
            );
            open += 1;
        }
        let mut opened = 0;
        let result = (|| -> Result<(), PaintError> {
            match &op.what {
                What::Fill(rect, color) => {
                    if color[3] == 0 {
                        return Ok(());
                    }
                    let _ = write!(
                        self.body,
                        "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\"{}",
                        rect.x0,
                        rect.y0,
                        rect.width(),
                        rect.height(),
                        color_attr("fill", *color)
                    );
                    self.body.push_str("/>");
                }
                What::Shape(path, color) => {
                    if color[3] == 0 || path.elements().is_empty() {
                        return Ok(());
                    }
                    let _ = write!(
                        self.body,
                        "<path d=\"{}\"{}/>",
                        path.to_svg(),
                        color_attr("fill", *color)
                    );
                }
                What::Ring(path, color) => {
                    if color[3] == 0 || path.elements().is_empty() {
                        return Ok(());
                    }
                    let _ = write!(
                        self.body,
                        "<path d=\"{}\" fill=\"none\"{} stroke-width=\"1\"/>",
                        path.to_svg(),
                        color_attr("stroke", *color)
                    );
                }
                What::Text(text) => self.emit_text(text)?,
                What::Together(opacity, ops) => {
                    let has_opacity = *opacity < 1.0;
                    if has_opacity {
                        let _ = write!(self.body, "<g opacity=\"{}\">", opacity);
                        opened += 1;
                    }
                    self.emit_ops(ops)?;
                }
                What::BoxShadow {
                    outer,
                    outer_round,
                    inner,
                    inner_round,
                    blur,
                    color,
                    inset,
                } => self.emit_box_shadow(
                    *outer,
                    *outer_round,
                    *inner,
                    *inner_round,
                    *blur,
                    *color,
                    *inset,
                ),
                What::Filtered(ops_list, style, _, ops) => {
                    let id = self.filter_from_ops(ops_list, style)?;
                    let _ = write!(self.body, "<g filter=\"url(#{id})\">");
                    opened += 1;
                    self.emit_ops(ops)?;
                }
                What::Blend(mode, ops) => {
                    let _ = write!(
                        self.body,
                        "<g style=\"mix-blend-mode:{}\">",
                        blend_keyword(*mode)
                    );
                    opened += 1;
                    self.emit_ops(ops)?;
                }
                What::Tiles(shape, tile, steps, gradient, xform) => {
                    self.emit_gradient(shape, *tile, *steps, gradient, *xform)?;
                }
                What::BgPicture(shape, tile, steps, idx, part) => {
                    self.emit_bg_picture(shape, *tile, *steps, *idx, *part)?;
                }
                What::Picture(picture) => self.emit_picture(picture)?,
                What::Svg(drawing, rect, clip) => {
                    let clip_id = self.add_rect_clip(*clip);
                    let _ = write!(
                        self.body,
                        "<g clip-path=\"url(#{clip_id})\"><g transform=\"matrix(1 0 0 1 {} {})\">",
                        rect.x0, rect.y0
                    );
                    self.body.push_str(&drawing.markup());
                    self.body.push_str("</g></g>");
                }
                What::Math(math, rect, color) => self.emit_math(math, *rect, *color)?,
                What::Masked {
                    layers,
                    composites,
                    body,
                } => {
                    self.emit_masked(layers, composites, body)?;
                }
                What::Reflected {
                    reflect,
                    width,
                    height,
                    mask_ops,
                    body,
                } => {
                    self.emit_reflected(op.place, reflect, *width, *height, mask_ops, body)?;
                }
            }
            Ok(())
        })();
        for _ in 0..opened {
            self.body.push_str("</g>");
        }
        for _ in 0..open {
            self.body.push_str("</g>");
        }
        result
    }

    fn capture_ops(&mut self, ops: &[Op<'_>]) -> Result<String, PaintError> {
        let saved = std::mem::take(&mut self.body);
        let result = self.emit_ops(ops);
        let captured = std::mem::replace(&mut self.body, saved);
        result.map(|()| captured)
    }

    fn emit_masked(
        &mut self,
        layers: &[MaskLayer<'_>],
        composites: &[MaskComposite],
        body: &[Op<'_>],
    ) -> Result<(), PaintError> {
        let alpha_only = layers
            .iter()
            .all(|layer| !matches!(layer.mode, MaskMode::Luminance));
        let adds_only = composites
            .iter()
            .all(|mode| matches!(mode, MaskComposite::Add))
            || layers.len() <= 1;
        if !(alpha_only || layers.len() == 1) || !adds_only {
            return Err(self.unsupported("a CSS mask with composites in HTML"));
        }
        let alpha = alpha_only;
        let mut content = String::new();
        for layer in layers {
            content.push_str(&self.capture_ops(&layer.ops)?);
        }
        let id = self.next_id();
        let kind = if alpha { "alpha" } else { "luminance" };
        let _ = write!(
            self.defs,
            "<mask id=\"{id}\" maskUnits=\"userSpaceOnUse\" x=\"-100000\" y=\"-100000\" width=\"200000\" height=\"200000\" maskContentUnits=\"userSpaceOnUse\" mask-type=\"{kind}\">{content}</mask>"
        );
        let _ = write!(self.body, "<g mask=\"url(#{id})\">");
        self.emit_ops(body)?;
        self.body.push_str("</g>");
        Ok(())
    }

    fn emit_reflected(
        &mut self,
        place: Affine,
        reflect: &BoxReflect,
        width: f64,
        height: f64,
        mask_ops: &[Op<'_>],
        body: &[Op<'_>],
    ) -> Result<(), PaintError> {
        let mirror = place * reflection_transform(reflect, width, height) * place.inverse();
        let body_markup = self.capture_ops(body)?;
        let mask = if mask_ops.is_empty() {
            None
        } else {
            let content = self.capture_ops(mask_ops)?;
            let id = self.next_id();
            let _ = write!(
                self.defs,
                "<mask id=\"{id}\" maskUnits=\"userSpaceOnUse\" x=\"-100000\" y=\"-100000\" width=\"200000\" height=\"200000\" maskContentUnits=\"userSpaceOnUse\" mask-type=\"alpha\">{content}</mask>"
            );
            Some(id)
        };
        if let Some(id) = &mask {
            let _ = write!(self.body, "<g mask=\"url(#{id})\">");
        }
        let coeffs = mirror.as_coeffs();
        let _ = write!(
            self.body,
            "<g transform=\"matrix({} {} {} {} {} {})\">",
            coeffs[0], coeffs[1], coeffs[2], coeffs[3], coeffs[4], coeffs[5]
        );
        self.body.push_str(&body_markup);
        self.body.push_str("</g>");
        if mask.is_some() {
            self.body.push_str("</g>");
        }
        self.body.push_str(&body_markup);
        Ok(())
    }

    fn next_id(&mut self) -> String {
        let id = format!("{}-{}", self.prefix, self.next);
        self.next += 1;
        id
    }

    fn add_clip(&mut self, path: &BezPath, even_odd: bool) -> String {
        let id = self.next_id();
        let rule = if even_odd {
            " fill-rule=\"evenodd\""
        } else {
            ""
        };
        let _ = write!(
            self.defs,
            "<clipPath id=\"{id}\" clipPathUnits=\"userSpaceOnUse\"><path d=\"{}\"{rule}/></clipPath>",
            path.to_svg()
        );
        id
    }

    fn add_rect_clip(&mut self, area: Area) -> String {
        let id = self.next_id();
        let _ = write!(
            self.defs,
            "<clipPath id=\"{id}\" clipPathUnits=\"userSpaceOnUse\"><rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\"/></clipPath>",
            area.x0,
            area.y0,
            area.width(),
            area.height()
        );
        id
    }

    fn add_blur_filter(&mut self, std_dev: f64, area: Area) -> String {
        let id = self.next_id();
        let pad = (std_dev * 3.0 + 2.0).max(2.0);
        let region = area.inflate(pad, pad);
        let _ = write!(
            self.defs,
            "<filter id=\"{id}\" filterUnits=\"userSpaceOnUse\" x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\"><feGaussianBlur stdDeviation=\"{std_dev}\" color-interpolation-filters=\"sRGB\"/></filter>",
            region.x0,
            region.y0,
            region.width(),
            region.height()
        );
        id
    }

    fn add_gradient(&mut self, gradient: &Gradient, xform: Affine) -> Result<String, PaintError> {
        let mut stops = String::new();
        for stop in gradient.stops.iter() {
            let color = stop.color.to_alpha_color::<Srgb>().to_rgba8();
            let _ = write!(
                stops,
                "<stop offset=\"{}\" stop-color=\"#{:02x}{:02x}{:02x}\" stop-opacity=\"{}\"/>",
                stop.offset,
                color.r,
                color.g,
                color.b,
                f64::from(color.a) / 255.0
            );
        }
        let id = self.next_id();
        let spread = match gradient.extend {
            Extend::Pad => "pad",
            Extend::Repeat => "repeat",
            Extend::Reflect => "reflect",
        };
        let coeffs = xform.as_coeffs();
        let is_identity = coeffs[0] == 1.0
            && coeffs[1] == 0.0
            && coeffs[2] == 0.0
            && coeffs[3] == 1.0
            && coeffs[4] == 0.0
            && coeffs[5] == 0.0;
        let transform = if is_identity {
            String::new()
        } else {
            format!(
                " gradientTransform=\"matrix({} {} {} {} {} {})\"",
                coeffs[0], coeffs[1], coeffs[2], coeffs[3], coeffs[4], coeffs[5]
            )
        };
        match gradient.kind {
            vello_cpu::peniko::GradientKind::Linear(position) => {
                let _ = write!(
                    self.defs,
                    "<linearGradient id=\"{id}\" gradientUnits=\"userSpaceOnUse\" x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\" spreadMethod=\"{spread}\"{transform}>{stops}</linearGradient>",
                    position.start.x, position.start.y, position.end.x, position.end.y
                );
            }
            vello_cpu::peniko::GradientKind::Radial(position) => {
                let _ = write!(
                    self.defs,
                    "<radialGradient id=\"{id}\" gradientUnits=\"userSpaceOnUse\" cx=\"{}\" cy=\"{}\" r=\"{}\" fx=\"{}\" fy=\"{}\" fr=\"{}\" spreadMethod=\"{spread}\"{transform}>{stops}</radialGradient>",
                    position.end_center.x,
                    position.end_center.y,
                    position.end_radius,
                    position.start_center.x,
                    position.start_center.y,
                    position.start_radius
                );
            }
            vello_cpu::peniko::GradientKind::Sweep(_) => {
                return Err(self.unsupported("a conic gradient in HTML"));
            }
        }
        Ok(id)
    }

    fn emit_tiled<F>(
        &mut self,
        shape: &BezPath,
        tile: Area,
        steps: [Option<f64>; 2],
        mut tile_at: F,
    ) -> Result<(), PaintError>
    where
        F: FnMut(&mut Self, f64, f64, &mut String) -> Result<(), PaintError>,
    {
        if shape.elements().is_empty() || tile.width() <= 0.0 || tile.height() <= 0.0 {
            return Ok(());
        }
        let inside = shape.bounding_box();
        let range = |step: Option<f64>, first: f64, from: f64, to: f64| match step {
            Some(step) if step > 0.0 => (
                ((from - first) / step).floor() as i64,
                ((to - first) / step).ceil() as i64,
            ),
            _ => (0, 1),
        };
        let (left, right) = range(steps[0], tile.x0, inside.x0, inside.x1);
        let (top, bottom) = range(steps[1], tile.y0, inside.y0, inside.y1);
        if (right - left).saturating_mul(bottom - top) > MAX_TILES as i64 {
            return Err(PaintError::Unsupported {
                what: "a background that is there so often".into(),
                element: self.element.to_owned(),
            });
        }
        let clip = self.add_clip(shape, false);
        let _ = write!(self.body, "<g clip-path=\"url(#{clip})\">");
        let mut tiles = String::new();
        for y in top..bottom {
            for x in left..right {
                let ox = tile.x0 + x as f64 * steps[0].unwrap_or(0.0);
                let oy = tile.y0 + y as f64 * steps[1].unwrap_or(0.0);
                tile_at(self, ox, oy, &mut tiles)?;
            }
        }
        self.body.push_str(&tiles);
        self.body.push_str("</g>");
        Ok(())
    }

    fn emit_gradient(
        &mut self,
        shape: &BezPath,
        tile: Area,
        steps: [Option<f64>; 2],
        gradient: &Gradient,
        xform: Affine,
    ) -> Result<(), PaintError> {
        // The gradient is in user space of the original tile; every tile shifts it as a whole.
        let relative =
            Affine::translate((-tile.x0, -tile.y0)) * xform * Affine::translate((tile.x0, tile.y0));
        let mut moved = gradient.clone();
        match &mut moved.kind {
            vello_cpu::peniko::GradientKind::Linear(position) => {
                position.start = Point::new(position.start.x - tile.x0, position.start.y - tile.y0);
                position.end = Point::new(position.end.x - tile.x0, position.end.y - tile.y0);
            }
            vello_cpu::peniko::GradientKind::Radial(position) => {
                position.start_center = Point::new(
                    position.start_center.x - tile.x0,
                    position.start_center.y - tile.y0,
                );
                position.end_center = Point::new(
                    position.end_center.x - tile.x0,
                    position.end_center.y - tile.y0,
                );
            }
            vello_cpu::peniko::GradientKind::Sweep(_) => {}
        }
        if matches!(moved.kind, vello_cpu::peniko::GradientKind::Sweep(_)) {
            let data = gradient_png(&moved, relative, tile)?;
            return self.emit_tiled(shape, tile, steps, |_, ox, oy, out| {
                let _ = write!(
                    out,
                    "<g transform=\"matrix(1 0 0 1 {ox} {oy})\"><image x=\"0\" y=\"0\" width=\"{}\" height=\"{}\" preserveAspectRatio=\"none\" href=\"{data}\"/></g>",
                    tile.width(),
                    tile.height()
                );
                Ok(())
            });
        }
        let id = self.add_gradient(&moved, relative)?;
        self.emit_tiled(shape, tile, steps, |this, ox, oy, out| {
            let _ = write!(
                out,
                "<g transform=\"matrix(1 0 0 1 {ox} {oy})\"><rect x=\"0\" y=\"0\" width=\"{}\" height=\"{}\" fill=\"url(#{id})\"/></g>",
                tile.width(),
                tile.height()
            );
            let _ = this;
            Ok(())
        })
    }

    fn image_data(&self, index: usize) -> Result<String, PaintError> {
        let image = &*self.images[index].1;
        let pixels = image.pixels().map_err(PaintError::Edit)?;
        Ok(png_data_url(pixels))
    }

    fn png_data(&self, picture: &Picture, part: Option<Area>) -> Result<String, PaintError> {
        let image = &*self.images[picture.image].1;
        let pixels = match part {
            Some(part) => cut_out(image, part)?,
            None => image.pixels().map_err(PaintError::Edit)?,
        };
        Ok(png_data_url(pixels))
    }

    fn emit_picture(&mut self, picture: &Picture) -> Result<(), PaintError> {
        let data = self.png_data(picture, None)?;
        let rect = area(picture.rect);
        let clip = picture.clip.map(|clip| self.add_rect_clip(area(clip)));
        if let Some(clip) = &clip {
            let _ = write!(self.body, "<g clip-path=\"url(#{clip})\">");
        }
        let _ = write!(
            self.body,
            "<image x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" preserveAspectRatio=\"none\" href=\"{data}\"/>",
            rect.x0,
            rect.y0,
            rect.width(),
            rect.height()
        );
        if clip.is_some() {
            self.body.push_str("</g>");
        }
        Ok(())
    }

    fn emit_bg_picture(
        &mut self,
        shape: &BezPath,
        tile: Area,
        steps: [Option<f64>; 2],
        idx: usize,
        part: Option<Area>,
    ) -> Result<(), PaintError> {
        let image = &*self.images[idx].1;
        let pixels = match part {
            Some(part) => cut_out(image, part)?,
            None => image.pixels().map_err(PaintError::Edit)?,
        };
        let data = png_data_url(pixels);
        self.emit_tiled(shape, tile, steps, |_, ox, oy, out| {
            let _ = write!(
                out,
                "<g transform=\"matrix(1 0 0 1 {ox} {oy})\"><image x=\"0\" y=\"0\" width=\"{}\" height=\"{}\" preserveAspectRatio=\"none\" href=\"{data}\"/></g>",
                tile.width(),
                tile.height()
            );
            Ok(())
        })
    }

    fn emit_text(&mut self, text: &Text) -> Result<(), PaintError> {
        if text.style.visibility != Visibility::Visible {
            return Ok(());
        }
        let mut path = BezPath::new();
        let mut bitmaps = Vec::new();
        for glyph in &text.glyphs {
            if let Some(bitmap) = glyph.bitmap {
                if bitmap.mask {
                    return Err(self.unsupported("a mask bitmap glyph"));
                }
                bitmaps.push((glyph, bitmap));
                continue;
            }
            if text.face.is_color(glyph.id) {
                return Err(self.unsupported("a color font glyph"));
            }
            text.face.outline(
                glyph.id,
                text.size,
                (glyph.x, glyph.y),
                text.stand,
                &mut path,
            );
        }
        let has_path = !path.elements().is_empty();
        if !has_path && bitmaps.is_empty() {
            return Ok(());
        }
        if !bitmaps.is_empty() && !text.style.text_shadow.is_empty() {
            return Err(self.unsupported("a text shadow on a bitmap glyph"));
        }
        let data = path.to_svg();
        let fill_color = text
            .style
            .rgba(text.style.text_fill_color.unwrap_or(text.style.color));
        let stroke_color = text.style.rgba(text.style.text_stroke_color);
        let stroke_width = text.style.text_stroke_width.value.clamp(0.0, 512.0);
        let mut body = String::new();
        self.emit_text_lines(text, &path, false, &mut body);
        if has_path && !text.style.text_shadow.is_empty() {
            let is_vertical = text.style.is_vertical();
            for shadow in text.style.text_shadow.iter().rev() {
                let color = text.style.rgba(shadow.color);
                if color[3] == 0 {
                    continue;
                }
                let (ox, oy) = if is_vertical {
                    match text.style.writing_mode {
                        WritingMode::SidewaysLeft => (-shadow.y.value, shadow.x.value),
                        _ => (shadow.y.value, -shadow.x.value),
                    }
                } else {
                    (shadow.x.value, shadow.y.value)
                };
                let mut shifted = path.clone();
                shifted.apply_affine(Affine::translate((ox, oy)));
                let std_dev = (shadow.blur.value * 0.5).clamp(0.0, 256.0);
                let filter = if std_dev > 0.0 {
                    let area = shifted.bounding_box();
                    let area = Area::new(area.x0, area.y0, area.x1, area.y1);
                    Some(self.add_blur_filter(std_dev, area))
                } else {
                    None
                };
                let filter =
                    filter.map_or_else(String::new, |id| format!(" filter=\"url(#{id})\""));
                let _ = write!(
                    body,
                    "<path d=\"{}\"{}{}/>",
                    shifted.to_svg(),
                    color_attr("fill", color),
                    filter
                );
            }
        }
        let draw_fill = |out: &mut String| {
            if has_path && fill_color[3] > 0 {
                let _ = write!(
                    out,
                    "<path d=\"{data}\"{}/>",
                    color_attr("fill", fill_color)
                );
            }
        };
        let draw_stroke = |out: &mut String| {
            if has_path && stroke_width > 0.0 && stroke_color[3] > 0 {
                let _ = write!(
                    out,
                    "<path d=\"{data}\" fill=\"none\"{} stroke-width=\"{stroke_width}\"/>",
                    color_attr("stroke", stroke_color)
                );
            }
        };
        if text.style.paint_order_stroke {
            draw_stroke(&mut body);
            draw_fill(&mut body);
        } else {
            draw_fill(&mut body);
            draw_stroke(&mut body);
        }
        for (glyph, bitmap) in bitmaps {
            let data = self.image_data(bitmap.image)?;
            let image_place = match text.stand {
                Stand::Along => Affine::translate((glyph.x + bitmap.x, glyph.y + bitmap.y)),
                Stand::Upright(times) => Affine::new([
                    0.0,
                    -times,
                    1.0,
                    0.0,
                    glyph.x + bitmap.y,
                    glyph.y - times * bitmap.x,
                ]),
            };
            let [a, b, c, d, e, f] = image_place.as_coeffs();
            let _ = write!(
                body,
                "<image x=\"0\" y=\"0\" width=\"{}\" height=\"{}\" preserveAspectRatio=\"none\" href=\"{data}\" transform=\"matrix({a} {b} {c} {d} {e} {f})\"/>",
                bitmap.width, bitmap.height
            );
        }
        if has_path
            && let Some(thick) = text.face.bolder(text.size)
            && fill_color[3] > 0
        {
            let _ = write!(
                body,
                "<path d=\"{data}\" fill=\"none\"{} stroke-width=\"{thick}\"/>",
                color_attr("stroke", fill_color)
            );
        }
        self.emit_text_lines(text, &path, true, &mut body);
        self.body.push_str(&body);
        Ok(())
    }

    fn emit_text_lines(&mut self, text: &Text, path: &BezPath, through: bool, out: &mut String) {
        let lines: Vec<_> = text
            .lines
            .iter()
            .filter(|line| line.0.through == through)
            .collect();
        for (line, color) in lines {
            let (left, right) = (text.x, text.x + text.width);
            let thickness = line.thickness.floor();
            let top = text.baseline + line.top;
            let spans = match line.skip_ink {
                true => ink_spans(
                    path,
                    (left, right),
                    (top, top + thickness.max(1.0)),
                    line.thickness.max(1.5),
                ),
                false => vec![(left, right)],
            };
            let rect = |from: f64, to: f64, top: f64| Area::new(from, top, to, top + thickness);
            if *color == [0; 4] {
                continue;
            }
            let rect_svg = |out: &mut String, area: Area| {
                if area.width() <= 0.0 || area.height() <= 0.0 {
                    return;
                }
                let _ = write!(
                    out,
                    "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\"{}/>",
                    area.x0,
                    area.y0,
                    area.width(),
                    area.height(),
                    color_attr("fill", *color)
                );
            };
            for (s0, s1) in spans {
                if s1 <= s0 {
                    continue;
                }
                match line.style {
                    LineStyle::Solid => rect_svg(out, rect(s0, s1, top)),
                    LineStyle::Double => {
                        rect_svg(out, rect(s0, s1, top));
                        rect_svg(out, rect(s0, s1, top + line.second));
                    }
                    style @ (LineStyle::Dotted | LineStyle::Dashed) => {
                        let style = match style {
                            LineStyle::Dotted => BorderStyle::Dotted,
                            _ => BorderStyle::Dashed,
                        };
                        let thickness = line.thickness.round();
                        let middle = (top + line.thickness / 2.0).floor() + thickness % 2.0 / 2.0;
                        let is_round = style == BorderStyle::Dotted && thickness > 3.0;
                        let inset = if is_round { thickness / 2.0 } else { 0.0 };
                        let mut bez = BezPath::new();
                        bez.move_to((left + inset, middle));
                        bez.line_to(((right - inset).max(left + inset), middle));
                        let dashed_path = dashed(&bez, thickness, style);
                        if line.skip_ink {
                            let clip =
                                self.add_rect_clip(Area::new(s0, 0.0, s1, f64::from(u16::MAX)));
                            let _ = write!(out, "<g clip-path=\"url(#{clip})\">");
                        }
                        let _ = write!(
                            out,
                            "<path d=\"{}\"{}/>",
                            dashed_path.to_svg(),
                            color_attr("fill", *color)
                        );
                        if line.skip_ink {
                            out.push_str("</g>");
                        }
                    }
                    LineStyle::Wavy => {
                        let clip = self.add_rect_clip(Area::new(s0, 0.0, s1, f64::from(u16::MAX)));
                        let wave_path = wave(left, right, top + line.second, line.thickness);
                        let _ = write!(
                            out,
                            "<g clip-path=\"url(#{clip})\"><path d=\"{}\" fill=\"none\"{} stroke-width=\"{}\"/></g>",
                            wave_path.to_svg(),
                            color_attr("stroke", *color),
                            line.thickness
                        );
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_box_shadow(
        &mut self,
        outer: Area,
        outer_round: [(f64, f64); 4],
        inner: Area,
        inner_round: [(f64, f64); 4],
        blur: f64,
        color: [u8; 4],
        inset: bool,
    ) {
        if color[3] == 0 {
            return;
        }
        let std_dev = (blur * 0.5).clamp(0.0, 256.0);
        let pad = (std_dev * 3.0).clamp(2.0, 512.0);
        if inset {
            let outer_path = rounded(outer, outer_round);
            let clip = self.add_clip(&outer_path, false);
            let mut path = rounded(outer.inflate(pad, pad), outer_round);
            if inner.width() > 0.0 && inner.height() > 0.0 {
                path.extend(rounded(inner, inner_round).reverse_subpaths());
            }
            let filter = if std_dev > 0.0 {
                let region = outer.inflate(pad + std_dev * 3.0, pad + std_dev * 3.0);
                Some(self.add_blur_filter(std_dev, region))
            } else {
                None
            };
            let filter = filter.map_or_else(String::new, |id| format!(" filter=\"url(#{id})\""));
            let _ = write!(
                self.body,
                "<g clip-path=\"url(#{clip})\"><path d=\"{}\"{}{}/></g>",
                path.to_svg(),
                color_attr("fill", color),
                filter
            );
        } else {
            let shadow_path = rounded(outer, outer_round);
            let mut cutout = outer.inflate(pad, pad).to_path(0.1);
            if inner.width() > 0.0 && inner.height() > 0.0 {
                cutout.extend(rounded(inner, inner_round).reverse_subpaths());
            }
            let clip = self.add_clip(&cutout, false);
            let filter = if std_dev > 0.0 {
                Some(self.add_blur_filter(std_dev, outer))
            } else {
                None
            };
            let filter = filter.map_or_else(String::new, |id| format!(" filter=\"url(#{id})\""));
            let _ = write!(
                self.body,
                "<g clip-path=\"url(#{clip})\"><path d=\"{}\"{}{}/></g>",
                shadow_path.to_svg(),
                color_attr("fill", color),
                filter
            );
        }
    }

    fn emit_math(
        &mut self,
        math: &math::Math,
        rect: Rect,
        inherited: [u8; 4],
    ) -> Result<(), PaintError> {
        let scale = match (math.width > 0.0, rect.width > 0.0) {
            (true, true) => rect.width / math.width,
            _ => 1.0,
        };
        let top = rect.y + math.ascent * scale;
        let root = &math.root_style;
        if root.text_decoration.iter().any(|&line| line) {
            self.emit_math_decorations(math, root, &math.items, rect, top, scale, false);
        }
        let region = Area::new(rect.x, rect.y, rect.x + rect.width, rect.y + rect.height);
        self.emit_math_shadows(math, root, &math.items, rect, top, scale, region);
        self.emit_math_items(math, &math.items, rect, scale, inherited)?;
        if root.text_decoration.iter().any(|&line| line) {
            self.emit_math_decorations(math, root, &math.items, rect, top, scale, true);
        }
        Ok(())
    }

    fn emit_math_items(
        &mut self,
        math: &math::Math,
        items: &[MathItem],
        rect: Rect,
        scale: f64,
        inherited: [u8; 4],
    ) -> Result<(), PaintError> {
        let top = rect.y + math.ascent * scale;
        let area = |x: f64, y: f64, width: f64, height: f64| {
            Area::new(
                rect.x + x * scale,
                top + y * scale,
                rect.x + (x + width) * scale,
                top + (y + height) * scale,
            )
        };
        let fill = |out: &mut String, area: Area, color: [u8; 4]| {
            let _ = write!(
                out,
                "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\"{}/>",
                area.x0,
                area.y0,
                area.width(),
                area.height(),
                color_attr("fill", color)
            );
        };
        let mut at = 0;
        while at < items.len() {
            if let Some(border) = math_border_box(&items[at..], inherited) {
                let local = Rect {
                    x: rect.x + border.x * scale,
                    y: top + border.y * scale,
                    width: border.width * scale,
                    height: border.height * scale,
                };
                let widths = border.sides.map(|side| side * scale);
                let paths = border_paths(
                    local,
                    widths,
                    border.colors,
                    border.styles,
                    [(0.0, 0.0); 4],
                    WritingMode::Horizontal,
                );
                for (path, color) in paths {
                    let _ = write!(
                        self.body,
                        "<path d=\"{}\"{}/>",
                        path.to_svg(),
                        color_attr("fill", color)
                    );
                }
                at += 4;
                continue;
            }
            match &items[at] {
                MathItem::Background {
                    x,
                    y,
                    width,
                    height,
                    color,
                }
                | MathItem::Rule {
                    x,
                    y,
                    width,
                    height,
                    color: Some(color),
                } => fill(&mut self.body, area(*x, *y, *width, *height), *color),
                MathItem::Rule {
                    x,
                    y,
                    width,
                    height,
                    color: None,
                } => fill(&mut self.body, area(*x, *y, *width, *height), inherited),
                MathItem::Glyph {
                    glyph,
                    face,
                    x,
                    y,
                    size,
                    advance,
                    color,
                    mirrored,
                } => {
                    let mut path = BezPath::new();
                    math.faces[usize::from(*face)].outline_math(
                        *glyph,
                        *size * scale,
                        (rect.x + *x * scale, top + *y * scale),
                        *mirrored,
                        *advance * scale,
                        &mut path,
                    );
                    let _ = write!(
                        self.body,
                        "<path d=\"{}\"{}/>",
                        path.to_svg(),
                        color_attr("fill", color.unwrap_or(inherited))
                    );
                }
                MathItem::Border {
                    x,
                    y,
                    width,
                    height,
                    color,
                    ..
                } => fill(
                    &mut self.body,
                    area(*x, *y, *width, *height),
                    color.unwrap_or(inherited),
                ),
                MathItem::Group {
                    style,
                    x,
                    y,
                    width,
                    height,
                    shadow,
                    decoration,
                    items: children,
                } => self.emit_math_group(
                    math,
                    style,
                    area(*x, *y, *width, *height),
                    children,
                    rect,
                    scale,
                    inherited,
                    *shadow,
                    *decoration,
                )?,
            }
            at += 1;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_math_group(
        &mut self,
        math: &math::Math,
        style: &Style,
        group: Area,
        items: &[MathItem],
        rect: Rect,
        scale: f64,
        inherited: [u8; 4],
        shadow: bool,
        decoration: bool,
    ) -> Result<(), PaintError> {
        let top = rect.y + math.ascent * scale;
        let mut opened = 0usize;
        if style.mix_blend_mode != BlendMode::Normal {
            let _ = write!(
                self.body,
                "<g style=\"mix-blend-mode:{}\">",
                blend_keyword(style.mix_blend_mode)
            );
            opened += 1;
        }
        if let Some((path, rule)) = math_clip(style, group) {
            let id = self.add_clip(&path, rule == Fill::EvenOdd);
            let _ = write!(self.body, "<g clip-path=\"url(#{id})\">");
            opened += 1;
        }
        if !style.mask_image.is_empty() {
            let layers = math_mask_layers(style, group, self.bg_images);
            let alpha_only = layers
                .iter()
                .all(|layer| !matches!(layer.mode, MaskMode::Luminance));
            let adds_only = style
                .mask_composite
                .iter()
                .all(|mode| matches!(mode, MaskComposite::Add))
                || layers.len() <= 1;
            if layers.len() > 1 && !adds_only {
                return Err(self.unsupported("a CSS mask with composites in MathML"));
            }
            let mut content = String::new();
            for layer in &layers {
                content.push_str(&self.capture_ops(&layer.ops)?);
            }
            let id = self.next_id();
            let kind = if alpha_only { "alpha" } else { "luminance" };
            let _ = write!(
                self.defs,
                "<mask id=\"{id}\" maskUnits=\"userSpaceOnUse\" x=\"-100000\" y=\"-100000\" width=\"200000\" height=\"200000\" maskContentUnits=\"userSpaceOnUse\" mask-type=\"{kind}\">{content}</mask>"
            );
            let _ = write!(self.body, "<g mask=\"url(#{id})\">");
            opened += 1;
        }
        let opacity = style.opacity;
        if opacity != 1.0 {
            let _ = write!(self.body, "<g opacity=\"{opacity}\">");
            opened += 1;
        }
        if !style.filter.is_empty() {
            let id = self.filter_from_ops(&style.filter, style)?;
            let _ = write!(self.body, "<g filter=\"url(#{id})\">");
            opened += 1;
        }
        let transform = math_group_transform(style, group);
        let coeffs = transform.as_coeffs();
        let identity = coeffs[0] == 1.0
            && coeffs[1] == 0.0
            && coeffs[2] == 0.0
            && coeffs[3] == 1.0
            && coeffs[4] == 0.0
            && coeffs[5] == 0.0;
        if !identity {
            let _ = write!(
                self.body,
                "<g transform=\"matrix({} {} {} {} {} {})\">",
                coeffs[0], coeffs[1], coeffs[2], coeffs[3], coeffs[4], coeffs[5]
            );
            opened += 1;
        }
        let chrome = math_chrome(style, group, self.bg_images);
        if !chrome.is_empty() {
            self.emit_ops(&chrome)?;
        }
        if decoration {
            self.emit_math_decorations(math, style, items, rect, top, scale, false);
        }
        if shadow {
            self.emit_math_shadows(math, style, items, rect, top, scale, group);
        }
        self.emit_math_items(math, items, rect, scale, inherited)?;
        if decoration {
            self.emit_math_decorations(math, style, items, rect, top, scale, true);
        }
        for _ in 0..opened {
            self.body.push_str("</g>");
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_math_shadows(
        &mut self,
        math: &math::Math,
        style: &Style,
        items: &[MathItem],
        rect: Rect,
        top: f64,
        scale: f64,
        region: Area,
    ) {
        if style.text_shadow.is_empty() {
            return;
        }
        let mut body = String::new();
        for shadow in style.text_shadow.iter().rev() {
            let [r, g, b, a] = style.rgba(shadow.color);
            if a == 0 {
                continue;
            }
            let ox = shadow.x.value * scale;
            let oy = shadow.y.value * scale;
            let std_dev = (shadow.blur.value * 0.5 * scale).clamp(0.0, 256.0) as f32;
            let filter = if std_dev > 0.0 {
                Some(self.add_blur_filter(f64::from(std_dev), region))
            } else {
                None
            };
            if let Some(id) = &filter {
                let _ = write!(body, "<g filter=\"url(#{id})\">");
            }
            walk_math_glyphs(
                items,
                rect,
                top,
                scale,
                Affine::IDENTITY,
                true,
                &mut |item, place| {
                    let mut path = BezPath::new();
                    math_glyph_outline(math, item, rect, top, scale, &mut path);
                    if path.elements().is_empty() {
                        return;
                    }
                    let place = place * Affine::translate((ox, oy));
                    let coeffs = place.as_coeffs();
                    let identity = coeffs[0] == 1.0
                        && coeffs[1] == 0.0
                        && coeffs[2] == 0.0
                        && coeffs[3] == 1.0
                        && coeffs[4] == 0.0
                        && coeffs[5] == 0.0;
                    let transform = if identity {
                        String::new()
                    } else {
                        format!(
                            " transform=\"matrix({} {} {} {} {} {})\"",
                            coeffs[0], coeffs[1], coeffs[2], coeffs[3], coeffs[4], coeffs[5]
                        )
                    };
                    let _ = write!(
                        body,
                        "<path d=\"{}\"{}{}/>",
                        path.to_svg(),
                        transform,
                        color_attr("fill", [r, g, b, a])
                    );
                },
            );
            if filter.is_some() {
                body.push_str("</g>");
            }
        }
        self.body.push_str(&body);
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_math_decorations(
        &mut self,
        math: &math::Math,
        style: &Style,
        items: &[MathItem],
        rect: Rect,
        top: f64,
        scale: f64,
        through: bool,
    ) {
        let Some(face) = math_first_face(math, items) else {
            return;
        };
        let lines: Vec<MathDecoLine> = math_deco_lines(style, face)
            .into_iter()
            .filter(|line| line.through == through)
            .collect();
        if lines.is_empty() {
            return;
        }
        let color = style.rgba(style.decoration_color);
        if color[3] == 0 {
            return;
        }
        let mut body = String::new();
        walk_math_glyphs(
            items,
            rect,
            top,
            scale,
            Affine::IDENTITY,
            false,
            &mut |item, place| {
                let MathItem::Glyph { x, y, advance, .. } = item else {
                    return;
                };
                let left = rect.x + *x * scale;
                let right = left + *advance * scale;
                if right <= left {
                    return;
                }
                let baseline = top + *y * scale;
                let mut glyph_path = BezPath::new();
                math_glyph_outline(math, item, rect, top, scale, &mut glyph_path);
                let coeffs = place.as_coeffs();
                let identity = coeffs[0] == 1.0
                    && coeffs[1] == 0.0
                    && coeffs[2] == 0.0
                    && coeffs[3] == 1.0
                    && coeffs[4] == 0.0
                    && coeffs[5] == 0.0;
                let transform = if identity {
                    String::new()
                } else {
                    format!(
                        " transform=\"matrix({} {} {} {} {} {})\"",
                        coeffs[0], coeffs[1], coeffs[2], coeffs[3], coeffs[4], coeffs[5]
                    )
                };
                let _ = write!(body, "<g{transform}>");
                for line in &lines {
                    let line_top = baseline + line.top * scale;
                    let thickness = (line.thickness * scale).max(1.0);
                    let spans = match line.skip_ink {
                        true => ink_spans(
                            &glyph_path,
                            (left, right),
                            (line_top, line_top + thickness),
                            thickness.max(1.5),
                        ),
                        false => vec![(left, right)],
                    };
                    for (s0, s1) in spans {
                        if s1 <= s0 {
                            continue;
                        }
                        match line.style {
                            LineStyle::Solid => {
                                let _ = write!(
                                    body,
                                    "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\"{}/>",
                                    s0,
                                    line_top,
                                    s1 - s0,
                                    thickness,
                                    color_attr("fill", color)
                                );
                            }
                            LineStyle::Double => {
                                for top in [line_top, line_top + line.second * scale] {
                                    let _ = write!(
                                        body,
                                        "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\"{}/>",
                                        s0,
                                        top,
                                        s1 - s0,
                                        thickness,
                                        color_attr("fill", color)
                                    );
                                }
                            }
                            style @ (LineStyle::Dotted | LineStyle::Dashed) => {
                                let border = if style == LineStyle::Dotted {
                                    BorderStyle::Dotted
                                } else {
                                    BorderStyle::Dashed
                                };
                                let rounded = thickness.round();
                                let middle =
                                    (line_top + thickness / 2.0).floor() + rounded % 2.0 / 2.0;
                                let round = border == BorderStyle::Dotted && rounded > 3.0;
                                let inset = if round { rounded / 2.0 } else { 0.0 };
                                let mut path = BezPath::new();
                                path.move_to((s0 + inset, middle));
                                path.line_to(((s1 - inset).max(s0 + inset), middle));
                                let _ = write!(
                                    body,
                                    "<path d=\"{}\"{}/>",
                                    dashed(&path, rounded, border).to_svg(),
                                    color_attr("fill", color)
                                );
                            }
                            LineStyle::Wavy => {
                                let _ = write!(
                                    body,
                                    "<path d=\"{}\" fill=\"none\" stroke=\"#{:02x}{:02x}{:02x}\" stroke-opacity=\"{}\" stroke-width=\"{}\" />",
                                    wave(s0, s1, line_top + line.second * scale, thickness)
                                        .to_svg(),
                                    color[0],
                                    color[1],
                                    color[2],
                                    f64::from(color[3]) / 255.0,
                                    thickness
                                );
                            }
                        }
                    }
                }
                body.push_str("</g>");
            },
        );
        self.body.push_str(&body);
    }

    fn filter_from_ops(
        &mut self,
        ops_list: &[FilterOp],
        style: &Style,
    ) -> Result<String, PaintError> {
        let id = self.next_id();
        let mut def = format!(
            "<filter id=\"{id}\" filterUnits=\"userSpaceOnUse\" x=\"-100000\" y=\"-100000\" width=\"200000\" height=\"200000\">"
        );
        for op in ops_list {
            match op {
                FilterOp::Blur(radius) => {
                    let _ = write!(
                        def,
                        "<feGaussianBlur stdDeviation=\"{}\" color-interpolation-filters=\"sRGB\"/>",
                        radius.value.max(0.0)
                    );
                }
                FilterOp::DropShadow(shadow) => {
                    let [r, g, b, a] = style.rgba(shadow.color);
                    let _ = write!(
                        def,
                        "<feDropShadow dx=\"{}\" dy=\"{}\" stdDeviation=\"{}\" flood-color=\"#{r:02x}{g:02x}{b:02x}\" flood-opacity=\"{}\" color-interpolation-filters=\"sRGB\"/>",
                        shadow.x.value,
                        shadow.y.value,
                        shadow.blur.value.max(0.0) * 0.5,
                        f64::from(a) / 255.0
                    );
                }
                FilterOp::Opacity(amount) => {
                    let _ = write!(
                        def,
                        "<feComponentTransfer color-interpolation-filters=\"sRGB\"><feFuncA type=\"linear\" slope=\"{}\" intercept=\"0\"/></feComponentTransfer>",
                        amount.clamp(0.0, 1.0)
                    );
                }
                FilterOp::Svg { .. } | FilterOp::Url { .. } => {
                    return Err(self.unsupported("a CSS `filter: url()` in HTML"));
                }
                other => {
                    if let Some(matrix) = filter_matrix(other) {
                        let values: Vec<String> =
                            matrix.iter().map(|value| format!("{value}")).collect();
                        let _ = write!(
                            def,
                            "<feColorMatrix type=\"matrix\" values=\"{}\" color-interpolation-filters=\"sRGB\"/>",
                            values.join(" ")
                        );
                    }
                }
            }
        }
        def.push_str("</filter>");
        self.defs.push_str(&def);
        Ok(id)
    }
}

/// The number of each text on a page in the order of the document.
fn text_order(fragment: &Fragment, order: &mut HashMap<usize, usize>) {
    for piece in &fragment.pieces {
        match piece {
            Piece::Text(text) => {
                order.insert(std::ptr::from_ref(text) as usize, order.len());
            }
            Piece::Math(math, _) => {
                order.insert(Rc::as_ptr(math) as usize, order.len());
            }
            Piece::Svg(drawing, ..) => {
                order.insert(Rc::as_ptr(drawing) as usize, order.len());
            }
            Piece::Block(child)
            | Piece::Atom(child)
            | Piece::Turned(_, child)
            | Piece::Rotated(_, child) => {
                text_order(child, order);
            }
            _ => {}
        }
    }
}

fn find_words(ops: &[Op], order: &HashMap<usize, usize>, all: &mut Vec<(usize, Word)>) {
    for op in ops {
        match &op.what {
            What::Together(_, ops) | What::Blend(_, ops) | What::Filtered(_, _, _, ops) => {
                find_words(ops, order, all)
            }
            What::Masked { body, .. } | What::Reflected { body, .. } => {
                find_words(body, order, all)
            }
            What::Svg(drawing, rect, _) => {
                let place = op.place * Affine::translate(rect.origin().to_vec2());
                let at = order
                    .get(&(std::ptr::from_ref(*drawing) as usize))
                    .copied()
                    .unwrap_or(usize::MAX);
                for word in drawing.words() {
                    let area = Area::new(word.x, word.y, word.x + word.width, word.y + word.height);
                    let area = place.transform_rect_bbox(area);
                    all.push((
                        at,
                        Word {
                            text: word.text.clone(),
                            x: area.x0,
                            y: area.y0,
                            width: area.width(),
                            height: area.height(),
                        },
                    ));
                }
            }
            What::Text(text) => {
                let top = text.baseline - text.metrics.ascent;
                let height = text.metrics.ascent + text.metrics.descent;
                let at = order.get(&(std::ptr::from_ref(*text) as usize)).copied();
                let at = at.unwrap_or(usize::MAX);
                for word in text.words.iter().filter(|word| !word.text.is_empty()) {
                    let area = Area::new(word.x, top, word.x + word.width, top + height);
                    let area = op.place.transform_rect_bbox(area);
                    let word = Word {
                        text: word.text.clone(),
                        x: area.x0,
                        y: area.y0,
                        width: area.width(),
                        height: area.height(),
                    };
                    all.push((at, word));
                }
            }
            What::Math(math, rect, _) => {
                let at = order
                    .get(&(std::ptr::from_ref(*math) as usize))
                    .copied()
                    .unwrap_or(usize::MAX);
                let scale = match (math.width > 0.0, rect.width > 0.0) {
                    (true, true) => rect.width / math.width,
                    _ => 1.0,
                };
                let formula_top = rect.y + math.ascent * scale;
                for word in &math.words {
                    let metrics = math.faces[usize::from(word.face)].metrics(word.size * scale);
                    let top = formula_top + word.baseline * scale - metrics.ascent;
                    let area = Area::new(
                        rect.x + word.x * scale,
                        top,
                        rect.x + (word.x + word.width) * scale,
                        top + metrics.ascent + metrics.descent,
                    );
                    let affine = math_word_affine(math, word, *rect, formula_top, scale);
                    let area = affine.transform_rect_bbox(area);
                    let area = op.place.transform_rect_bbox(area);
                    all.push((
                        at,
                        Word {
                            text: word.text.clone(),
                            x: area.x0,
                            y: area.y0,
                            width: area.width(),
                            height: area.height(),
                        },
                    ));
                }
            }
            _ => {}
        }
    }
}

fn math_word_affine(
    math: &math::Math,
    word: &math::MathWord,
    rect: Rect,
    top: f64,
    scale: f64,
) -> Affine {
    fn walk(
        items: &[MathItem],
        word: &math::MathWord,
        rect: Rect,
        top: f64,
        scale: f64,
        affine: Affine,
    ) -> Affine {
        let mut found = affine;
        for item in items {
            let MathItem::Group {
                style,
                x,
                y,
                width,
                height,
                items: children,
                ..
            } = item
            else {
                continue;
            };
            let inside = word.x >= *x - 1e-3
                && word.x <= *x + *width + 1e-3
                && word.baseline >= *y - 1e-3
                && word.baseline <= *y + *height + 1e-3;
            let next = if inside {
                let group = Area::new(
                    rect.x + *x * scale,
                    top + *y * scale,
                    rect.x + (*x + *width) * scale,
                    top + (*y + *height) * scale,
                );
                let local = math_group_transform(style, group);
                found = affine * local;
                found
            } else {
                affine
            };
            found = walk(children, word, rect, top, scale, next);
        }
        found
    }
    let _ = math;
    walk(&math.items, word, rect, top, scale, Affine::IDENTITY)
}

/// How a page becomes pixels.
struct Plan {
    /// The image that is all of the page, and keeps its pixels.
    under: Option<usize>,
    /// Where that image was on the page.
    under_rect: Option<Area>,
    size: (u32, u32),
    view: Affine,
}

/// How large a page is in pixels, see [`draw`].
pub fn size(
    page: &Fragment,
    images: &[Loaded],
    bg_images: &BgMap,
    scale: Scale,
) -> Result<(u32, u32), PaintError> {
    Ok(plan(&mut ops(page, bg_images), area(whole(page)), images, scale)?.size)
}

/// How many pixels a page gets.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Scale {
    /// For each CSS pixel, if no image says how many.
    Times(f64),
    /// This many from the left to the right, whatever the images have.
    Width(u32),
}

/// Leaves out what is behind an image that covers the page, as nobody can see that.
fn plan(
    ops: &mut Vec<Op>,
    whole: Area,
    images: &[Loaded],
    scale: Scale,
) -> Result<Plan, PaintError> {
    let covers = |op: &Op| match &op.what {
        What::Picture(picture) => {
            let rect = op.place.transform_rect_bbox(area(picture.rect));
            let near = |a: f64, b: f64| (a - b).abs() <= NEARLY;
            is_moved(op.place)
                && !images[picture.image].1.has_alpha()
                && near(rect.x0, whole.x0)
                && near(rect.y0, whole.y0)
                && near(rect.x1, whole.x1)
                && near(rect.y1, whole.y1)
                && op.clips.iter().all(|(place, clip)| {
                    let Clip::Rect(clip) = clip else {
                        return false;
                    };
                    let clip = place.transform_rect_bbox(*clip).inflate(NEARLY, NEARLY);
                    is_moved(*place) && clip.contains_rect(whole)
                })
        }
        _ => false,
    };
    let mut under = None;
    if let Some(at) = ops.iter().rposition(covers) {
        ops.drain(..at);
        if let What::Picture(picture) = &ops[0].what {
            let width = images[picture.image].1.size().0;
            if matches!(scale, Scale::Times(_)) || scale == Scale::Width(width) {
                let rect = ops[0].place.transform_rect_bbox(area(picture.rect));
                under = Some((picture.image, rect));
                ops.remove(0);
            }
        }
    }

    let (size, view) = if let Some((image, rect)) = under {
        let (width, height) = images[image].1.size();
        let times = (
            f64::from(width) / rect.width(),
            f64::from(height) / rect.height(),
        );
        let view =
            Affine::scale_non_uniform(times.0, times.1) * Affine::translate((-rect.x0, -rect.y0));
        ((width, height), view)
    } else {
        let scale = match scale {
            Scale::Width(width) => f64::from(width) / whole.width(),
            Scale::Times(times) => {
                // As sharp as the sharpest image, but a blurry one does not make the text blurry too.
                let mut most = 0.0_f64;
                sharpest(ops, images, &mut most);
                let times = match most > 0.0 {
                    true => times.max(most).max(1.0),
                    false => times,
                };
                times.min(f64::from(MAX_SIDE) / whole.width().max(whole.height()))
            }
        };
        let side = |side: f64| (side * scale).round().max(1.0) as u32;
        (
            (side(whole.width()), side(whole.height())),
            Affine::scale(scale),
        )
    };
    if size.0.max(size.1) > MAX_SIDE {
        return Err(PaintError::Size(format!(
            "it is {}x{} pixels large, and {MAX_SIDE} is the most",
            size.0, size.1
        )));
    }
    let under_rect = under.map(|(_, rect)| rect);
    let under = under.map(|(image, _)| image);
    Ok(Plan {
        under,
        under_rect,
        size,
        view,
    })
}

/// The path of the image that a page shows and nothing else, if it has one.
pub fn only_image(
    page: &Fragment,
    images: &[Loaded],
    bg_images: &BgMap,
    scale: Scale,
) -> Result<Option<String>, PaintError> {
    let mut ops = ops(page, bg_images);
    let Plan {
        under, under_rect, ..
    } = plan(&mut ops, area(whole(page)), images, scale)?;
    let Some(image) = under else {
        return Ok(None);
    };
    if !ops.is_empty() {
        return Ok(None);
    }
    let rect = under_rect.unwrap_or_default();
    let (width, height) = images[image].1.size();
    if width == 0 || height == 0 || rect.width() <= 0.0 || rect.height() <= 0.0 {
        return Ok(None);
    }
    let (across, down) = (
        f64::from(width) / rect.width(),
        f64::from(height) / rect.height(),
    );
    // A stretched image would keep its old shape when its bytes are copied.
    if (across - down).abs() > across.max(down) * 0.01 {
        return Ok(None);
    }
    Ok(Some(images[image].0.clone()))
}

pub fn draw(
    page: &Fragment,
    images: &[Loaded],
    bg_images: &BgMap,
    files: &Files,
    (library, spare): (&dyn Images, &Spare),
    scale: Scale,
    transparent: bool,
) -> Result<Drawn, PaintError> {
    let mut ops = ops(page, bg_images);
    let Plan {
        under, size, view, ..
    } = plan(&mut ops, area(whole(page)), images, scale)?;
    let under = under.map(|image| Arc::clone(&images[image].1));
    let over = if ops.is_empty() && under.is_some() {
        None
    } else {
        Some(render(
            &ops,
            Book {
                images,
                library,
                files,
                bg_images,
            },
            (size, spare),
            view,
            under.is_none() && !transparent,
        )?)
    };
    Ok(Drawn { under, over })
}

fn area(rect: Rect) -> Area {
    Area::new(rect.x, rect.y, rect.x + rect.width, rect.y + rect.height)
}

/// The width and height of a page, which is on its side as long as its text is vertical.
pub fn size_on_page(page: &Fragment) -> (f64, f64) {
    let Rect { width, height, .. } = page.rect;
    match page.style.is_vertical() {
        true => (height, width),
        false => (width, height),
    }
}

fn whole(page: &Fragment) -> Rect {
    let (width, height) = size_on_page(page);
    Rect {
        x: 0.0,
        y: 0.0,
        width,
        height,
    }
}

/// Puts vertical text into `rect` of the page as it is seen. Its next line is on the left.
fn on_side(rect: Rect) -> Affine {
    Affine::new([0.0, 1.0, -1.0, 0.0, rect.x + rect.width, rect.y])
}

/// Puts what is upright on the page into `rect` of vertical text, from its corner on the page.
fn upright(rect: Rect) -> Affine {
    Affine::new([0.0, -1.0, 1.0, 0.0, rect.x, rect.y + rect.height])
}

/// Puts vertical text into `rect` of the page.
fn onto_page(rect: Rect, style: &Style) -> Affine {
    match style.goes_up() {
        true => upright(rect),
        false => on_side(rect),
    }
}

/// Puts what is upright on the page into `rect` of vertical text with this style.
fn off_page(rect: Rect, style: &Style) -> Affine {
    match style.goes_up() {
        true => on_side(rect),
        false => upright(rect),
    }
}

/// Whether a place is not turned, stretched or made larger.
fn is_moved(place: Affine) -> bool {
    place.as_coeffs()[..4] == [1.0, 0.0, 0.0, 1.0]
}

fn sharpest(ops: &[Op], images: &[Loaded], most: &mut f64) {
    for op in ops {
        match &op.what {
            What::Together(_, ops) | What::Blend(_, ops) | What::Filtered(_, _, _, ops) => {
                sharpest(ops, images, most);
            }
            What::Masked { body, .. } | What::Reflected { body, .. } => {
                sharpest(body, images, most)
            }
            What::Picture(picture) if picture.rect.width >= 1.0 => {
                let times = op.place.determinant().abs().sqrt();
                let width = f64::from(images[picture.image].1.size().0);
                if times > 0.0 {
                    *most = most.max(width / (picture.rect.width * times));
                }
            }
            _ => {}
        }
    }
}

/// All of a page from the back to the front.
fn ops<'a>(page: &'a Fragment, bg_images: &'a BgMap) -> Vec<Op<'a>> {
    let page_area = area(page.rect);
    let state = State {
        place: match page.style.is_vertical() {
            true => onto_page(whole(page), &page.style),
            false => Affine::IDENTITY,
        },
        clips: Rc::default(),
    };
    // The background of the root is that of the whole page, and else it is the one of `body`.
    let root = page.pieces.iter().find_map(as_block);
    let body = root.and_then(|root| root.pieces.iter().find_map(as_block));
    let canvas = [root, body]
        .into_iter()
        .flatten()
        .find(|one| one.style.has_background());
    let mut all = Vec::new();
    if let Some(canvas) = canvas {
        let color = Op {
            place: state.place,
            clips: Rc::clone(&state.clips),
            what: What::Fill(area(page.rect), background(&canvas.style)),
        };
        let shape = area(page.rect).to_path(0.1);
        let place = area(root.map_or(page.rect, |root| root.rect));
        // Each page has all of it, but what is only there once is on the first one.
        let goes_on = canvas
            .look
            .slice
            .as_ref()
            .is_some_and(|slice| slice.above > 0.0);
        let is_there = |what: &What| match what {
            What::Tiles(_, _, [_, down], ..) | What::BgPicture(_, _, [_, down], ..) => {
                !goes_on || down.is_some()
            }
            _ => true,
        };
        let images = tiles_indexed(&canvas.style, place, &shape, bg_images)
            .filter(|(_, what)| is_there(what))
            .map(|(at, what)| {
                (
                    at,
                    Op {
                        place: state.place,
                        clips: Rc::clone(&state.clips),
                        what,
                    },
                )
            })
            .collect();
        push_background(&canvas.style, Some(color), images, &mut all);
    }
    let mut collect = Collect {
        canvas: canvas.map(std::ptr::from_ref),
        page: page_area,
        bg_images,
    };
    collect.context(page, state, &mut all);
    // The colors of the page are only mixed with its own background, and not with the paper.
    if has_blend(&all) {
        all = vec![Op {
            place: Affine::IDENTITY,
            clips: Rc::default(),
            what: What::Together(1.0, all),
        }];
    }
    all
}

/// Whether something is mixed with what is behind these.
fn has_blend(ops: &[Op]) -> bool {
    ops.iter().any(|op| match &op.what {
        What::Blend(..) => true,
        What::Together(_, inner) | What::Filtered(_, _, _, inner) => has_blend(inner),
        What::Masked { body, .. } | What::Reflected { body, .. } => has_blend(body),
        _ => false,
    })
}

fn as_block(piece: &Piece) -> Option<&Fragment> {
    match piece {
        Piece::Block(fragment) => Some(fragment),
        _ => None,
    }
}

/// The gradients and images behind an element from the back to the front, with the layer that each one is.
/// The first one of each is in `place`.
fn tiles_indexed<'a, 'b>(
    style: &'b Style,
    place: Area,
    shape: &'b BezPath,
    bg_images: &'b BgMap,
) -> impl Iterator<Item = (usize, What<'a>)> + 'b {
    let images = style.background_image.iter().enumerate().rev();
    images.filter_map(move |(at, image)| {
        // They start again if there are more images.
        let size = style
            .background_size
            .iter()
            .cycle()
            .nth(at)
            .copied()
            .unwrap_or_default();
        let natural = match image {
            BgImage::Gradient(_) => None,
            BgImage::Url { link, base } => {
                let &(idx, (w, h), ratio_only) =
                    bg_images.get(&(base.to_string(), link.to_string()))?;
                Some((idx, w, h, ratio_only))
            }
        };
        let (width, height) = resolve_bg_size(
            size,
            place,
            natural.map(|(_, w, h, ratio_only)| (w, h, ratio_only)),
        );
        if width <= 0.0 || height <= 0.0 {
            return None;
        }
        let position = style.background_position.iter().cycle().nth(at);
        let [x, y] = position.copied().unwrap_or([px(0.0); 2]);
        let repeat = style.background_repeat.iter().cycle().nth(at);
        let [along, down] = repeat.copied().unwrap_or([Repeat::Again; 2]);
        let (x, width, step_x) = repeated(along, x, width, place.width());
        let (y, height, step_y) = repeated(down, y, height, place.height());
        let (x, y) = (place.x0 + x, place.y0 + y);
        let tile = Area::new(x, y, x + width, y + height);
        match image {
            BgImage::Gradient(image) => {
                let to_stops = |stops: Vec<(f64, Color)>| -> Vec<ColorStop> {
                    stops
                        .into_iter()
                        .map(|(at, color)| (at as f32, paint(style.rgba(color))).into())
                        .collect()
                };
                let (mut gradient, xform) = match image.kind {
                    GradientKind::Linear(_) => {
                        let ([from, to], stops) = image.along((width, height));
                        let stops = to_stops(stops);
                        (
                            Gradient::new_linear((x + from.0, y + from.1), (x + to.0, y + to.1))
                                .with_stops(&*stops),
                            Affine::IDENTITY,
                        )
                    }
                    GradientKind::Radial { .. } => {
                        let ((cx, cy), (rx, ry), from, to, stops) = image.radial((width, height));
                        let (center_x, center_y) = (x + cx, y + cy);
                        let g = if image.repeat {
                            let stops = to_stops(stops);
                            Gradient::new_two_point_radial(
                                (center_x, center_y),
                                from.max(0.0) as f32,
                                (center_x, center_y),
                                to.max(0.001) as f32,
                            )
                            .with_stops(&*stops)
                        } else {
                            let stops = to_stops(stops);
                            Gradient::new_radial((center_x, center_y), to.max(0.001) as f32)
                                .with_stops(&*stops)
                        };
                        let xform = if (ry - rx).abs() > 1e-4 {
                            Affine::translate((center_x, center_y))
                                * Affine::scale_non_uniform(1.0, ry / rx)
                                * Affine::translate((-center_x, -center_y))
                        } else {
                            Affine::IDENTITY
                        };
                        (g, xform)
                    }
                    GradientKind::Conic { .. } => {
                        let ((cx, cy), (start, end), stops) = image.conic((width, height));
                        let (center_x, center_y) = (x + cx, y + cy);
                        let stops = to_stops(stops);
                        // Sweep from 0 and rotate via paint_transform so `vello_cpu` does not
                        // clamp angles crossing the 0/2π seam.
                        let g =
                            Gradient::new_sweep((center_x, center_y), 0.0, (end - start) as f32)
                                .with_stops(&*stops);
                        let xform = Affine::translate((center_x, center_y))
                            * Affine::rotate(start)
                            * Affine::translate((-center_x, -center_y));
                        (g, xform)
                    }
                };
                if image.repeat {
                    gradient = gradient.with_extend(Extend::Repeat);
                }
                Some((
                    at,
                    What::Tiles(shape.clone(), tile, [step_x, step_y], gradient, xform),
                ))
            }
            BgImage::Url { .. } => {
                let (idx, _, _, _) = natural?;
                Some((
                    at,
                    What::BgPicture(shape.clone(), tile, [step_x, step_y], idx, None),
                ))
            }
        }
    })
}

fn tiles<'a, 'b>(
    style: &'b Style,
    place: Area,
    shape: &'b BezPath,
    bg_images: &'b BgMap,
) -> impl Iterator<Item = What<'a>> + 'b {
    tiles_indexed(style, place, shape, bg_images).map(|(_, what)| what)
}

fn resolve_bg_size(
    size: BgSize,
    place: Area,
    natural: Option<(f64, f64, Option<f64>)>,
) -> (f64, f64) {
    let (pw, ph) = (place.width(), place.height());
    let Some((nw, nh, ratio_only)) = natural else {
        return match size {
            BgSize::Lengths([w, h]) => (w.map_or(pw, |w| w.of(pw)), h.map_or(ph, |h| h.of(ph))),
            BgSize::Auto | BgSize::Contain | BgSize::Cover => (pw, ph),
        };
    };
    if let Some(ratio) = ratio_only
        && ratio > 0.0
    {
        // CSS Images 3 §5.3: with only an intrinsic ratio and no intrinsic dimensions, `auto`
        // resolves via contain-fitting the ratio against the default object size (`place`).
        let contain = || {
            if ph > 0.0 && pw / ph > ratio {
                (ph * ratio, ph)
            } else {
                (pw, pw / ratio)
            }
        };
        let cover = || {
            if ph > 0.0 && pw / ph > ratio {
                (pw, pw / ratio)
            } else {
                (ph * ratio, ph)
            }
        };
        return match size {
            BgSize::Auto | BgSize::Contain => contain(),
            BgSize::Cover => cover(),
            BgSize::Lengths([w, h]) => match (w, h) {
                (Some(w), Some(h)) => (w.of(pw), h.of(ph)),
                (Some(w), None) => {
                    let w = w.of(pw);
                    (w, w / ratio)
                }
                (None, Some(h)) => {
                    let h = h.of(ph);
                    (h * ratio, h)
                }
                (None, None) => contain(),
            },
        };
    }
    if nw <= 0.0 || nh <= 0.0 {
        return (0.0, 0.0);
    }
    match size {
        BgSize::Auto => (nw, nh),
        BgSize::Contain => {
            let scale = (pw / nw).min(ph / nh);
            (nw * scale, nh * scale)
        }
        BgSize::Cover => {
            let scale = (pw / nw).max(ph / nh);
            (nw * scale, nh * scale)
        }
        BgSize::Lengths([w, h]) => match (w, h) {
            (Some(w), Some(h)) => (w.of(pw), h.of(ph)),
            (Some(w), None) => {
                let w = w.of(pw);
                (w, w * nh / nw)
            }
            (None, Some(h)) => {
                let h = h.of(ph);
                (h * nw / nh, h)
            }
            (None, None) => (nw, nh),
        },
    }
}

fn bg_box(
    kind: BgBox,
    whole: Area,
    border: [f64; 4],
    round: [(f64, f64); 4],
    style: &Style,
) -> (Area, [(f64, f64); 4]) {
    let [bt, br, bb, bl] = border;
    let [pt, pr, pb, pl] = style.padding((whole.width() - bl - br).max(0.0));
    let [t, r, b, l] = match kind {
        BgBox::Border | BgBox::Text | BgBox::NoClip => [0.0; 4],
        BgBox::Padding => [bt, br, bb, bl],
        BgBox::Content => [bt + pt, br + pr, bb + pb, bl + pl],
    };
    let area = Area::new(
        whole.x0 + l,
        whole.y0 + t,
        (whole.x1 - r).max(whole.x0 + l),
        (whole.y1 - b).max(whole.y0 + t),
    );
    let less = [(l, t), (r, t), (r, b), (l, b)];
    let corners = std::array::from_fn(|at| {
        (
            (round[at].0 - less[at].0).max(0.0),
            (round[at].1 - less[at].1).max(0.0),
        )
    });
    (area, corners)
}

/// Where the first image is along a side, how long it is there, and how far the next one is from it.
fn repeated(repeat: Repeat, place: Length, side: f64, whole: f64) -> (f64, f64, Option<f64>) {
    let at = |side: f64| place.of(whole - side);
    match repeat {
        Repeat::Once => (at(side), side, None),
        Repeat::Again => (at(side), side, Some(side)),
        Repeat::Round => {
            let side = whole / (whole / side).round().max(1.0);
            (at(side), side, Some(side))
        }
        Repeat::Space => match (whole / side + 1e-6).floor() {
            count if count < 2.0 => (at(side), side, None),
            // The first and the last one are at the edges.
            count => (0.0, side, Some((whole - side) / (count - 1.0))),
        },
    }
}

fn background(style: &Style) -> [u8; 4] {
    style.rgba(style.background_color)
}

struct Positioned<'a> {
    z: i32,
    ops: Vec<Op<'a>>,
}

struct Collect<'b> {
    /// The box whose background is already drawn.
    canvas: Option<*const Fragment>,
    page: Area,
    bg_images: &'b BgMap,
}

impl Collect<'_> {
    /// A box that keeps all that is in it together. `state` is where the box around it is.
    fn context<'a>(&mut self, fragment: &'a Fragment, state: State, out: &mut Vec<Op<'a>>) {
        let style = &fragment.style;
        let mut state = enter(fragment, state);
        // What a filter makes of it goes further than what is in it, so all of that is cut off after it.
        let outer = match style.filter.is_empty() {
            true => Rc::default(),
            false => std::mem::take(&mut state.clips),
        };
        let mut group = Group::default();
        let mut own = Vec::new();
        if style.display == crate::style::Display::Cell {
            self.look_back(fragment, &state, &mut own);
        } else {
            self.look(fragment, &state, &mut own);
        }
        let mut positioned = Vec::new();
        self.inside(fragment, &state, &mut group, &mut positioned);
        // It keeps the order of the document for those with the same number.
        positioned.sort_by_key(|one| one.z);
        let front = positioned.partition_point(|one| one.z < 0);
        let above = positioned.split_off(front);

        let mut all = own;
        all.extend(positioned.into_iter().flat_map(|one| one.ops));
        all.extend(group.join());
        all.extend(above.into_iter().flat_map(|one| one.ops));
        if style.display == crate::style::Display::Cell {
            self.look_border(fragment, &state, &mut all);
        }
        let all = self.wrap_context(fragment, style, &state, outer, all);
        out.extend(all);
    }

    /// Wraps what is in a box in the effects that make it one picture.
    #[inline(never)]
    fn wrap_context<'a>(
        &self,
        fragment: &'a Fragment,
        style: &'a Style,
        state: &State,
        outer: Clips,
        mut all: Vec<Op<'a>>,
    ) -> Vec<Op<'a>> {
        let op = |clips, what| Op {
            place: Affine::IDENTITY,
            clips,
            what,
        };
        if !style.filter.is_empty() {
            // Its shadows go to where they are on the page as it is seen.
            let place = match style.is_vertical() {
                true => state.place * off_page(fragment.rect, style),
                false => state.place,
            };
            all = vec![Op {
                place,
                clips: Rc::default(),
                what: What::Filtered(
                    Rc::clone(&style.filter),
                    style,
                    (fragment.rect.width, fragment.rect.height),
                    all,
                ),
            }];
        }
        let layers = mask_layers(fragment, style, state, self.page, self.bg_images);
        if !layers.is_empty() {
            all = vec![Op {
                place: Affine::IDENTITY,
                clips: Rc::default(),
                what: What::Masked {
                    layers,
                    composites: Rc::clone(&style.mask_composite),
                    body: all,
                },
            }];
        }
        let border_layers = mask_border_ops(fragment, style, state, self.bg_images);
        if style.mask_box_image.is_some() {
            all = vec![Op {
                place: Affine::IDENTITY,
                clips: Rc::default(),
                what: What::Masked {
                    layers: vec![MaskLayer {
                        mode: MaskMode::Alpha,
                        ops: border_layers,
                    }],
                    composites: Rc::default(),
                    body: all,
                },
            }];
        }
        if let Some(reflect) = &style.box_reflect {
            let (width, height) = (fragment.rect.width, fragment.rect.height);
            let mask_ops = reflect
                .mask
                .as_ref()
                .map(|mask| {
                    reflect_mask_ops(mask, reflect, width, height, style, state, self.bg_images)
                })
                .unwrap_or_default();
            all = vec![Op {
                place: state.place,
                clips: Rc::default(),
                what: What::Reflected {
                    reflect: reflect.clone(),
                    width,
                    height,
                    mask_ops,
                    body: all,
                },
            }];
        }
        let clip = clip_path(fragment);
        // The page itself is one with what is behind it.
        let is_alone = fragment.node.is_some() && has_blend(&all);
        if clip.is_some() || style.opacity < 1.0 || is_alone {
            let clips = clip.map(|clip| (state.place, clip)).into_iter().collect();
            all = vec![op(Rc::new(clips), What::Together(style.opacity, all))];
        }
        if style.mix_blend_mode != BlendMode::Normal {
            all = vec![op(outer, What::Blend(style.mix_blend_mode, all))];
        } else if !outer.is_empty() {
            all = vec![op(outer, What::Together(1.0, all))];
        }
        all
    }

    /// The background and borders of a box.
    fn look<'a>(&self, fragment: &'a Fragment, state: &State, out: &mut Vec<Op<'a>>) {
        self.look_back(fragment, state, out);
        self.look_border(fragment, state, out);
    }

    fn look_back<'a>(&self, fragment: &'a Fragment, state: &State, out: &mut Vec<Op<'a>>) {
        if fragment.style.visibility != Visibility::Visible {
            return;
        }
        let less = fragment
            .look
            .legend
            .as_ref()
            .map_or((0.0, 0.0), |legend| legend.less);
        let rect = Rect {
            x: 0.0,
            y: less.0,
            width: fragment.rect.width,
            height: fragment.rect.height - less.0 - less.1,
        };
        let is_drawn = self.canvas == Some(std::ptr::from_ref(fragment));
        let border = fragment.style.border();
        let uncut = match &fragment.look.slice {
            Some(slice) => {
                let mut whole = area(rect);
                whole.y0 -= slice.above;
                whole.y1 = whole.y0 + slice.height;
                (
                    whole,
                    [slice.border.0, border[1], slice.border.1, border[3]],
                )
            }
            None => (area(rect), border),
        };
        let state = if fragment.style.background_clip == BgBox::Text && !is_drawn {
            let mut path = BezPath::new();
            text_clip_path(fragment, Affine::IDENTITY, &mut path);
            if !path.elements().is_empty() {
                let mut clips = (*state.clips).clone();
                clips.push((state.place, Clip::Path(path, Fill::NonZero)));
                let clipped = State {
                    place: state.place,
                    clips: Rc::new(clips),
                };
                look_inner(
                    &fragment.style,
                    rect,
                    border,
                    true,
                    false,
                    uncut,
                    &clipped,
                    self.bg_images,
                    out,
                );
            }
            state
        } else {
            state
        };
        let fill = !is_drawn && fragment.style.background_clip != BgBox::Text;
        look_inner(
            &fragment.style,
            rect,
            border,
            fill,
            true,
            uncut,
            state,
            self.bg_images,
            out,
        );
    }

    fn look_border<'a>(&self, fragment: &'a Fragment, state: &State, out: &mut Vec<Op<'a>>) {
        if fragment.style.visibility != Visibility::Visible {
            return;
        }
        let less = fragment
            .look
            .legend
            .as_ref()
            .map_or((0.0, 0.0), |legend| legend.less);
        let rect = Rect {
            x: 0.0,
            y: less.0,
            width: fragment.rect.width,
            height: fragment.rect.height - less.0 - less.1,
        };
        let border = fragment.style.border();
        let uncut = match &fragment.look.slice {
            Some(slice) => {
                let mut whole = area(rect);
                whole.y0 -= slice.above;
                whole.y1 = whole.y0 + slice.height;
                (
                    whole,
                    [slice.border.0, border[1], slice.border.1, border[3]],
                )
            }
            None => (area(rect), border),
        };
        let mut state = state.clone();
        if let Some(legend) = &fragment.look.legend {
            let mut path = area(rect).to_path(0.1);
            path.extend(area(legend.gap).to_path(0.1));
            let mut clips = (*state.clips).clone();
            clips.push((state.place, Clip::Path(path, Fill::EvenOdd)));
            state.clips = Rc::new(clips);
        }
        if !border_image(
            &fragment.style,
            rect,
            uncut,
            &state,
            self.bg_images,
            false,
            out,
        ) {
            borders(&fragment.style, rect, border, &state, out);
        }
    }

    fn inside<'a>(
        &mut self,
        fragment: &'a Fragment,
        state: &State,
        group: &mut Group<'a>,
        positioned: &mut Vec<Positioned<'a>>,
    ) {
        let mut state = state.clone();
        let has_image = fragment
            .pieces
            .iter()
            .any(|piece| matches!(piece, Piece::Picture(_) | Piece::Svg(..) | Piece::Math(..)));
        let round_clip = fragment.style.is_round() && (fragment.style.clips() || has_image);
        if fragment.style.clips() || round_clip {
            let [bt, br, bb, bl] = fragment.style.border();
            let [pt, pr, pb, pl] = if has_image && !fragment.style.clips() {
                fragment.style.padding(fragment.rect.width)
            } else {
                [0.0; 4]
            };
            let (top, right, bottom, left) = (bt + pt, br + pr, bb + pb, bl + pl);
            let (width, height) = (fragment.rect.width, fragment.rect.height);
            let inside = Area::new(
                left,
                top,
                (width - right).max(left),
                (height - bottom).max(top),
            );
            let clip = if round_clip {
                let round = fragment.style.corners((width, height));
                let less = [(left, top), (right, top), (right, bottom), (left, bottom)];
                let corners = std::array::from_fn(|at| {
                    (
                        (round[at].0 - less[at].0).max(0.0),
                        (round[at].1 - less[at].1).max(0.0),
                    )
                });
                Clip::Path(rounded(inside, corners), Fill::NonZero)
            } else {
                Clip::Rect(inside)
            };
            let mut clips = (*state.clips).clone();
            clips.push((state.place, clip));
            state.clips = Rc::new(clips);
        }
        let is_shown = fragment.style.visibility == Visibility::Visible;
        let op = |what| Op {
            place: state.place,
            clips: Rc::clone(&state.clips),
            what,
        };
        for piece in &fragment.pieces {
            match piece {
                Piece::Block(child) | Piece::Atom(child) => {
                    let style = &child.style;
                    // What is in `flex` or `grid` is painted like a box in a line.
                    let is_atom =
                        matches!(piece, Piece::Atom(_)) || fragment.style.display.has_boxes();
                    let is_float = child.is_float();
                    let keeps = style.has_transform()
                        || style.has_effects()
                        || style.isolated
                        || (style.is_positioned() && style.z_index.is_some());
                    if keeps {
                        let mut ops = Vec::new();
                        self.context(child, state.clone(), &mut ops);
                        let z = style.z_index.filter(|_| style.is_positioned());
                        let z = z.unwrap_or(0);
                        positioned.push(Positioned { z, ops });
                    } else if style.is_positioned() || is_atom || is_float {
                        // Its place is before those of what is in it.
                        let at = positioned.len();
                        if style.is_positioned() {
                            positioned.push(Positioned {
                                z: 0,
                                ops: Vec::new(),
                            });
                        }
                        let state = enter(child, state.clone());
                        let mut ops = Vec::new();
                        if style.display == crate::style::Display::Cell {
                            self.look_back(child, &state, &mut ops);
                        } else {
                            self.look(child, &state, &mut ops);
                        }
                        let mut own = Group::default();
                        self.inside(child, &state, &mut own, positioned);
                        ops.extend(own.join());
                        if style.display == crate::style::Display::Cell {
                            self.look_border(child, &state, &mut ops);
                        }
                        match style.is_positioned() {
                            true => positioned[at].ops = ops,
                            false if is_float => group.floats.extend(ops),
                            false => group.front.extend(ops),
                        }
                    } else {
                        let state = enter(child, state.clone());
                        if style.display == crate::style::Display::Cell {
                            self.look_back(child, &state, &mut group.back);
                            self.inside(child, &state, group, positioned);
                            self.look_border(child, &state, &mut group.front);
                        } else {
                            self.look(child, &state, &mut group.back);
                            self.inside(child, &state, group, positioned);
                        }
                    }
                }
                Piece::Inline(style, rect, border, bg_offset) => {
                    if style.visibility == Visibility::Visible {
                        let mut whole = area(*rect);
                        whole.x0 -= bg_offset;
                        look_sliced(
                            style,
                            *rect,
                            *border,
                            true,
                            (whole, *border),
                            &state,
                            self.bg_images,
                            &mut group.front,
                        );
                    }
                }
                Piece::Edge(style, rect, border) => {
                    if style.visibility == Visibility::Visible {
                        look(
                            style,
                            *rect,
                            *border,
                            true,
                            &state,
                            self.bg_images,
                            &mut group.front,
                        );
                    }
                }
                Piece::Text(text) => group.front.push(op(What::Text(text))),
                Piece::Picture(picture) if is_shown => {
                    group.front.push(op(What::Picture(picture)));
                }
                Piece::Svg(drawing, rect, clip) if is_shown => {
                    group
                        .front
                        .push(op(What::Svg(drawing, area(*rect), area(*clip))));
                }
                Piece::Math(math, rect) if is_shown => {
                    let color = fragment.style.rgba(fragment.style.color);
                    group.front.push(op(What::Math(math, *rect, color)));
                }
                Piece::Dot(style, kind, rect) if is_shown => {
                    let color = style.rgba(style.color);
                    let whole = area(*rect);
                    let round = Ellipse::from_rect(whole).to_path(0.01);
                    group.front.push(op(match kind {
                        ListStyle::Circle => What::Ring(round, color),
                        ListStyle::Square => What::Fill(whole, color),
                        _ => What::Shape(round, color),
                    }));
                }
                Piece::Turned(rect, child) => {
                    let place = match child.style.is_vertical() {
                        true => onto_page(*rect, &child.style),
                        false => off_page(*rect, &fragment.style),
                    };
                    let state = State {
                        place: state.place * place,
                        ..state.clone()
                    };
                    self.context(child, state, &mut group.front);
                }
                Piece::Rotated(rect, child) => {
                    let place = Affine::new([
                        -1.0,
                        0.0,
                        0.0,
                        -1.0,
                        2.0 * rect.x + rect.width,
                        2.0 * rect.y + rect.height,
                    ]);
                    let state = State {
                        place: state.place * place,
                        ..state.clone()
                    };
                    self.context(child, state, &mut group.front);
                }
                Piece::Triangle(style, rect, open) if is_shown => {
                    let color = style.rgba(style.color);
                    let mut path = BezPath::new();
                    let points = match open {
                        true => [(0.0, 0.07), (0.5, 0.93), (1.0, 0.07)],
                        false if style.is_rtl() => [(1.0, 0.0), (0.14, 0.5), (1.0, 1.0)],
                        false => [(0.0, 0.0), (0.86, 0.5), (0.0, 1.0)],
                    };
                    let [a, b, c] =
                        points.map(|(x, y)| (rect.x + x * rect.width, rect.y + y * rect.height));
                    path.move_to(a);
                    path.line_to(b);
                    path.line_to(c);
                    path.close_path();
                    group.front.push(op(What::Shape(path, color)));
                }
                Piece::Check(rect, color) if is_shown => {
                    let points = [
                        (0.17, 0.52),
                        (0.40, 0.75),
                        (0.82, 0.24),
                        (0.89, 0.31),
                        (0.42, 0.86),
                        (0.10, 0.57),
                    ];
                    let mut path = BezPath::new();
                    for (at, (x, y)) in points.iter().enumerate() {
                        let point = Point::new(rect.x + x * rect.width, rect.y + y * rect.height);
                        if at == 0 {
                            path.move_to(point);
                        } else {
                            path.line_to(point);
                        }
                    }
                    path.close_path();
                    group.front.push(op(What::Shape(path, *color)));
                }
                Piece::Picture(_)
                | Piece::Svg(..)
                | Piece::Math(..)
                | Piece::Dot(..)
                | Piece::Check(..)
                | Piece::Triangle(..)
                | Piece::Line(..) => {}
            }
        }
    }
}

/// Goes into the coordinates of a box.
fn enter(fragment: &Fragment, state: State) -> State {
    let Rect {
        x,
        y,
        width,
        height,
    } = fragment.rect;
    let mut place = state.place * Affine::translate((x, y));
    if fragment.style.has_transform() {
        // The book says it for the page as it is seen.
        let is_vertical = fragment.style.is_vertical();
        let whole = Rect {
            x: 0.0,
            y: 0.0,
            ..fragment.rect
        };
        let own = off_page(whole, &fragment.style);
        let (width, height) = match is_vertical {
            true => (height, width),
            false => (width, height),
        };
        if is_vertical {
            place *= own;
        }
        let [left, top] = fragment.style.transform_origin;
        let origin = Point::new(left.of(width), top.of(height)).to_vec2();
        place *= Affine::translate(origin);
        place *= Affine::new(fragment.style.transformed((width, height)));
        place *= Affine::translate(-origin);
        if is_vertical {
            place *= own.inverse();
        }
    }
    State { place, ..state }
}

pub(crate) fn shape_path(
    from: &[crate::style::Length; 2],
    commands: &[ShapeCommand],
    width: f64,
    height: f64,
) -> BezPath {
    let point = |p: &[crate::style::Length; 2]| [p[0].of(width), p[1].of(height)];
    let current = point(from);
    let mut d = format!("M {} {}", current[0], current[1]);
    let (mut cur, mut start) = (current, current);
    enum Last {
        None,
        Quad([f64; 2]),
        Cubic([f64; 2]),
    }
    let mut last = Last::None;
    let control = |control: &crate::style::ShapeControl, start: [f64; 2], end: [f64; 2]| {
        let p = point(&control.point);
        let base = match control.base {
            ShapeBase::Origin => [0.0, 0.0],
            ShapeBase::Start => start,
            ShapeBase::End => end,
        };
        [p[0] + base[0], p[1] + base[1]]
    };
    for command in commands {
        match command {
            ShapeCommand::Move { relative, point: p } => {
                let target = point(p);
                let target = if *relative {
                    [cur[0] + target[0], cur[1] + target[1]]
                } else {
                    target
                };
                let _ = write!(d, " M {} {}", target[0], target[1]);
                cur = target;
                start = target;
                last = Last::None;
            }
            ShapeCommand::Line { relative, point: p } => {
                let target = point(p);
                let target = if *relative {
                    [cur[0] + target[0], cur[1] + target[1]]
                } else {
                    target
                };
                let _ = write!(d, " L {} {}", target[0], target[1]);
                cur = target;
                last = Last::None;
            }
            ShapeCommand::Hline { relative, value } => {
                let x = if *relative {
                    cur[0] + value.of(width)
                } else {
                    value.of(width)
                };
                let _ = write!(d, " L {} {}", x, cur[1]);
                cur[0] = x;
                last = Last::None;
            }
            ShapeCommand::Vline { relative, value } => {
                let y = if *relative {
                    cur[1] + value.of(height)
                } else {
                    value.of(height)
                };
                let _ = write!(d, " L {} {}", cur[0], y);
                cur[1] = y;
                last = Last::None;
            }
            ShapeCommand::Curve {
                relative,
                end,
                first,
                second,
            } => {
                let end = point(end);
                let end = if *relative {
                    [cur[0] + end[0], cur[1] + end[1]]
                } else {
                    end
                };
                let first = control(first, cur, end);
                if let Some(second) = second {
                    let second = control(second, cur, end);
                    let _ = write!(
                        d,
                        " C {} {} {} {} {} {}",
                        first[0], first[1], second[0], second[1], end[0], end[1]
                    );
                    last = Last::Cubic(second);
                } else {
                    let _ = write!(d, " Q {} {} {} {}", first[0], first[1], end[0], end[1]);
                    last = Last::Quad(first);
                }
                cur = end;
            }
            ShapeCommand::Smooth {
                relative,
                end,
                control: given,
            } => {
                let end = point(end);
                let end = if *relative {
                    [cur[0] + end[0], cur[1] + end[1]]
                } else {
                    end
                };
                match last {
                    Last::Quad(previous) => {
                        let reflected = if let Some(given) = given {
                            control(given, cur, end)
                        } else {
                            [2.0 * cur[0] - previous[0], 2.0 * cur[1] - previous[1]]
                        };
                        let _ = write!(
                            d,
                            " Q {} {} {} {}",
                            reflected[0], reflected[1], end[0], end[1]
                        );
                        last = Last::Quad(reflected);
                    }
                    Last::Cubic(previous) => {
                        let first = [2.0 * cur[0] - previous[0], 2.0 * cur[1] - previous[1]];
                        let second = given.as_ref().map_or(end, |given| control(given, cur, end));
                        let _ = write!(
                            d,
                            " C {} {} {} {} {} {}",
                            first[0], first[1], second[0], second[1], end[0], end[1]
                        );
                        last = Last::Cubic(second);
                    }
                    Last::None => {
                        let _ = write!(d, " L {} {}", end[0], end[1]);
                        last = Last::None;
                    }
                }
                cur = end;
            }
            ShapeCommand::Arc {
                relative,
                end,
                radii,
                two_radii,
                rotation,
                large,
                sweep,
            } => {
                let end = point(end);
                let end = if *relative {
                    [cur[0] + end[0], cur[1] + end[1]]
                } else {
                    end
                };
                let (rx, ry) = if *two_radii {
                    (radii[0].of(width).abs(), radii[1].of(height).abs())
                } else {
                    let direction =
                        (width * width + height * height).sqrt() / std::f64::consts::SQRT_2;
                    let radius = radii[0].of(direction).abs();
                    (radius, radius)
                };
                let _ = write!(
                    d,
                    " A {} {} {} {} {} {} {}",
                    rx,
                    ry,
                    rotation,
                    u8::from(*large),
                    u8::from(*sweep),
                    end[0],
                    end[1]
                );
                cur = end;
                last = Last::None;
            }
            ShapeCommand::Close => {
                d.push_str(" Z");
                cur = start;
                last = Last::None;
            }
        }
    }
    BezPath::from_svg(&d)
        .ok()
        .filter(BezPath::is_finite)
        .unwrap_or_default()
}

/// What `clip-path` leaves of a box, in its coordinates.
fn clip_path(fragment: &Fragment) -> Option<Clip> {
    let style = &fragment.style;
    let ClipPath { shape, area: kind } = style.clip_path.as_ref()?;
    let own = area(Rect {
        x: 0.0,
        y: 0.0,
        ..fragment.rect
    });
    let round = style.corners((own.width(), own.height()));
    let (inside, corners) = bg_box(*kind, own, style.border(), round, style);
    // The book says it for the page as it is seen.
    let turn = match style.is_vertical() {
        true => off_page(
            Rect {
                x: 0.0,
                y: 0.0,
                ..fragment.rect
            },
            style,
        ),
        false => Affine::IDENTITY,
    };
    let seen = turn.inverse().transform_rect_bbox(inside);
    let (x, y, width, height) = (seen.x0, seen.y0, seen.width(), seen.height());
    let round_path = |radius: (f64, f64), center: (f64, f64)| {
        // An ellipse without a size would be no path, and that would not clip.
        let radius = (radius.0.max(1e-6), radius.1.max(1e-6));
        Ellipse::new((x + center.0, y + center.1), radius, 0.0).to_path(0.01)
    };
    let (mut path, rule) = match shape {
        BasicShape::None => return Some(Clip::Path(rounded(inside, corners), Fill::NonZero)),
        BasicShape::Circle { radius, center } => {
            let (cx, cy) = (center[0].of(width), center[1].of(height));
            let whole = width.hypot(height) / std::f64::consts::SQRT_2;
            let radius = radius.of(&[cx, width - cx, cy, height - cy], whole);
            (round_path((radius, radius), (cx, cy)), Fill::NonZero)
        }
        BasicShape::Ellipse { radius, center } => {
            let (cx, cy) = (center[0].of(width), center[1].of(height));
            let across = radius[0].of(&[cx, width - cx], width);
            let down = radius[1].of(&[cy, height - cy], height);
            (round_path((across, down), (cx, cy)), Fill::NonZero)
        }
        BasicShape::Inset([top, right, bottom, left], corners) => {
            let (x0, y0) = (left.of(width), top.of(height));
            let x1 = (width - right.of(width)).max(x0);
            let y1 = (height - bottom.of(height)).max(y0);
            let corners = (**corners).map(|[across, down]| (across.of(width), down.of(height)));
            let corners = fitting(corners, (x1 - x0, y1 - y0));
            let inside = Area::new(x + x0, y + y0, x + x1, y + y1);
            (rounded(inside, corners), Fill::NonZero)
        }
        BasicShape::Polygon(is_even_odd, points) => {
            let mut path = BezPath::new();
            for (at, [across, down]) in points.iter().enumerate() {
                let point = (x + across.of(width), y + down.of(height));
                match at {
                    0 => path.move_to(point),
                    _ => path.line_to(point),
                }
            }
            path.close_path();
            (path, rule_of(*is_even_odd))
        }
        BasicShape::Path(is_even_odd, path) => (
            Affine::translate((x, y)) * path.clone(),
            rule_of(*is_even_odd),
        ),
        BasicShape::PathIn(is_even_odd, path) => (
            Affine::new([width, 0.0, 0.0, height, x, y]) * path.clone(),
            rule_of(*is_even_odd),
        ),
        BasicShape::Shape {
            even_odd,
            from,
            commands,
        } => {
            let mut path = shape_path(from, commands, width, height);
            path.apply_affine(Affine::translate((x, y)));
            (path, rule_of(*even_odd))
        }
        BasicShape::Reference { .. } => return None,
    };
    path.apply_affine(turn);
    Some(Clip::Path(path, rule))
}

fn mask_combine(one: u8, other: u8, mode: MaskComposite) -> u8 {
    let (a, b) = (f64::from(one) / 255.0, f64::from(other) / 255.0);
    let value = match mode {
        MaskComposite::Add => a + b - a * b,
        MaskComposite::Subtract => a * (1.0 - b),
        MaskComposite::Intersect => a * b,
        MaskComposite::Exclude => a + b - 2.0 * a * b,
    };
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn rule_of(is_even_odd: bool) -> Fill {
    match is_even_odd {
        true => Fill::EvenOdd,
        false => Fill::NonZero,
    }
}

fn text_clip_path(fragment: &Fragment, place: Affine, out: &mut BezPath) {
    for piece in &fragment.pieces {
        match piece {
            Piece::Text(text) if text.style.visibility == Visibility::Visible => {
                let mut path = BezPath::new();
                for glyph in &text.glyphs {
                    let mut shape = if let Some(bitmap) = glyph.bitmap {
                        let mut shape =
                            Area::new(0.0, 0.0, bitmap.width, bitmap.height).to_path(0.0);
                        let image_place = match text.stand {
                            Stand::Along => {
                                Affine::translate((glyph.x + bitmap.x, glyph.y + bitmap.y))
                            }
                            Stand::Upright(times) => Affine::new([
                                0.0,
                                -times,
                                1.0,
                                0.0,
                                glyph.x + bitmap.y,
                                glyph.y - times * bitmap.x,
                            ]),
                        };
                        shape.apply_affine(image_place);
                        shape
                    } else if text.face.is_color(glyph.id)
                        && let Some([x, y, width, height]) = text.face.color_bounds(glyph.id)
                    {
                        let mut shape = Area::new(
                            f64::from(x),
                            f64::from(y - height),
                            f64::from(x + width),
                            f64::from(y),
                        )
                        .to_path(0.0);
                        shape.apply_affine(text.face.glyph_place(
                            text.size,
                            (glyph.x, glyph.y),
                            text.stand,
                        ));
                        shape
                    } else {
                        let mut shape = BezPath::new();
                        text.face.outline(
                            glyph.id,
                            text.size,
                            (glyph.x, glyph.y),
                            text.stand,
                            &mut shape,
                        );
                        shape
                    };
                    if place != Affine::IDENTITY {
                        shape.apply_affine(place);
                    }
                    path.extend(shape);
                }
                out.extend(path);
            }
            Piece::Block(child) | Piece::Atom(child) => {
                let next = place * Affine::translate((child.rect.x, child.rect.y));
                text_clip_path(child, next, out);
            }
            _ => {}
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn look<'a>(
    style: &Style,
    rect: Rect,
    border: [f64; 4],
    fill: bool,
    state: &State,
    bg_images: &BgMap,
    out: &mut Vec<Op<'a>>,
) {
    look_inner(
        style,
        rect,
        border,
        fill,
        true,
        (area(rect), border),
        state,
        bg_images,
        out,
    );
    let uncut = (area(rect), border);
    if !border_image(style, rect, uncut, state, bg_images, false, out) {
        borders(style, rect, border, state, out);
    }
}

#[allow(clippy::too_many_arguments)]
fn look_sliced<'a>(
    style: &Style,
    rect: Rect,
    border: [f64; 4],
    fill: bool,
    uncut: (Area, [f64; 4]),
    state: &State,
    bg_images: &BgMap,
    out: &mut Vec<Op<'a>>,
) {
    look_inner(
        style, rect, border, fill, true, uncut, state, bg_images, out,
    );
    let uncut = (area(rect), border);
    if !border_image(style, rect, uncut, state, bg_images, false, out) {
        borders(style, rect, border, state, out);
    }
}

fn background_blend(style: &Style, at: usize) -> BlendMode {
    // The list starts with the layer nearest the background color, which is the last image.
    let count = style.background_image.len();
    let rank = count.saturating_sub(1 + at);
    style
        .background_blend_mode
        .iter()
        .cycle()
        .nth(rank)
        .copied()
        .unwrap_or(BlendMode::Normal)
}

/// The background color and images of a box, blended among themselves if it says how.
fn push_background<'a>(
    style: &Style,
    color: Option<Op<'a>>,
    images: Vec<(usize, Op<'a>)>,
    out: &mut Vec<Op<'a>>,
) {
    let any = images
        .iter()
        .any(|(at, _)| background_blend(style, *at) != BlendMode::Normal);
    let mut all = Vec::new();
    if let Some(color) = color {
        all.push(color);
    }
    for (at, op) in images {
        let mode = background_blend(style, at);
        if mode == BlendMode::Normal {
            all.push(op);
        } else {
            all.push(Op {
                place: Affine::IDENTITY,
                clips: Rc::default(),
                what: What::Blend(mode, vec![op]),
            });
        }
    }
    if any {
        out.push(Op {
            place: Affine::IDENTITY,
            clips: Rc::default(),
            what: What::Together(1.0, all),
        });
    } else {
        out.extend(all);
    }
}

fn mask_mode(style: &Style, at: usize) -> MaskMode {
    style
        .mask_mode
        .iter()
        .cycle()
        .nth(at)
        .copied()
        .unwrap_or(MaskMode::MatchSource)
}

fn mask_border_ops<'a>(
    fragment: &'a Fragment,
    style: &Style,
    state: &State,
    bg_images: &BgMap,
) -> Vec<Op<'a>> {
    let Some(source) = style.mask_box_image.as_deref() else {
        return Vec::new();
    };
    let less = fragment
        .look
        .legend
        .as_ref()
        .map_or((0.0, 0.0), |legend| legend.less);
    let rect = Rect {
        x: 0.0,
        y: less.0,
        width: fragment.rect.width,
        height: fragment.rect.height - less.0 - less.1,
    };
    let border = style.border();
    let uncut = match &fragment.look.slice {
        Some(slice) => {
            let mut whole = area(rect);
            whole.y0 -= slice.above;
            whole.y1 = whole.y0 + slice.height;
            (
                whole,
                [slice.border.0, border[1], slice.border.1, border[3]],
            )
        }
        None => (area(rect), border),
    };
    let mut fake = Style::clone(style);
    fake.border_image = Some(Box::new(source.clone()));
    fake.border_image_slice = style.mask_box_image_slice.clone();
    fake.border_image_width = Some(Box::new(
        style
            .mask_box_image_width
            .as_deref()
            .copied()
            .unwrap_or([ImageSide::Auto; 4]),
    ));
    fake.border_image_outset = style.mask_box_image_outset.clone();
    fake.border_image_repeat = style.mask_box_image_repeat;
    let mut ops = Vec::new();
    border_image(&fake, rect, uncut, state, bg_images, true, &mut ops);
    ops
}

fn mask_layers<'a>(
    fragment: &Fragment,
    style: &Style,
    state: &State,
    page: Area,
    bg_images: &BgMap,
) -> Vec<MaskLayer<'a>> {
    if style.mask_image.is_empty() {
        return Vec::new();
    }
    let (width, height) = (fragment.rect.width, fragment.rect.height);
    let whole = Area::new(0.0, 0.0, width, height);
    let border = style.border();
    let round = style.corners((width, height));
    let (origin_area, _) = bg_box(style.mask_origin, whole, border, round, style);
    let (clip_area, clip_round) = if style.mask_clip == BgBox::NoClip {
        (
            state.place.inverse().transform_rect_bbox(page),
            [(0.0, 0.0); 4],
        )
    } else {
        bg_box(style.mask_clip, whole, border, round, style)
    };
    let shape = rounded(clip_area, clip_round);
    let mut fake = Style::clone(style);
    fake.background_image = Rc::clone(&style.mask_image);
    fake.background_size = Rc::clone(&style.mask_size);
    fake.background_position = Rc::clone(&style.mask_position);
    fake.background_repeat = Rc::clone(&style.mask_repeat);
    let mut found: Vec<(usize, MaskMode, Op<'a>)> = Vec::new();
    if style.is_vertical() {
        let whole_rect = Rect {
            x: 0.0,
            y: 0.0,
            width,
            height,
        };
        let own = off_page(whole_rect, style);
        let inv = own.inverse();
        let to_phys = |a: Area| {
            let p0 = inv * Point::new(a.x0, a.y0);
            let p1 = inv * Point::new(a.x1, a.y1);
            Area::new(
                p0.x.min(p1.x),
                p0.y.min(p1.y),
                p0.x.max(p1.x),
                p0.y.max(p1.y),
            )
        };
        let phys_origin = to_phys(origin_area);
        let mut phys_shape = shape;
        phys_shape.apply_affine(inv);
        let place = state.place * own;
        for (at, what) in tiles_indexed(&fake, phys_origin, &phys_shape, bg_images) {
            found.push((
                at,
                mask_mode(style, at),
                Op {
                    place,
                    clips: Rc::clone(&state.clips),
                    what,
                },
            ));
        }
    } else {
        for (at, what) in tiles_indexed(&fake, origin_area, &shape, bg_images) {
            found.push((
                at,
                mask_mode(style, at),
                Op {
                    place: state.place,
                    clips: Rc::clone(&state.clips),
                    what,
                },
            ));
        }
    }
    found.sort_by_key(|(at, ..)| *at);
    found
        .into_iter()
        .map(|(_, mode, op)| MaskLayer {
            mode,
            ops: vec![op],
        })
        .collect()
}

fn reflection_transform(reflect: &BoxReflect, width: f64, height: f64) -> Affine {
    let offset = reflect.offset.value;
    match reflect.side {
        ReflectSide::Below => Affine::new([1.0, 0.0, 0.0, -1.0, 0.0, 2.0 * height + offset]),
        ReflectSide::Above => Affine::new([1.0, 0.0, 0.0, -1.0, 0.0, -offset]),
        ReflectSide::Right => Affine::new([-1.0, 0.0, 0.0, 1.0, 2.0 * width + offset, 0.0]),
        ReflectSide::Left => Affine::new([-1.0, 0.0, 0.0, 1.0, -offset, 0.0]),
    }
}

fn reflect_mask_ops<'a>(
    mask: &BgImage,
    reflect: &BoxReflect,
    width: f64,
    height: f64,
    style: &Style,
    state: &State,
    bg_images: &BgMap,
) -> Vec<Op<'a>> {
    let box_area = Area::new(0.0, 0.0, width, height);
    let shape = box_area.to_path(0.1);
    let mut fake = Style::clone(style);
    fake.background_image = Rc::new(vec![mask.clone()]);
    fake.background_size = Rc::default();
    fake.background_position = Rc::default();
    fake.background_repeat = Rc::default();
    let place = state.place * reflection_transform(reflect, width, height);
    tiles_indexed(&fake, box_area, &shape, bg_images)
        .map(|(_, what)| Op {
            place,
            clips: Rc::clone(&state.clips),
            what,
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn look_inner<'a>(
    style: &Style,
    rect: Rect,
    border: [f64; 4],
    fill: bool,
    draw_chrome: bool,
    uncut: (Area, [f64; 4]),
    state: &State,
    bg_images: &BgMap,
    out: &mut Vec<Op<'a>>,
) {
    let mut add = |what| {
        out.push(Op {
            place: state.place,
            clips: Rc::clone(&state.clips),
            what,
        });
    };
    let whole = area(rect);
    let color = background(style);
    let round = style.corners((rect.width, rect.height));
    let is_round = style.is_round();
    if fill && draw_chrome {
        let is_vertical = style.is_vertical();
        let box_offset = |x: f64, y: f64| -> (f64, f64) {
            if is_vertical {
                match style.writing_mode {
                    WritingMode::SidewaysLeft => (-y, x),
                    _ => (y, -x),
                }
            } else {
                (x, y)
            }
        };
        for shadow in style.box_shadow.iter().rev().filter(|s| !s.inset) {
            let spread = shadow.spread.value.clamp(-512.0, 512.0);
            let (ox, oy) = box_offset(shadow.x.value, shadow.y.value);
            let shifted = Area::new(
                whole.x0 + ox - spread,
                whole.y0 + oy - spread,
                whole.x1 + ox + spread,
                whole.y1 + oy + spread,
            );
            let s_round = round.map(|(rx, ry)| {
                if rx <= 0.0 && ry <= 0.0 {
                    (0.0, 0.0)
                } else {
                    ((rx + spread).max(0.0), (ry + spread).max(0.0))
                }
            });
            add(What::BoxShadow {
                outer: shifted,
                outer_round: s_round,
                inner: whole,
                inner_round: round,
                blur: shadow.blur.value,
                color: style.rgba(shadow.color),
                inset: false,
            });
        }
    }
    drop(add);
    let bg_color = (fill && color[3] > 0).then(|| {
        let (clip_area, clip_round) = bg_box(style.background_clip, whole, border, round, style);
        let what = match is_round {
            true => What::Shape(rounded(clip_area, clip_round), color),
            false => What::Fill(clip_area, color),
        };
        Op {
            place: state.place,
            clips: Rc::clone(&state.clips),
            what,
        }
    });
    let mut bg_layers: Vec<(usize, Op<'a>)> = Vec::new();
    if fill && !style.background_image.is_empty() {
        let (mut origin_area, _) = bg_box(style.background_origin, uncut.0, uncut.1, round, style);
        let (clip_area, clip_round) = bg_box(style.background_clip, whole, border, round, style);
        if style.background_fixed {
            let page_origin = state.place.inverse() * Point::ZERO;
            origin_area = Area::new(
                page_origin.x,
                page_origin.y,
                page_origin.x + origin_area.width().max(rect.width),
                page_origin.y + origin_area.height().max(rect.height),
            );
        }
        let shape = rounded(clip_area, clip_round);
        if style.is_vertical() {
            let whole_rect = Rect {
                x: 0.0,
                y: 0.0,
                width: rect.width,
                height: rect.height,
            };
            let own = off_page(whole_rect, style);
            let inv = own.inverse();
            let to_phys = |a: Area| {
                let p0 = inv * Point::new(a.x0, a.y0);
                let p1 = inv * Point::new(a.x1, a.y1);
                Area::new(
                    p0.x.min(p1.x),
                    p0.y.min(p1.y),
                    p0.x.max(p1.x),
                    p0.y.max(p1.y),
                )
            };
            let phys_origin = to_phys(origin_area);
            let mut phys_shape = shape.clone();
            phys_shape.apply_affine(inv);
            let place = state.place * own;
            for (at, what) in tiles_indexed(style, phys_origin, &phys_shape, bg_images) {
                bg_layers.push((
                    at,
                    Op {
                        place,
                        clips: Rc::clone(&state.clips),
                        what,
                    },
                ));
            }
        } else {
            for (at, what) in tiles_indexed(style, origin_area, &shape, bg_images) {
                bg_layers.push((
                    at,
                    Op {
                        place: state.place,
                        clips: Rc::clone(&state.clips),
                        what,
                    },
                ));
            }
        }
    }
    push_background(style, bg_color, bg_layers, out);
    let mut add = |what| {
        out.push(Op {
            place: state.place,
            clips: Rc::clone(&state.clips),
            what,
        });
    };
    if fill && draw_chrome {
        let (padding_area, padding_round) = bg_box(BgBox::Padding, whole, border, round, style);
        for shadow in style.box_shadow.iter().rev().filter(|s| s.inset) {
            let spread = shadow.spread.value.clamp(-512.0, 512.0);
            let (ox, oy) = (shadow.x.value, shadow.y.value);
            let inner = Area::new(
                padding_area.x0 + ox + spread,
                padding_area.y0 + oy + spread,
                padding_area.x1 + ox - spread,
                padding_area.y1 + oy - spread,
            );
            let i_round =
                padding_round.map(|(rx, ry)| ((rx - spread).max(0.0), (ry - spread).max(0.0)));
            add(What::BoxShadow {
                outer: padding_area,
                outer_round: padding_round,
                inner,
                inner_round: i_round,
                blur: shadow.blur.value,
                color: style.rgba(shadow.color),
                inset: true,
            });
        }
    }
    if draw_chrome
        && !matches!(style.outline_style, BorderStyle::None | BorderStyle::Hidden)
        && style.outline_width.value > 0.0
    {
        let width = style.outline_width.value.floor().max(1.0);
        let offset = style.outline_offset.value;
        let grow = |amount: f64| {
            let area = Area::new(
                whole.x0 - amount,
                whole.y0 - amount,
                whole.x1 + amount,
                whole.y1 + amount,
            );
            let corners = round.map(|(rx, ry)| {
                if rx > 0.0 && ry > 0.0 {
                    ((rx + amount).max(0.0), (ry + amount).max(0.0))
                } else {
                    (0.0, 0.0)
                }
            });
            (area, corners)
        };
        let color = style.rgba(style.outline_color);
        let path = match style.outline_style {
            line @ (BorderStyle::Inset
            | BorderStyle::Outset
            | BorderStyle::Groove
            | BorderStyle::Ridge) => {
                let (area, corners) = grow(offset + width);
                let [top_left, top_right, bottom_right, bottom_left] =
                    corners.map(|(x, y)| [px(x), px(y)]);
                let color = Color::Rgba(color);
                let own = Style {
                    border_top_style: line,
                    border_right_style: line,
                    border_bottom_style: line,
                    border_left_style: line,
                    border_top_color: color,
                    border_right_color: color,
                    border_bottom_color: color,
                    border_left_color: color,
                    top_left,
                    top_right,
                    bottom_right,
                    bottom_left,
                    ..Style::default()
                };
                let rect = Rect {
                    x: area.x0,
                    y: area.y0,
                    width: area.width(),
                    height: area.height(),
                };
                return borders(&own, rect, [width; 4], state, out);
            }
            style @ (BorderStyle::Dashed | BorderStyle::Dotted) => {
                let (area, corners) = grow(offset + width / 2.0);
                dashed(&rounded(area, corners), width, style)
            }
            BorderStyle::Double if width >= 3.0 => {
                let line = ((width + 1.0) / 3.0).floor();
                let (o1, c1) = grow(offset + width);
                let (i1, ci1) = grow(offset + width - line);
                let (o2, c2) = grow(offset + line);
                let (i2, ci2) = grow(offset);
                let mut path = rounded(o1, c1);
                path.extend(rounded(i1, ci1).reverse_subpaths());
                path.extend(rounded(o2, c2));
                path.extend(rounded(i2, ci2).reverse_subpaths());
                path
            }
            _ if style.outline_auto => {
                // Chrome draws `outline: auto` as a 2px rounded focus ring straddling the box edge.
                let r = 3.0;
                let (outer, _) = grow(offset + width - 1.0);
                let (inner, _) = grow(offset - 1.0);
                let oc = [(r, r); 4];
                let ir = (r - width).max(0.0);
                let ic = [(ir, ir); 4];
                let mut path = rounded(outer, oc);
                path.extend(rounded(inner, ic).reverse_subpaths());
                path
            }
            _ => {
                let (outer, oc) = grow(offset + width);
                let (inner, ic) = grow(offset);
                let mut path = rounded(outer, oc);
                path.extend(rounded(inner, ic).reverse_subpaths());
                path
            }
        };
        add(What::Shape(path, color));
    }
}

/// The image that a box has in place of its borders. It is `false` if there is none.
fn border_image<'a>(
    style: &Style,
    rect: Rect,
    (whole, border): (Area, [f64; 4]),
    state: &State,
    bg_images: &BgMap,
    auto_from_slice: bool,
    out: &mut Vec<Op<'a>>,
) -> bool {
    let Some(source) = style.border_image.as_deref() else {
        return false;
    };
    // A part of a box that is on more than one page has a part of the image, but that can go out of its sides.
    let shown = area(rect);
    let far = |is_cut: bool, edge: f64, outside: f64| if is_cut { edge } else { outside };
    let shown = Area::new(
        far(whole.x0 < shown.x0, shown.x0, -1e6),
        far(whole.y0 < shown.y0, shown.y0, -1e6),
        far(whole.x1 > shown.x1, shown.x1, 1e6),
        far(whole.y1 > shown.y1, shown.y1, 1e6),
    );
    // The sides are those of the page, also in vertical text.
    let [top, right, bottom, left] = border;
    let (whole, shown, border, place) = match style.is_vertical() {
        false => (whole, shown, border, state.place),
        true => {
            let own = off_page(rect, style);
            let back = own.inverse();
            let border = match style.goes_up() {
                true => [right, bottom, left, top],
                false => [left, top, right, bottom],
            };
            let turned = |area| back.transform_rect_bbox(area);
            (turned(whole), turned(shown), border, state.place * own)
        }
    };
    let side = |side: ImageSide, border: f64, natural: f64, whole: f64| match side {
        ImageSide::Auto => natural,
        ImageSide::Times(times) => times * border,
        ImageSide::Length(length) => length.of(whole),
    };
    let outset = style.border_image_outset.as_deref();
    let outset = outset.map_or([0.0; 4], |outset| {
        std::array::from_fn(|at| side(outset[at], border[at], 0.0, 0.0))
    });
    let whole = Area::new(
        whole.x0 - outset[3],
        whole.y0 - outset[0],
        whole.x1 + outset[1],
        whole.y1 + outset[2],
    );

    let picture = match source {
        BgImage::Gradient(_) => None,
        BgImage::Url { link, base } => {
            let Some(&found) = bg_images.get(&(base.to_string(), link.to_string())) else {
                return false;
            };
            Some(found)
        }
    };
    let (width, height) = resolve_bg_size(
        BgSize::Auto,
        whole,
        picture.map(|(_, (width, height), ratio)| (width, height, ratio)),
    );
    if width <= 0.0 || height <= 0.0 {
        return false;
    }
    let along = |at: usize| if at % 2 == 0 { height } else { width };
    let cuts = style
        .border_image_slice
        .as_deref()
        .copied()
        .unwrap_or_default();
    let sides = style.border_image_width.as_deref();
    let sides = sides.copied().unwrap_or([ImageSide::Times(1.0); 4]);
    let slice: [f64; 4] = std::array::from_fn(|at| {
        let slice = cuts.sides[at].of(along(at));
        slice.min(along(at))
    });
    let mut wide: [f64; 4] = std::array::from_fn(|at| {
        let natural = if picture.is_some() || auto_from_slice {
            slice[at]
        } else {
            border[at]
        };
        let whole = if at % 2 == 0 {
            whole.height()
        } else {
            whole.width()
        };
        side(sides[at], border[at], natural, whole)
    });
    // All of them get smaller if two of them do not fit next to each other.
    let fits = (whole.width() / (wide[1] + wide[3])).min(whole.height() / (wide[0] + wide[2]));
    if fits < 1.0 {
        wide = wide.map(|side| side * fits);
    }

    let from = (
        [0.0, slice[3], width - slice[1], width],
        [0.0, slice[0], height - slice[2], height],
    );
    let onto = (
        [whole.x0, whole.x0 + wide[3], whole.x1 - wide[1], whole.x1],
        [whole.y0, whole.y0 + wide[0], whole.y1 - wide[2], whole.y1],
    );
    // How much larger the sides are than in the image, which the middle also gets.
    let times = |at: usize| (slice[at] > 0.0 && wide[at] > 0.0).then(|| wide[at] / slice[at]);
    let middle = |one: usize, other: usize| times(one).or(times(other)).unwrap_or(1.0);
    let (across, down) = (
        [times(0), Some(middle(0, 2)), times(2)],
        [times(3), Some(middle(3, 1)), times(1)],
    );
    for row in 0..3 {
        for column in 0..3 {
            if (row, column) == (1, 1) && !cuts.fill {
                continue;
            }
            let part = |(x, y): ([f64; 4], [f64; 4])| {
                Area::new(x[column], y[row], x[column + 1], y[row + 1])
            };
            let (from, onto) = (part(from), part(onto));
            let is_there = |area: Area| area.x1 > area.x0 && area.y1 > area.y0;
            if !is_there(from) || !is_there(onto) {
                continue;
            }
            let [repeat_x, repeat_y] = style.border_image_repeat;
            let x = spread(
                repeat_x,
                column == 1,
                from.width(),
                across[row],
                onto.width(),
            );
            let y = spread(
                repeat_y,
                row == 1,
                from.height(),
                down[column],
                onto.height(),
            );
            let (Some((x, side_x, step_x)), Some((y, side_y, step_y))) = (x, y) else {
                continue;
            };
            // From the pixels of the image to where the first one is.
            let (scale_x, scale_y) = (side_x / from.width(), side_y / from.height());
            let own = Affine::translate((onto.x0 + x, onto.y0 + y))
                * Affine::scale_non_uniform(scale_x, scale_y)
                * Affine::translate((-from.x0, -from.y0));
            let seen = onto.intersect(shown);
            if !is_there(seen) {
                continue;
            }
            let shape = own.inverse().transform_rect_bbox(seen).to_path(0.1);
            let steps = [
                step_x.map(|step| step / scale_x),
                step_y.map(|step| step / scale_y),
            ];
            let what = match picture {
                Some((at, ..)) => {
                    let share = Area::new(
                        from.x0 / width,
                        from.y0 / height,
                        from.x1 / width,
                        from.y1 / height,
                    );
                    Some(What::BgPicture(shape, from, steps, at, Some(share)))
                }
                None => {
                    let one = Style {
                        background_image: Rc::new(vec![source.clone()]),
                        color: style.color,
                        ..Style::default()
                    };
                    let whole = Area::new(0.0, 0.0, width, height);
                    let found = tiles(&one, whole, &shape, bg_images).next();
                    found.map(|what| match what {
                        What::Tiles(shape, _, _, gradient, by) => {
                            What::Tiles(shape, from, steps, gradient, by)
                        }
                        other => other,
                    })
                }
            };
            out.extend(what.map(|what| Op {
                place: place * own,
                clips: Rc::clone(&state.clips),
                what,
            }));
        }
    }
    true
}

/// Where the first of the same parts of a side starts, how long one is, and how far the next one is from that.
/// `times` is how much larger one gets to be as wide as the side.
fn spread(
    repeat: Repeat,
    is_middle: bool,
    from: f64,
    times: Option<f64>,
    whole: f64,
) -> Option<(f64, f64, Option<f64>)> {
    let side = from * times.unwrap_or(1.0);
    match repeat {
        _ if !is_middle => Some((0.0, whole, None)),
        Repeat::Once => Some((0.0, whole, None)),
        Repeat::Again => Some(((whole - side) / 2.0, side, Some(side))),
        Repeat::Round => {
            let side = whole / (whole / side).round().max(1.0);
            Some((0.0, side, Some(side)))
        }
        Repeat::Space => {
            let count = (whole / side + 1e-6).floor();
            let gap = (whole - side * count) / (count + 1.0);
            (count > 0.0).then_some((gap, side, Some(side + gap)))
        }
    }
}

/// The borders of a box.
fn border_paths(
    rect: Rect,
    border: [f64; 4],
    colors: [[u8; 4]; 4],
    styles: [BorderStyle; 4],
    round: [(f64, f64); 4],
    writing_mode: WritingMode,
) -> Vec<(BezPath, [u8; 4])> {
    if border == [0.0; 4] {
        return Vec::new();
    }
    let mut out = Vec::new();
    let whole = area(rect);
    let is_round = round.iter().any(|&(x, y)| x > 0.0 && y > 0.0);
    // What is left of a box without a part of its borders, from its outside.
    let inset = |part: f64| {
        let [top, right, bottom, left] = border.map(|side| side * part);
        let area = Area::new(
            whole.x0 + left,
            whole.y0 + top,
            whole.x1 - right,
            whole.y1 - bottom,
        );
        let less = [(left, top), (right, top), (right, bottom), (left, bottom)];
        let mut corners = round;
        for (corner, less) in corners.iter_mut().zip(less) {
            *corner = ((corner.0 - less.0).max(0.0), (corner.1 - less.1).max(0.0));
        }
        (area, corners)
    };
    let there: Vec<usize> = (0..4).filter(|&side| border[side] > 0.0).collect();
    let (color, look) = (colors[there[0]], styles[there[0]]);
    let all_same = there.iter().all(|&side| colors[side] == color);
    let is_even = border == [border[0]; 4];
    let same_look = there.iter().all(|&side| styles[side] == look);
    let is_flat = |style| {
        !matches!(
            style,
            BorderStyle::Inset | BorderStyle::Outset | BorderStyle::Groove | BorderStyle::Ridge
        )
    };
    let one_look =
        all_same && same_look && is_flat(look) && (is_even || look == BorderStyle::Solid);
    let is_line = |style| matches!(style, BorderStyle::Dashed | BorderStyle::Dotted);
    if is_round && one_look {
        let ring = |from: f64, to: f64| {
            let (outside, inside) = (inset(from), inset(to));
            let mut path = rounded(outside.0, outside.1);
            path.extend(rounded(inside.0, inside.1).reverse_subpaths());
            path
        };
        let path = match look {
            style if is_line(style) => {
                let (area, corners) = inset(0.5);
                dashed(&rounded(area, corners), border[0], style)
            }
            BorderStyle::Double if border[0] >= 3.0 => {
                let line = ((border[0] + 1.0) / 3.0).floor() / border[0];
                let mut path = ring(0.0, line);
                path.extend(ring(1.0 - line, 1.0));
                path
            }
            _ => ring(0.0, 1.0),
        };
        out.push((path, color));
        return out;
    }

    // The corners of a box from the top left one, each cut in two where the borders next to it meet.
    let halves = |part: f64| -> [[CubicBez; 2]; 4] {
        let (area, sizes) = inset(part);
        let (outside, inside) = (inset(0.0).0, inset(1.0).0);
        std::array::from_fn(|at| {
            let curve = corner(area, sizes[at], at);
            let (from, to) = (point(outside, at), point(inside, at));
            // On which side of the line through both corners of the borders it is.
            let line = to - from;
            let side = |t: f64| line.cross(curve.eval(t) - from);
            let (mut low, mut high) = (0.0, 1.0);
            let first = side(0.0);
            for _ in 0..24 {
                let middle = (low + high) / 2.0;
                match side(middle) * first > 0.0 {
                    true => low = middle,
                    false => high = middle,
                }
            }
            [curve.subsegment(0.0..low), curve.subsegment(low..1.0)]
        })
    };
    // The outline of a side, with its half of both corners.
    let along = |halves: &[[CubicBez; 2]; 4], side: usize| {
        let (first, last) = (halves[side][1], halves[(side + 1) % 4][0]);
        let mut path = BezPath::new();
        path.move_to(first.p0);
        path.curve_to(first.p1, first.p2, first.p3);
        path.line_to(last.p0);
        path.curve_to(last.p1, last.p2, last.p3);
        path
    };
    let mut path = BezPath::new();
    for side in 0..4 {
        if border[side] <= 0.0 {
            continue;
        }
        let next = (side + 1) % 4;
        let band = |from: f64, to: f64| {
            let mut path = along(&halves(from), side);
            let back = along(&halves(to), side).reverse_subpaths();
            for (at, one) in back.iter().enumerate() {
                match one {
                    PathEl::MoveTo(start) if at == 0 => path.line_to(start),
                    other => path.push(other),
                }
            }
            path.close_path();
            path
        };
        // The light is at the top left of the page as it is seen.
        let seen = match writing_mode {
            WritingMode::Horizontal => side,
            WritingMode::SidewaysLeft => (side + 3) % 4,
            _ => next,
        };
        let is_dark = |inset: bool| (seen == 0 || seen == 3) == inset;
        let shade = |inset: bool| shaded(colors[side], is_dark(inset));
        match styles[side] {
            style if is_line(style) => {
                let mut line = along(&halves(0.5), side);
                // Without a border next to it, it still ends inside of the box.
                if !is_round && styles[side] == BorderStyle::Dotted && border[side] > 3.0 {
                    let middle = inset(0.5).0;
                    let (mut start, mut end) = (point(middle, side), point(middle, next));
                    let by = (end - start).normalize() * (border[side] / 2.0);
                    if border[(side + 3) % 4] == 0.0 {
                        start += by;
                    }
                    if border[next] == 0.0 {
                        end -= by;
                    }
                    line = BezPath::new();
                    line.move_to(start);
                    line.line_to(end);
                }
                path.extend(dashed(&line, border[side], style));
            }
            BorderStyle::Double if border[side] >= 3.0 => {
                let line = ((border[side] + 1.0) / 3.0).floor() / border[side];
                path.extend(band(0.0, line));
                path.extend(band(1.0 - line, 1.0));
            }
            style @ (BorderStyle::Inset | BorderStyle::Outset) => {
                out.push((band(0.0, 1.0), shade(style == BorderStyle::Inset)));
            }
            // One that is thinner has no room for both halves.
            style @ (BorderStyle::Groove | BorderStyle::Ridge) if border[side] >= 2.0 => {
                let is_groove = style == BorderStyle::Groove;
                let half = (border[side] / 2.0).ceil() / border[side];
                out.push((band(0.0, half), shade(is_groove)));
                out.push((band(half, 1.0), shade(!is_groove)));
            }
            _ => path.extend(band(0.0, 1.0)),
        }
        // As one shape, the sides have no line where they meet.
        if !all_same {
            let path = std::mem::take(&mut path);
            out.push((path, colors[side]));
        }
    }
    if all_same && color[3] > 0 {
        out.push((path, color));
    }
    out
}

/// Draws the borders of a box, using the same path construction as HTML boxes.
fn borders<'a>(style: &Style, rect: Rect, border: [f64; 4], state: &State, out: &mut Vec<Op<'a>>) {
    let paths = border_paths(
        rect,
        border,
        style.border_colors(),
        style.border_styles(),
        style.corners((rect.width, rect.height)),
        style.writing_mode,
    );
    for (path, color) in paths {
        out.push(Op {
            place: state.place,
            clips: Rc::clone(&state.clips),
            what: What::Shape(path, color),
        });
    }
}

/// The color of a side of a border that looks as if it had a height. The rules are what Chromium 159 does
/// with 34 colors.
fn shaded([r, g, b, a]: [u8; 4], is_dark: bool) -> [u8; 4] {
    let times = |color: [u8; 3], by: fn(f64) -> f64| {
        let most = f64::from(color.into_iter().max().unwrap_or_default()) / 255.0;
        color.map(|one| (f64::from(one) * by(most) / most).round() as u8)
    };
    let lighter = |color: [u8; 3]| match color {
        [0, 0, 0] => [84; 3],
        _ => times(color, |most| (most + 0.33).min(1.0)),
    };
    let part = |one: u8| match f64::from(one) / 255.0 {
        one if one <= 0.04045 => one / 12.92,
        one => ((one + 0.055) / 1.055).powf(2.4),
    };
    let light = 0.2126 * part(r) + 0.7152 * part(g) + 0.0722 * part(b);
    let color = [r, g, b];
    let [r, g, b] = match (is_dark, light) {
        // Nothing is darker than one of these, so both sides get lighter.
        (true, ..0.0145) => lighter(color),
        (false, ..0.0145) => lighter(lighter(color)),
        (true, _) => times(color, |most| (most - 0.33).max(0.0)),
        (false, ..0.8) => lighter(color),
        (false, _) => color,
    };
    [r, g, b, a]
}

/// A corner of a box, from the top left one on.
fn point(area: Area, at: usize) -> Point {
    match at {
        0 => Point::new(area.x0, area.y0),
        1 => Point::new(area.x1, area.y0),
        2 => Point::new(area.x1, area.y1),
        _ => Point::new(area.x0, area.y1),
    }
}

/// How far the handles of a curve are away for a quarter of a circle.
const HANDLE: f64 = 0.552_284_75;

/// The curve around a corner of a box, clockwise. One that is not round is only a point.
fn corner(area: Area, (wide, high): (f64, f64), at: usize) -> CubicBez {
    let corner = point(area, at);
    // From the corner to where the curve starts and ends.
    let (start, end) = match at {
        0 => ((0.0, high), (wide, 0.0)),
        1 => ((-wide, 0.0), (0.0, high)),
        2 => ((0.0, -high), (-wide, 0.0)),
        _ => ((wide, 0.0), (0.0, -high)),
    };
    let (start, end) = (Vec2::from(start), Vec2::from(end));
    CubicBez::new(
        corner + start,
        corner + start * (1.0 - HANDLE),
        corner + end * (1.0 - HANDLE),
        corner + end,
    )
}

/// A box with round corners, from the top left one on.
fn rounded(area: Area, sizes: [(f64, f64); 4]) -> BezPath {
    let mut path = BezPath::new();
    for (at, size) in sizes.into_iter().enumerate() {
        let curve = corner(area, size, at);
        match at {
            0 => path.move_to(curve.p0),
            _ => path.line_to(curve.p0),
        }
        path.curve_to(curve.p1, curve.p2, curve.p3);
    }
    path.close_path();
    path
}

/// The outline of dashes or dots along a line.
fn dashed(line: &BezPath, width: f64, style: BorderStyle) -> BezPath {
    let length = line.perimeter(0.1);
    // Only large dots can be seen to be round.
    let round = style == BorderStyle::Dotted && width > 3.0;
    let (dash, gap) = match style {
        BorderStyle::Dotted if round => (0.0, width * 2.0),
        BorderStyle::Dotted => (width, width),
        _ if width >= 3.0 => (width * 2.0, width),
        _ => (width * 3.0, width * 2.0),
    };
    // The gaps are made to fit, so that it ends with a whole dash. A little less, or the last dot could
    // be just after the end.
    let count = ((length - dash) / (dash + gap)).round().max(1.0);
    let gap = ((length - dash) / count - dash - 1e-6).max(0.1);
    let cap = if round { Cap::Round } else { Cap::Butt };
    let stroke = Stroke::new(width).with_caps(cap);
    let stroke_of = stroke.with_dashes(0.0, [dash, gap]);
    kurbo::stroke(line.iter(), &stroke_of, &StrokeOpts::default(), 0.05)
}

/// The images of a page by their number, and what resizes them.
#[derive(Clone, Copy)]
struct Book<'a> {
    images: &'a [Loaded],
    library: &'a dyn Images,
    files: &'a Files<'a>,
    bg_images: &'a BgMap,
}

/// The memory of pages that are done.
pub type Spare = Mutex<Vec<Vec<u8>>>;

/// As many are kept as there could be threads that draw. The others have nothing to draw in anyway.
const MOST_SPARE: usize = 8;

pub fn reuse(spare: &Spare, data: Vec<u8>) {
    let mut spare = spare.lock().unwrap_or_else(PoisonError::into_inner);
    if spare.len() < MOST_SPARE {
        spare.push(data);
    }
}

fn render(
    ops: &[Op],
    book: Book,
    (size, spare): ((u32, u32), &Spare),
    view: Affine,
    white: bool,
) -> Result<Pixels, PaintError> {
    // `MAX_SIDE` fits.
    let (width, height) = (size.0 as u16, size.1 as u16);
    let mut context = RenderContext::new(width, height);
    if white {
        context.set_paint(paint([255; 4]));
        let whole = Area::new(0.0, 0.0, f64::from(width), f64::from(height));
        context.fill_rect(&whole);
    }
    render_ops(&mut context, ops, book, view)?;
    context.flush();
    let ready = spare.lock().unwrap_or_else(PoisonError::into_inner).pop();
    let needs = usize::from(width) * usize::from(height) * 4;
    // `vello_cpu` writes all pixels, and needs a capacity that it can take four bytes at a time from.
    // One that is much larger would never be free again.
    let fits = |data: &Vec<u8>| {
        (needs..=needs * 2).contains(&data.capacity()) && data.capacity().is_multiple_of(4)
    };
    let mut pixmap = match ready.filter(fits) {
        Some(mut data) => {
            data.resize(needs, 0);
            let kind = PixelMetadata {
                may_have_transparency: true,
                alpha_type: ImageAlphaType::AlphaPremultiplied,
            };
            Pixmap::from_parts(data, width, height, kind)
        }
        None => Pixmap::new(width, height),
    };
    context.render(&mut pixmap, &mut Resources::default());
    let data = pixmap.take_rgba8(match white {
        // Nothing can be seen through, so the two are the same.
        true => ImageAlphaType::AlphaPremultiplied,
        false => ImageAlphaType::Alpha,
    });
    Ok(Pixels { data, size })
}

fn paint([r, g, b, a]: [u8; 4]) -> AlphaColor<Srgb> {
    AlphaColor::from_rgba8(r, g, b, a)
}

fn mix(mode: BlendMode) -> Mix {
    match mode {
        BlendMode::Normal => Mix::Normal,
        BlendMode::Multiply => Mix::Multiply,
        BlendMode::Screen => Mix::Screen,
        BlendMode::Overlay => Mix::Overlay,
        BlendMode::Darken => Mix::Darken,
        BlendMode::Lighten => Mix::Lighten,
        BlendMode::ColorDodge => Mix::ColorDodge,
        BlendMode::ColorBurn => Mix::ColorBurn,
        BlendMode::HardLight => Mix::HardLight,
        BlendMode::SoftLight => Mix::SoftLight,
        BlendMode::Difference => Mix::Difference,
        BlendMode::Exclusion => Mix::Exclusion,
        BlendMode::Hue => Mix::Hue,
        BlendMode::Saturation => Mix::Saturation,
        BlendMode::Color => Mix::Color,
        BlendMode::Luminosity => Mix::Luminosity,
    }
}

/// Snap an axis-aligned fill rectangle to whole device pixels, as box
/// backgrounds are rasterized in browsers. Other transforms keep their shape.
fn snap_fill(area: Area, transform: Affine) -> Option<Area> {
    let [a, b, c, d, _, _] = transform.as_coeffs();
    if b.abs() > 1e-9 || c.abs() > 1e-9 || a <= 0.0 || d <= 0.0 || (a - d).abs() > 1e-9 {
        return None;
    }
    let (p0, p1) = (
        transform * Point::new(area.x0, area.y0),
        transform * Point::new(area.x1, area.y1),
    );
    let (x0, y0, x1, y1) = (p0.x.round(), p0.y.round(), p1.x.round(), p1.y.round());
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let inv = transform.inverse();
    let q0 = inv * Point::new(x0, y0);
    let q1 = inv * Point::new(x1, y1);
    Some(Area::new(q0.x, q0.y, q1.x, q1.y))
}

fn has_color_matrix(op: &FilterOp) -> bool {
    matches!(
        op,
        FilterOp::Brightness(_)
            | FilterOp::Contrast(_)
            | FilterOp::Grayscale(_)
            | FilterOp::HueRotate(_)
            | FilterOp::Invert(_)
            | FilterOp::Saturate(_)
            | FilterOp::Sepia(_)
    )
}

fn filter_matrix(op: &FilterOp) -> Option<[f64; 20]> {
    let identity = [
        1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0,
        1.0, 0.0,
    ];
    let diagonal = |r: f64, g: f64, b: f64| {
        let mut out = [0.0; 20];
        out[0] = r;
        out[6] = g;
        out[12] = b;
        out[18] = 1.0;
        out
    };
    let mix = |first: [f64; 20], second: [f64; 20], amount: f64| {
        let mut out = [0.0; 20];
        for (at, value) in out.iter_mut().enumerate() {
            *value = first[at] * (1.0 - amount) + second[at] * amount;
        }
        out
    };
    match op {
        FilterOp::Brightness(amount) => Some(diagonal(*amount, *amount, *amount)),
        FilterOp::Contrast(amount) => {
            let offset = 0.5 - 0.5 * amount;
            let mut out = diagonal(*amount, *amount, *amount);
            out[4] = offset;
            out[9] = offset;
            out[14] = offset;
            Some(out)
        }
        FilterOp::Grayscale(amount) => {
            let mut gray = [0.0; 20];
            for row in 0..3 {
                gray[row * 5] = 0.2126;
                gray[row * 5 + 1] = 0.7152;
                gray[row * 5 + 2] = 0.0722;
            }
            gray[18] = 1.0;
            Some(mix(identity, gray, *amount))
        }
        FilterOp::Sepia(amount) => {
            let sepia = [
                0.393, 0.769, 0.189, 0.0, 0.0, 0.349, 0.686, 0.168, 0.0, 0.0, 0.272, 0.534, 0.131,
                0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0,
            ];
            Some(mix(identity, sepia, *amount))
        }
        FilterOp::Saturate(amount) => {
            let s = *amount;
            Some([
                0.213 + 0.787 * s,
                0.715 - 0.715 * s,
                0.072 - 0.072 * s,
                0.0,
                0.0,
                0.213 - 0.213 * s,
                0.715 + 0.285 * s,
                0.072 - 0.072 * s,
                0.0,
                0.0,
                0.213 - 0.213 * s,
                0.715 - 0.715 * s,
                0.072 + 0.928 * s,
                0.0,
                0.0,
                0.0,
                0.0,
                0.0,
                1.0,
                0.0,
            ])
        }
        FilterOp::HueRotate(angle) => {
            let (sin, cos) = angle.sin_cos();
            Some([
                0.213 + cos * 0.787 - sin * 0.213,
                0.715 - cos * 0.715 - sin * 0.715,
                0.072 - cos * 0.072 + sin * 0.928,
                0.0,
                0.0,
                0.213 - cos * 0.213 + sin * 0.143,
                0.715 + cos * 0.285 + sin * 0.140,
                0.072 - cos * 0.072 - sin * 0.283,
                0.0,
                0.0,
                0.213 - cos * 0.213 - sin * 0.787,
                0.715 - cos * 0.715 + sin * 0.715,
                0.072 + cos * 0.928 + sin * 0.072,
                0.0,
                0.0,
                0.0,
                0.0,
                0.0,
                1.0,
                0.0,
            ])
        }
        FilterOp::Invert(amount) => {
            let scale = 1.0 - 2.0 * amount;
            let mut out = diagonal(scale, scale, scale);
            out[4] = *amount;
            out[9] = *amount;
            out[14] = *amount;
            Some(out)
        }
        _ => None,
    }
}

fn render_pixmap_layers(
    width: u16,
    height: u16,
    ops: &[Op],
    book: Book,
    view: Affine,
) -> Result<Pixmap, PaintError> {
    let mut context = RenderContext::new(width, height);
    render_ops(&mut context, ops, book, view)?;
    context.flush();
    let mut pixmap = Pixmap::new(width, height);
    context.render(&mut pixmap, &mut Resources::default());
    Ok(pixmap)
}

fn spatial_filter(pixmap: Pixmap, width: u16, height: u16, filter: Filter) -> Pixmap {
    let mut context = RenderContext::new(width, height);
    context.push_filter_layer(filter);
    context.set_paint(Brush {
        image: ImageSource::Pixmap(Arc::new(pixmap)),
        sampler: ImageSampler {
            x_extend: Extend::Pad,
            y_extend: Extend::Pad,
            quality: ImageQuality::Low,
            alpha: 1.0,
        },
    });
    let whole = Area::new(0.0, 0.0, f64::from(width), f64::from(height));
    context.set_transform(Affine::IDENTITY);
    context.fill_rect(&whole);
    context.pop_layer();
    context.flush();
    let mut out = Pixmap::new(width, height);
    context.render(&mut out, &mut Resources::default());
    out
}

fn apply_matrix(pixmap: Pixmap, width: u16, height: u16, matrix: [f64; 20]) -> Pixmap {
    let mut data = pixmap.take_rgba8(ImageAlphaType::Alpha);
    for pixel in data.as_chunks_mut::<4>().0 {
        let [r, g, b, a] = [
            f64::from(pixel[0]) / 255.0,
            f64::from(pixel[1]) / 255.0,
            f64::from(pixel[2]) / 255.0,
            f64::from(pixel[3]) / 255.0,
        ];
        let input = [r, g, b, a];
        for (row, out) in pixel.iter_mut().enumerate() {
            let first = row * 5;
            let value = matrix[first] * input[0]
                + matrix[first + 1] * input[1]
                + matrix[first + 2] * input[2]
                + matrix[first + 3] * input[3]
                + matrix[first + 4];
            *out = (value.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }
    Pixmap::from_parts(
        data,
        width,
        height,
        PixelMetadata::new(ImageAlphaType::Alpha, true),
    )
}

fn apply_opacity(pixmap: Pixmap, width: u16, height: u16, amount: f64) -> Pixmap {
    let mut data = pixmap.take_rgba8(ImageAlphaType::Alpha);
    for pixel in data.as_chunks_mut::<4>().0 {
        pixel[3] = (f64::from(pixel[3]) * amount).round() as u8;
    }
    Pixmap::from_parts(
        data,
        width,
        height,
        PixelMetadata::new(ImageAlphaType::Alpha, true),
    )
}

#[allow(clippy::too_many_arguments)]
fn render_filtered_pixels(
    context: &mut RenderContext,
    ops_list: &[FilterOp],
    style: &Style,
    ops: &[Op],
    size: (f64, f64),
    book: Book,
    view: Affine,
    place: Affine,
) -> Result<(), PaintError> {
    let (width, height) = (context.width(), context.height());
    let mut pixmap = render_pixmap_layers(width, height, ops, book, view)?;
    for op in ops_list {
        pixmap = if let Some(matrix) = filter_matrix(op) {
            apply_matrix(pixmap, width, height, matrix)
        } else {
            match op {
                FilterOp::Opacity(a) => apply_opacity(pixmap, width, height, *a),
                FilterOp::Blur(r) => {
                    let sigma = r.value.max(0.0) as f32;
                    if sigma > 0.0 {
                        spatial_filter(
                            pixmap,
                            width,
                            height,
                            Filter::from_primitive(FilterPrimitive::gaussian_blur(
                                sigma,
                                EdgeMode::None,
                            )),
                        )
                    } else {
                        pixmap
                    }
                }
                FilterOp::DropShadow(s) => {
                    let [r, g, b, a] = style.rgba(s.color);
                    spatial_filter(
                        pixmap,
                        width,
                        height,
                        Filter::from_primitive(FilterPrimitive::DropShadow {
                            dx: s.x.value as f32,
                            dy: s.y.value as f32,
                            std_deviation: (s.blur.value.max(0.0) * 0.5) as f32,
                            color: vello_cpu::color::AlphaColor::from_rgba8(r, g, b, a),
                            edge_mode: EdgeMode::None,
                        }),
                    )
                }
                FilterOp::Svg { defs, id, base } => crate::svg::apply_css_filter(
                    pixmap,
                    defs,
                    id,
                    base,
                    size,
                    place,
                    book.files,
                    book.library,
                )?,
                FilterOp::Url { .. } => {
                    return Err(PaintError::Unsupported {
                        what: "a CSS `filter: url()`".into(),
                        element: "HTML".into(),
                    });
                }
                _ => pixmap,
            }
        };
    }
    context.set_transform(Affine::IDENTITY);
    context.set_paint(Brush {
        image: ImageSource::Pixmap(Arc::new(pixmap)),
        sampler: ImageSampler {
            x_extend: Extend::Pad,
            y_extend: Extend::Pad,
            quality: ImageQuality::Low,
            alpha: 1.0,
        },
    });
    context.set_paint_transform(Affine::IDENTITY);
    context.fill_rect(&Area::new(0.0, 0.0, f64::from(width), f64::from(height)));
    context.reset_paint_transform();
    context.set_transform(place);
    Ok(())
}

fn render_ops(
    context: &mut RenderContext,
    ops: &[Op],
    book: Book,
    view: Affine,
) -> Result<(), PaintError> {
    for op in ops {
        if let What::Blend(mode, _) = &op.what {
            context.push_blend_layer(PenikoBlend::new(mix(*mode), Compose::SrcOver));
        }
        // What is drawn as one is only cut off after that.
        let is_one = matches!(
            op.what,
            What::Together(..)
                | What::Blend(..)
                | What::Filtered(..)
                | What::Masked { .. }
                | What::Reflected { .. }
        );
        for (place, clip) in op.clips.iter() {
            context.set_transform(view * *place);
            let (path, rule) = match clip {
                Clip::Rect(rect) => (Cow::Owned(rect.to_path(0.1)), Fill::NonZero),
                Clip::Path(path, rule) => (Cow::Borrowed(path), *rule),
            };
            context.set_fill_rule(rule);
            match is_one {
                true => context.push_clip_layer(&path),
                false => context.push_clip_path(&path),
            }
            context.set_fill_rule(Fill::NonZero);
        }
        let place = view * op.place;
        context.set_transform(place);
        match &op.what {
            What::Fill(area, color) => {
                context.set_paint(paint(*color));
                let snapped = snap_fill(*area, place).unwrap_or(*area);
                context.fill_rect(&snapped);
            }
            What::Shape(path, color) => {
                context.set_paint(paint(*color));
                context.fill_path(path);
            }
            What::Tiles(shape, tile, repeat, gradient, xform) => {
                context.push_clip_path(shape);
                let inside = shape.bounding_box();
                render_tiles(
                    context,
                    inside,
                    *tile,
                    *repeat,
                    gradient,
                    *xform,
                    view * op.place,
                )?;
                context.pop_clip();
            }
            What::BgPicture(shape, tile, repeat, idx, part) => {
                let image = &*book.images[*idx].1;
                let image = match part {
                    Some(part) => &Made(cut_out(image, *part)?),
                    None => image,
                };
                context.push_clip_path(shape);
                let inside = shape.bounding_box();
                let image = (image, book.library);
                render_bg_picture(context, inside, *tile, *repeat, image, view * op.place)?;
                context.pop_clip();
            }
            What::BoxShadow {
                outer,
                outer_round,
                inner,
                inner_round,
                blur,
                color,
                inset,
            } => {
                context.set_paint(paint(*color));
                let std_dev = (*blur * 0.5).clamp(0.0, 256.0) as f32;
                if *inset {
                    context.push_clip_layer(&rounded(*outer, *outer_round));
                    let pad = (f64::from(std_dev) * 3.0).clamp(2.0, 512.0);
                    let mut path = rounded(outer.inflate(pad, pad), *outer_round);
                    if inner.width() > 0.0 && inner.height() > 0.0 {
                        path.extend(rounded(*inner, *inner_round).reverse_subpaths());
                    }
                    if std_dev > 0.0 {
                        let filter = Filter::from_primitive(FilterPrimitive::gaussian_blur(
                            std_dev,
                            EdgeMode::default(),
                        ));
                        context.push_filter_layer(filter);
                        context.fill_path(&path);
                        context.pop_layer();
                    } else {
                        context.fill_path(&path);
                    }
                    context.pop_layer();
                } else {
                    let pad = (f64::from(std_dev) * 3.0).clamp(2.0, 512.0);
                    let mut cutout = outer.inflate(pad, pad).to_path(0.1);
                    cutout.extend(rounded(*inner, *inner_round).reverse_subpaths());
                    context.push_clip_layer(&cutout);
                    let uniform = outer_round[0].0;
                    let is_uniform = outer_round
                        .iter()
                        .all(|&(rx, ry)| (rx - uniform).abs() < 0.1 && (ry - uniform).abs() < 0.1);
                    if std_dev > 0.0 && is_uniform {
                        context.fill_blurred_rounded_rect(outer, uniform as f32, std_dev);
                    } else if std_dev > 0.0 {
                        let filter = Filter::from_primitive(FilterPrimitive::gaussian_blur(
                            std_dev,
                            EdgeMode::default(),
                        ));
                        context.push_filter_layer(filter);
                        context.fill_path(&rounded(*outer, *outer_round));
                        context.pop_layer();
                    } else {
                        context.fill_path(&rounded(*outer, *outer_round));
                    }
                    context.pop_layer();
                }
            }
            What::Ring(path, color) => {
                context.set_paint(paint(*color));
                context.set_stroke(Stroke::new(1.0));
                context.stroke_path(path);
            }
            What::Picture(picture) => {
                let rect = area(picture.rect);
                let clip = picture.clip.map_or(rect, area);
                pixmap(
                    context,
                    (&*book.images[picture.image].1, book.library),
                    &mut None,
                    rect,
                    clip,
                    view * op.place,
                )?;
            }
            What::Svg(drawing, rect, clip) => {
                context.push_clip_path(&clip.to_path(0.1));
                let place = Affine::translate(rect.origin().to_vec2());
                drawing.draw(context, book.library, view * op.place * place)?;
                context.pop_clip();
            }
            What::Math(math, rect, color) => {
                render_math(context, math, *rect, *color, place, book, book.bg_images)?
            }
            What::Text(text) => render_text(context, text, book)?,
            What::Together(opacity, ops) => {
                context.push_opacity_layer(*opacity as f32);
                render_ops(context, ops, book, view)?;
                context.pop_layer();
            }
            What::Blend(_, ops) => render_ops(context, ops, book, view)?,
            What::Filtered(ops_list, style, size, ops) => {
                if ops_list
                    .iter()
                    .any(|op| has_color_matrix(op) || matches!(op, FilterOp::Svg { .. }))
                {
                    render_filtered_pixels(
                        context, ops_list, style, ops, *size, book, view, place,
                    )?;
                } else {
                    // One that does nothing still keeps what is in it apart from the rest.
                    context.push_opacity_layer(1.0);
                    let mut pushed = 1;
                    // The last one is the first that is pushed, as it is for what the others made.
                    for f in ops_list.iter().rev() {
                        match f {
                            FilterOp::Opacity(a) => {
                                context.push_opacity_layer(*a as f32);
                                pushed += 1;
                            }
                            FilterOp::Blur(r) => {
                                let sigma = r.value.max(0.0) as f32;
                                if sigma > 0.0 {
                                    context.push_filter_layer(Filter::from_primitive(
                                        FilterPrimitive::gaussian_blur(sigma, EdgeMode::None),
                                    ));
                                    pushed += 1;
                                }
                            }
                            FilterOp::DropShadow(s) => {
                                let [r, g, b, a] = style.rgba(s.color);
                                let color = vello_cpu::color::AlphaColor::from_rgba8(r, g, b, a);
                                context.push_filter_layer(Filter::from_primitive(
                                    FilterPrimitive::DropShadow {
                                        dx: s.x.value as f32,
                                        dy: s.y.value as f32,
                                        std_deviation: (s.blur.value.max(0.0) * 0.5) as f32,
                                        color,
                                        edge_mode: EdgeMode::None,
                                    },
                                ));
                                pushed += 1;
                            }
                            _ => {}
                        }
                    }
                    render_ops(context, ops, book, view)?;
                    for _ in 0..pushed {
                        context.pop_layer();
                    }
                }
            }
            What::Masked {
                layers,
                composites,
                body,
            } => {
                let (width, height) = (context.width(), context.height());
                let mut combined: Option<Vec<u8>> = None;
                for (at, layer) in layers.iter().enumerate() {
                    let pixmap = render_pixmap_layers(width, height, &layer.ops, book, view)?;
                    let data = pixmap.take_rgba8(ImageAlphaType::Alpha);
                    let values: Vec<u8> = data
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|pixel| match layer.mode {
                            MaskMode::Luminance => {
                                let luma = 0.2126 * f64::from(pixel[0])
                                    + 0.7152 * f64::from(pixel[1])
                                    + 0.0722 * f64::from(pixel[2]);
                                (luma * f64::from(pixel[3]) / 255.0).round() as u8
                            }
                            MaskMode::Alpha | MaskMode::MatchSource => pixel[3],
                        })
                        .collect();
                    combined = Some(match combined {
                        None => values,
                        Some(mut previous) => {
                            let mode = composites
                                .iter()
                                .cycle()
                                .nth(at.saturating_sub(1))
                                .copied()
                                .unwrap_or(MaskComposite::Add);
                            for (one, other) in previous.iter_mut().zip(values) {
                                *one = mask_combine(*one, other, mode);
                            }
                            previous
                        }
                    });
                }
                let values =
                    combined.unwrap_or_else(|| vec![0; usize::from(width) * usize::from(height)]);
                let mask = Mask::from_parts(values, width, height);
                context.push_mask_layer(mask);
                render_ops(context, body, book, view)?;
                context.pop_layer();
            }
            What::Reflected {
                reflect,
                width,
                height,
                mask_ops,
                body,
            } => {
                let (across, down) = (context.width(), context.height());
                let source = Arc::new(render_pixmap_layers(across, down, body, book, view)?);
                let mirror =
                    place * reflection_transform(reflect, *width, *height) * place.inverse();
                let draw = |context: &mut RenderContext, transform: Affine| {
                    context.set_transform(transform);
                    context.set_paint(Brush {
                        image: ImageSource::Pixmap(Arc::clone(&source)),
                        sampler: ImageSampler {
                            x_extend: Extend::Pad,
                            y_extend: Extend::Pad,
                            quality: ImageQuality::Low,
                            alpha: 1.0,
                        },
                    });
                    context.set_paint_transform(Affine::IDENTITY);
                    context.fill_rect(&Area::new(0.0, 0.0, f64::from(across), f64::from(down)));
                    context.reset_paint_transform();
                };
                if mask_ops.is_empty() {
                    draw(context, mirror);
                } else {
                    let mask = render_pixmap_layers(across, down, mask_ops, book, view)?;
                    context.push_mask_layer(Mask::new_alpha(&mask));
                    draw(context, mirror);
                    context.pop_layer();
                }
                draw(context, Affine::IDENTITY);
                context.set_transform(place);
            }
        }
        for _ in op.clips.iter() {
            match is_one {
                true => context.pop_layer(),
                false => context.pop_clip(),
            }
        }
        if matches!(op.what, What::Blend(..)) {
            context.pop_layer();
        }
    }
    Ok(())
}

/// The part of an image between these shares of its sides, with at least one pixel.
fn cut_out(image: &dyn pixels::Picture, part: Area) -> Result<Pixels, PaintError> {
    let side = |from: f64, to: f64, size: u32| {
        let at = |share: f64| (share * f64::from(size)).round() as u32;
        let from = at(from).min(size - 1);
        from as usize..at(to).clamp(from + 1, size) as usize
    };
    let (width, height) = image.size();
    let across = side(part.x0, part.x1, width);
    let down = side(part.y0, part.y1, height);
    let size = (across.len() as u32, down.len() as u32);
    let pixels = image.pixels().map_err(PaintError::Edit)?.data;
    let rows = pixels.chunks(width as usize * 4).skip(down.start);
    let rows = rows.take(down.len());
    let data = rows.flat_map(|row| &row[across.start * 4..across.end * 4]);
    let data = data.copied().collect();
    Ok(Pixels { data, size })
}

fn render_tiles(
    context: &mut RenderContext,
    inside: Area,
    tile: Area,
    [along, down]: [Option<f64>; 2],
    gradient: &Gradient,
    xform: Affine,
    place: Affine,
) -> Result<(), PaintError> {
    if place.determinant() == 0.0 {
        return Ok(());
    }
    let range = |step: Option<f64>, first: f64, from: f64, to: f64| match step {
        Some(step) => (
            ((from - first) / step).floor(),
            ((to - first) / step).ceil(),
        ),
        None => (0.0, 1.0),
    };
    let (left, right) = range(along, tile.x0, inside.x0, inside.x1);
    let (top, bottom) = range(down, tile.y0, inside.y0, inside.y1);
    let repeats = along.is_some() || down.is_some();
    if (right - left) * (bottom - top) > MAX_TILES {
        return Err(PaintError::Unsupported {
            what: "a gradient that is there so often".into(),
            element: "a background".into(),
        });
    }
    // Each pixel is of one of them, as a part of two would let what is behind them through.
    let [a, b, c, d, ..] = place.as_coeffs();
    let is_straight = (b == 0.0 && c == 0.0) || (a == 0.0 && d == 0.0);
    let whole = |area: Area| match is_straight && repeats {
        true => {
            let area = place.transform_rect_bbox(area);
            let area = Area::new(
                area.x0.round(),
                area.y0.round(),
                area.x1.round(),
                area.y1.round(),
            );
            place.inverse().transform_rect_bbox(area)
        }
        false => area,
    };
    if repeats {
        context.set_aliasing_threshold(Some(128));
    }
    context.set_paint(gradient.clone());
    for y in top as i64..bottom as i64 {
        for x in left as i64..right as i64 {
            let by = (
                x as f64 * along.unwrap_or_default(),
                y as f64 * down.unwrap_or_default(),
            );
            context.set_paint_transform(Affine::translate(by) * xform);
            context.fill_rect(&whole(tile + kurbo::Vec2::from(by)));
        }
    }
    context.reset_paint_transform();
    context.set_aliasing_threshold(None);
    Ok(())
}

fn render_bg_picture(
    context: &mut RenderContext,
    inside: Area,
    tile: Area,
    [along, down]: [Option<f64>; 2],
    image: Source,
    place: Affine,
) -> Result<(), PaintError> {
    if place.determinant() == 0.0 {
        return Ok(());
    }
    let range = |step: Option<f64>, first: f64, from: f64, to: f64| match step {
        Some(step) => (
            ((from - first) / step).floor(),
            ((to - first) / step).ceil(),
        ),
        None => (0.0, 1.0),
    };
    let (left, right) = range(along, tile.x0, inside.x0, inside.x1);
    let (top, bottom) = range(down, tile.y0, inside.y0, inside.y1);
    if (right - left) * (bottom - top) > MAX_TILES {
        return Err(PaintError::Unsupported {
            what: "a background image that is there so often".into(),
            element: "a background".into(),
        });
    }
    let mut ready = None;
    for y in top as i64..bottom as i64 {
        for x in left as i64..right as i64 {
            let by = (
                x as f64 * along.unwrap_or_default(),
                y as f64 * down.unwrap_or_default(),
            );
            let rect = tile + kurbo::Vec2::from(by);
            pixmap(context, image, &mut ready, rect, inside, place)?;
        }
    }
    Ok(())
}

/// A wave around `middle`, with a whole one at its start.
fn wave(left: f64, right: f64, middle: f64, thickness: f64) -> BezPath {
    let middle = middle + 0.5;
    let step = (thickness * 2.0 + 0.5).round() + 0.5;
    let far = (thickness * 3.0 + 0.5).round() + 0.5;
    let mut path = BezPath::new();
    path.move_to((left, middle));
    let mut x = left;
    while x < right {
        let half = x + step;
        x = half + step;
        path.curve_to((half, middle + far), (half, middle - far), (x, middle));
    }
    path
}

/// Horizontal intervals of `[left, right]` that do not overlap `path` in the band `[y0, y1]`.
fn ink_spans(
    path: &BezPath,
    (left, right): (f64, f64),
    (y0, y1): (f64, f64),
    pad: f64,
) -> Vec<(f64, f64)> {
    let mut gaps: Vec<(f64, f64)> = Vec::new();
    let (mut start, mut prev) = (Point::ZERO, Point::ZERO);
    let mut segment = |p0: Point, p1: Point| {
        if (p0.y < y0 && p1.y < y0) || (p0.y > y1 && p1.y > y1) {
            return;
        }
        let dy = p1.y - p0.y;
        let (x0, x1) = if dy.abs() < 1e-6 {
            (p0.x.min(p1.x), p0.x.max(p1.x))
        } else {
            let t0 = ((y0 - p0.y) / dy).clamp(0.0, 1.0);
            let t1 = ((y1 - p0.y) / dy).clamp(0.0, 1.0);
            let xa = p0.x + (p1.x - p0.x) * t0;
            let xb = p0.x + (p1.x - p0.x) * t1;
            (xa.min(xb), xa.max(xb))
        };
        gaps.push(((x0 - pad).max(left), (x1 + pad).min(right)));
    };
    kurbo::flatten(path.iter(), 0.25, |el| match el {
        PathEl::MoveTo(p) => {
            start = p;
            prev = p;
        }
        PathEl::LineTo(p) => {
            segment(prev, p);
            prev = p;
        }
        PathEl::ClosePath => {
            segment(prev, start);
            prev = start;
        }
        _ => {}
    });
    if gaps.is_empty() {
        return vec![(left, right)];
    }
    gaps.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut spans = Vec::new();
    let mut at = left;
    for (g0, g1) in gaps {
        if g0 > at {
            spans.push((at, g0));
        }
        at = at.max(g1);
    }
    if at < right {
        spans.push((at, right));
    }
    spans
}

/// The lines that go through the letters, or those around them.
fn render_lines(context: &mut RenderContext, text: &Text, path: &BezPath, through: bool) {
    let lines = text.lines.iter().filter(|line| line.0.through == through);
    for (line, color) in lines {
        let (left, right) = (text.x, text.x + text.width);
        // The numbers for all of these are those of Chrome.
        let thickness = line.thickness.floor();
        let top = text.baseline + line.top;
        let spans = match line.skip_ink {
            true => ink_spans(
                path,
                (left, right),
                (top, top + thickness.max(1.0)),
                line.thickness.max(1.5),
            ),
            false => vec![(left, right)],
        };
        let rect = |from: f64, to: f64, top: f64| Area::new(from, top, to, top + thickness);
        context.set_paint(paint(*color));
        for (s0, s1) in spans {
            if s1 <= s0 {
                continue;
            }
            match line.style {
                LineStyle::Solid => context.fill_rect(&rect(s0, s1, top)),
                LineStyle::Double => {
                    context.fill_rect(&rect(s0, s1, top));
                    context.fill_rect(&rect(s0, s1, top + line.second));
                }
                style @ (LineStyle::Dotted | LineStyle::Dashed) => {
                    let style = match style {
                        LineStyle::Dotted => BorderStyle::Dotted,
                        _ => BorderStyle::Dashed,
                    };
                    let thickness = line.thickness.round();
                    let middle = (top + line.thickness / 2.0).floor() + thickness % 2.0 / 2.0;
                    // Large dots are round, from their middle.
                    let is_round = style == BorderStyle::Dotted && thickness > 3.0;
                    let inset = if is_round { thickness / 2.0 } else { 0.0 };
                    let mut bez = BezPath::new();
                    bez.move_to((left + inset, middle));
                    bez.line_to(((right - inset).max(left + inset), middle));
                    if line.skip_ink {
                        let clip = Area::new(s0, 0.0, s1, f64::from(u16::MAX));
                        context.push_clip_path(&clip.to_path(0.1));
                    }
                    context.fill_path(&dashed(&bez, thickness, style));
                    if line.skip_ink {
                        context.pop_clip();
                    }
                }
                LineStyle::Wavy => {
                    context
                        .push_clip_path(&Area::new(s0, 0.0, s1, f64::from(u16::MAX)).to_path(0.1));
                    context.set_stroke(Stroke::new(line.thickness));
                    context.stroke_path(&wave(left, right, top + line.second, line.thickness));
                    context.pop_clip();
                }
            }
        }
    }
}

/// The transform of a MathML element's box in the coordinates of its formula.
fn math_group_transform(style: &Style, rect: Area) -> Affine {
    if !style.has_transform() {
        return Affine::IDENTITY;
    }
    let (width, height) = (rect.width(), rect.height());
    let [left, top] = style.transform_origin;
    let origin = Point::new(left.of(width), top.of(height)).to_vec2();
    Affine::translate((rect.x0, rect.y0))
        * Affine::translate(origin)
        * Affine::new(style.transformed((width, height)))
        * Affine::translate(-origin)
        * Affine::translate((-rect.x0, -rect.y0))
}

/// The background, border, shadow and outline of one MathML element.
fn math_chrome<'a>(style: &Style, rect: Area, bg_images: &BgMap) -> Vec<Op<'a>> {
    let mut out = Vec::new();
    if style.visibility != Visibility::Visible {
        return out;
    }
    let whole = Rect {
        x: rect.x0,
        y: rect.y0,
        width: rect.width(),
        height: rect.height(),
    };
    let state = State {
        place: Affine::IDENTITY,
        clips: Rc::default(),
    };
    look(
        style,
        whole,
        style.border(),
        true,
        &state,
        bg_images,
        &mut out,
    );
    out
}

/// What `clip-path` leaves of a box in MathML, in the coordinates of the formula.
fn math_clip(style: &Style, whole: Area) -> Option<(BezPath, Fill)> {
    let ClipPath { shape, area: kind } = style.clip_path.as_ref()?;
    let round = style.corners((whole.width(), whole.height()));
    let (inside, corners) = bg_box(*kind, whole, style.border(), round, style);
    let (x, y, width, height) = (inside.x0, inside.y0, inside.width(), inside.height());
    let round_path = |radius: (f64, f64), center: (f64, f64)| {
        let radius = (radius.0.max(1e-6), radius.1.max(1e-6));
        Ellipse::new((x + center.0, y + center.1), radius, 0.0).to_path(0.01)
    };
    let (path, rule) = match shape {
        BasicShape::None => return Some((rounded(inside, corners), Fill::NonZero)),
        BasicShape::Circle { radius, center } => {
            let (cx, cy) = (center[0].of(width), center[1].of(height));
            let whole = width.hypot(height) / std::f64::consts::SQRT_2;
            let radius = radius.of(&[cx, width - cx, cy, height - cy], whole);
            (round_path((radius, radius), (cx, cy)), Fill::NonZero)
        }
        BasicShape::Ellipse { radius, center } => {
            let (cx, cy) = (center[0].of(width), center[1].of(height));
            let across = radius[0].of(&[cx, width - cx], width);
            let down = radius[1].of(&[cy, height - cy], height);
            (round_path((across, down), (cx, cy)), Fill::NonZero)
        }
        BasicShape::Inset([top, right, bottom, left], corners) => {
            let (x0, y0) = (left.of(width), top.of(height));
            let x1 = (width - right.of(width)).max(x0);
            let y1 = (height - bottom.of(height)).max(y0);
            let corners = (**corners).map(|[across, down]| (across.of(width), down.of(height)));
            let corners = fitting(corners, (x1 - x0, y1 - y0));
            let inside = Area::new(x + x0, y + y0, x + x1, y + y1);
            (rounded(inside, corners), Fill::NonZero)
        }
        BasicShape::Polygon(is_even_odd, points) => {
            let mut path = BezPath::new();
            for (at, [across, down]) in points.iter().enumerate() {
                let point = (x + across.of(width), y + down.of(height));
                match at {
                    0 => path.move_to(point),
                    _ => path.line_to(point),
                }
            }
            path.close_path();
            (path, rule_of(*is_even_odd))
        }
        BasicShape::Path(is_even_odd, path) => (
            Affine::translate((x, y)) * path.clone(),
            rule_of(*is_even_odd),
        ),
        BasicShape::PathIn(is_even_odd, path) => (
            Affine::new([width, 0.0, 0.0, height, x, y]) * path.clone(),
            rule_of(*is_even_odd),
        ),
        BasicShape::Shape {
            even_odd,
            from,
            commands,
        } => {
            let mut path = shape_path(from, commands, width, height);
            path.apply_affine(Affine::translate((x, y)));
            (path, rule_of(*even_odd))
        }
        BasicShape::Reference { .. } => return None,
    };
    Some((path, rule))
}

struct MathDecoLine {
    top: f64,
    thickness: f64,
    style: LineStyle,
    second: f64,
    through: bool,
    skip_ink: bool,
}

fn math_deco_lines(style: &Style, face: &Face) -> Vec<MathDecoLine> {
    let [under, over, through] = style.text_decoration;
    let em = style.em();
    let metrics = face.metrics(em);
    let exact = face.thickness(style.decoration_thickness, em);
    let thickness = exact.floor();
    let far = style.underline_offset.map_or(0.0, |far| far.of(em));
    let below = metrics.descent + 1.0;
    let above = -metrics.ascent - thickness;
    let first = if style.underline_place.under {
        below + far
    } else if style.underline_offset.is_some() {
        far
    } else {
        (exact / 2.0 - 1e-6).ceil().max(1.0)
    };
    let other = above;
    let middle = (metrics.ascent * 2.0 / 3.0 - exact / 2.0).round() - metrics.ascent;
    let is_wave = style.decoration_style == LineStyle::Wavy;
    let next = exact + 1.0;
    let (next, next_middle) = if is_wave {
        (next, 0.0)
    } else {
        (next.round(), next.floor())
    };
    let skip_under = style.skip_ink != SkipInk::None;
    let skip_over = style.skip_ink == SkipInk::All;
    [
        (under, first, next, false, skip_under),
        (over, other, -next, false, skip_over),
        (through, middle, next_middle, true, false),
    ]
    .into_iter()
    .filter(|line| line.0)
    .map(|(_, top, second, through, skip_ink)| MathDecoLine {
        top,
        thickness,
        style: style.decoration_style,
        second,
        through,
        skip_ink,
    })
    .collect()
}

fn math_first_face<'a>(math: &'a math::Math, items: &[MathItem]) -> Option<&'a Arc<Face>> {
    for item in items {
        match item {
            MathItem::Glyph { face, .. } => {
                if let Some(found) = math.faces.get(usize::from(*face)) {
                    return Some(found);
                }
            }
            MathItem::Group { items, .. } => {
                if let Some(found) = math_first_face(math, items) {
                    return Some(found);
                }
            }
            _ => {}
        }
    }
    math.faces.first()
}

#[allow(clippy::too_many_arguments)]
fn walk_math_glyphs<F: FnMut(&MathItem, Affine)>(
    items: &[MathItem],
    rect: Rect,
    top: f64,
    scale: f64,
    transform: Affine,
    skip_own_shadow: bool,
    f: &mut F,
) {
    let area = |x: f64, y: f64, width: f64, height: f64| {
        Area::new(
            rect.x + x * scale,
            top + y * scale,
            rect.x + (x + width) * scale,
            top + (y + height) * scale,
        )
    };
    for item in items {
        match item {
            MathItem::Glyph { .. } => f(item, transform),
            MathItem::Group {
                style,
                x,
                y,
                width,
                height,
                shadow,
                items: children,
                ..
            } => {
                if skip_own_shadow && *shadow {
                    continue;
                }
                let group = area(*x, *y, *width, *height);
                let transform = transform * math_group_transform(style, group);
                walk_math_glyphs(children, rect, top, scale, transform, skip_own_shadow, f);
            }
            _ => {}
        }
    }
}

fn math_glyph_outline(
    math: &math::Math,
    item: &MathItem,
    rect: Rect,
    top: f64,
    scale: f64,
    out: &mut BezPath,
) {
    if let MathItem::Glyph {
        glyph,
        face,
        x,
        y,
        size,
        advance,
        mirrored,
        ..
    } = item
    {
        math.faces[usize::from(*face)].outline_math(
            *glyph,
            *size * scale,
            (rect.x + *x * scale, top + *y * scale),
            *mirrored,
            *advance * scale,
            out,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_math_shadows(
    context: &mut RenderContext,
    math: &math::Math,
    style: &Style,
    items: &[MathItem],
    rect: Rect,
    top: f64,
    scale: f64,
    transform: Affine,
) {
    if style.text_shadow.is_empty() {
        return;
    }
    for shadow in style.text_shadow.iter().rev() {
        let [r, g, b, a] = style.rgba(shadow.color);
        if a == 0 {
            continue;
        }
        let ox = shadow.x.value * scale;
        let oy = shadow.y.value * scale;
        let std_dev = (shadow.blur.value * 0.5 * scale).clamp(0.0, 256.0) as f32;
        context.set_paint(paint([r, g, b, a]));
        if std_dev > 0.0 {
            context.push_filter_layer(Filter::from_primitive(FilterPrimitive::gaussian_blur(
                std_dev,
                EdgeMode::default(),
            )));
        }
        walk_math_glyphs(
            items,
            rect,
            top,
            scale,
            transform,
            true,
            &mut |item, place| {
                let mut path = BezPath::new();
                math_glyph_outline(math, item, rect, top, scale, &mut path);
                if ox != 0.0 || oy != 0.0 {
                    path.apply_affine(Affine::translate((ox, oy)));
                }
                if !path.elements().is_empty() {
                    context.set_transform(place);
                    context.fill_path(&path);
                }
            },
        );
        if std_dev > 0.0 {
            context.pop_layer();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_math_decorations(
    context: &mut RenderContext,
    math: &math::Math,
    style: &Style,
    items: &[MathItem],
    rect: Rect,
    top: f64,
    scale: f64,
    transform: Affine,
    through: bool,
) {
    let Some(face) = math_first_face(math, items) else {
        return;
    };
    let lines: Vec<MathDecoLine> = math_deco_lines(style, face)
        .into_iter()
        .filter(|line| line.through == through)
        .collect();
    if lines.is_empty() {
        return;
    }
    let color = style.rgba(style.decoration_color);
    if color[3] == 0 {
        return;
    }
    context.set_paint(paint(color));
    walk_math_glyphs(
        items,
        rect,
        top,
        scale,
        transform,
        false,
        &mut |item, place| {
            let MathItem::Glyph { x, y, advance, .. } = item else {
                return;
            };
            let left = rect.x + *x * scale;
            let right = left + *advance * scale;
            if right <= left {
                return;
            }
            let baseline = top + *y * scale;
            let mut glyph_path = BezPath::new();
            math_glyph_outline(math, item, rect, top, scale, &mut glyph_path);
            for line in &lines {
                let line_top = baseline + line.top * scale;
                let thickness = (line.thickness * scale).max(1.0);
                context.set_transform(place);
                let spans = match line.skip_ink {
                    true => ink_spans(
                        &glyph_path,
                        (left, right),
                        (line_top, line_top + thickness),
                        thickness.max(1.5),
                    ),
                    false => vec![(left, right)],
                };
                for (s0, s1) in spans {
                    if s1 <= s0 {
                        continue;
                    }
                    let rect =
                        |from: f64, to: f64, top: f64| Area::new(from, top, to, top + thickness);
                    match line.style {
                        LineStyle::Solid => context.fill_rect(&rect(s0, s1, line_top)),
                        LineStyle::Double => {
                            context.fill_rect(&rect(s0, s1, line_top));
                            context.fill_rect(&rect(s0, s1, line_top + line.second * scale));
                        }
                        style @ (LineStyle::Dotted | LineStyle::Dashed) => {
                            let border = if style == LineStyle::Dotted {
                                BorderStyle::Dotted
                            } else {
                                BorderStyle::Dashed
                            };
                            let rounded = thickness.round();
                            let middle = (line_top + thickness / 2.0).floor() + rounded % 2.0 / 2.0;
                            let round = border == BorderStyle::Dotted && rounded > 3.0;
                            let inset = if round { rounded / 2.0 } else { 0.0 };
                            let mut path = BezPath::new();
                            path.move_to((s0 + inset, middle));
                            path.line_to(((s1 - inset).max(s0 + inset), middle));
                            context.fill_path(&dashed(&path, rounded, border));
                        }
                        LineStyle::Wavy => {
                            context.set_stroke(Stroke::new(thickness));
                            context.stroke_path(&wave(
                                s0,
                                s1,
                                line_top + line.second * scale,
                                thickness,
                            ));
                        }
                    }
                }
            }
        },
    );
}

fn math_mask_layers<'a>(style: &Style, rect: Area, bg_images: &BgMap) -> Vec<MaskLayer<'a>> {
    if style.mask_image.is_empty() {
        return Vec::new();
    }
    let round = style.corners((rect.width(), rect.height()));
    let border = style.border();
    let (origin_area, _) = bg_box(style.mask_origin, rect, border, round, style);
    let (clip_area, clip_round) = if style.mask_clip == BgBox::NoClip {
        (rect, [(0.0, 0.0); 4])
    } else {
        bg_box(style.mask_clip, rect, border, round, style)
    };
    let shape = rounded(clip_area, clip_round);
    let mut fake = Style::clone(style);
    fake.background_image = Rc::clone(&style.mask_image);
    fake.background_size = Rc::clone(&style.mask_size);
    fake.background_position = Rc::clone(&style.mask_position);
    fake.background_repeat = Rc::clone(&style.mask_repeat);
    let mut found: Vec<(usize, MaskMode, Op<'a>)> = Vec::new();
    for (at, what) in tiles_indexed(&fake, origin_area, &shape, bg_images) {
        found.push((
            at,
            mask_mode(style, at),
            Op {
                place: Affine::IDENTITY,
                clips: Rc::default(),
                what,
            },
        ));
    }
    found.sort_by_key(|(at, ..)| *at);
    found
        .into_iter()
        .map(|(_, mode, op)| MaskLayer {
            mode,
            ops: vec![op],
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn render_math(
    context: &mut RenderContext,
    math: &math::Math,
    rect: Rect,
    inherited: [u8; 4],
    place: Affine,
    book: Book,
    bg_images: &BgMap,
) -> Result<(), PaintError> {
    let scale = match (math.width > 0.0, rect.width > 0.0) {
        (true, true) => rect.width / math.width,
        _ => 1.0,
    };
    let top = rect.y + math.ascent * scale;
    let root = &math.root_style;
    if root.text_decoration.iter().any(|&line| line) {
        draw_math_decorations(
            context,
            math,
            root,
            &math.items,
            rect,
            top,
            scale,
            place,
            false,
        );
    }
    draw_math_shadows(context, math, root, &math.items, rect, top, scale, place);
    render_math_items(
        context,
        math,
        &math.items,
        rect,
        inherited,
        place,
        book,
        bg_images,
    )?;
    if root.text_decoration.iter().any(|&line| line) {
        draw_math_decorations(
            context,
            math,
            root,
            &math.items,
            rect,
            top,
            scale,
            place,
            true,
        );
    }
    context.set_transform(place);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn render_math_group(
    context: &mut RenderContext,
    math: &math::Math,
    style: &Style,
    group: Area,
    items: &[MathItem],
    rect: Rect,
    inherited: [u8; 4],
    base: Affine,
    book: Book,
    bg_images: &BgMap,
    shadow: bool,
    decoration: bool,
) -> Result<(), PaintError> {
    let child = base * math_group_transform(style, group);
    let clip = math_clip(style, group);
    if style
        .filter
        .iter()
        .any(|op| matches!(op, FilterOp::Url { .. }))
    {
        return Err(PaintError::Unsupported {
            what: "a CSS `filter: url()`".into(),
            element: "MathML".into(),
        });
    }
    let pixel_filters = style
        .filter
        .iter()
        .any(|op| has_color_matrix(op) || matches!(op, FilterOp::Svg { .. }));
    let mut blend = false;
    if style.mix_blend_mode != BlendMode::Normal {
        context.push_blend_layer(PenikoBlend::new(
            mix(style.mix_blend_mode),
            Compose::SrcOver,
        ));
        blend = true;
    }
    if let Some((path, rule)) = &clip {
        context.set_transform(child);
        context.set_fill_rule(*rule);
        context.push_clip_layer(path);
        context.set_fill_rule(Fill::NonZero);
    }
    let mut mask = false;
    if !style.mask_image.is_empty() {
        let (width, height) = (context.width(), context.height());
        let layers = math_mask_layers(style, group, bg_images);
        let mut combined: Option<Vec<u8>> = None;
        for (at, layer) in layers.iter().enumerate() {
            let pixmap = render_pixmap_layers(width, height, &layer.ops, book, child)?;
            let data = pixmap.take_rgba8(ImageAlphaType::Alpha);
            let values: Vec<u8> = data
                .as_chunks::<4>()
                .0
                .iter()
                .map(|pixel| match layer.mode {
                    MaskMode::Luminance => {
                        let luma = 0.2126 * f64::from(pixel[0])
                            + 0.7152 * f64::from(pixel[1])
                            + 0.0722 * f64::from(pixel[2]);
                        (luma * f64::from(pixel[3]) / 255.0).round() as u8
                    }
                    MaskMode::Alpha | MaskMode::MatchSource => pixel[3],
                })
                .collect();
            combined = Some(match combined {
                None => values,
                Some(mut previous) => {
                    let mode = style
                        .mask_composite
                        .iter()
                        .cycle()
                        .nth(at.saturating_sub(1))
                        .copied()
                        .unwrap_or(MaskComposite::Add);
                    for (one, other) in previous.iter_mut().zip(values) {
                        *one = mask_combine(*one, other, mode);
                    }
                    previous
                }
            });
        }
        let values = combined.unwrap_or_else(|| vec![0; usize::from(width) * usize::from(height)]);
        context.push_mask_layer(Mask::from_parts(values, width, height));
        mask = true;
    }
    let opacity_layer = style.opacity != 1.0 || style.isolated;
    if opacity_layer {
        context.push_opacity_layer(if style.opacity != 1.0 {
            style.opacity as f32
        } else {
            1.0
        });
    }
    let mut filter_layers = 0usize;
    if !style.filter.is_empty() && !pixel_filters {
        for op in style.filter.iter().rev() {
            match op {
                FilterOp::Opacity(a) => {
                    context.push_opacity_layer(*a as f32);
                    filter_layers += 1;
                }
                FilterOp::Blur(r) => {
                    let sigma = r.value.max(0.0) as f32;
                    if sigma > 0.0 {
                        context.push_filter_layer(Filter::from_primitive(
                            FilterPrimitive::gaussian_blur(sigma, EdgeMode::None),
                        ));
                        filter_layers += 1;
                    }
                }
                FilterOp::DropShadow(shadow) => {
                    let [r, g, b, a] = style.rgba(shadow.color);
                    context.push_filter_layer(Filter::from_primitive(
                        FilterPrimitive::DropShadow {
                            dx: shadow.x.value as f32,
                            dy: shadow.y.value as f32,
                            std_deviation: (shadow.blur.value.max(0.0) * 0.5) as f32,
                            color: AlphaColor::from_rgba8(r, g, b, a),
                            edge_mode: EdgeMode::None,
                        },
                    ));
                    filter_layers += 1;
                }
                _ => {}
            }
        }
    }
    if pixel_filters {
        let (width, height) = (context.width(), context.height());
        let mut temp = RenderContext::new(width, height);
        render_math_group_body(
            &mut temp, math, style, group, items, rect, inherited, child, book, bg_images, shadow,
            decoration,
        )?;
        temp.flush();
        let mut pixmap = Pixmap::new(width, height);
        temp.render(&mut pixmap, &mut Resources::default());
        for op in style.filter.iter() {
            pixmap = match op {
                FilterOp::Opacity(a) => apply_opacity(pixmap, width, height, *a),
                FilterOp::Blur(r) => {
                    let sigma = r.value.max(0.0) as f32;
                    if sigma > 0.0 {
                        spatial_filter(
                            pixmap,
                            width,
                            height,
                            Filter::from_primitive(FilterPrimitive::gaussian_blur(
                                sigma,
                                EdgeMode::None,
                            )),
                        )
                    } else {
                        pixmap
                    }
                }
                FilterOp::DropShadow(shadow) => {
                    let [r, g, b, a] = style.rgba(shadow.color);
                    spatial_filter(
                        pixmap,
                        width,
                        height,
                        Filter::from_primitive(FilterPrimitive::DropShadow {
                            dx: shadow.x.value as f32,
                            dy: shadow.y.value as f32,
                            std_deviation: (shadow.blur.value.max(0.0) * 0.5) as f32,
                            color: AlphaColor::from_rgba8(r, g, b, a),
                            edge_mode: EdgeMode::None,
                        }),
                    )
                }
                FilterOp::Svg { defs, id, base } => crate::svg::apply_css_filter(
                    pixmap,
                    defs,
                    id,
                    base,
                    (group.width(), group.height()),
                    child,
                    book.files,
                    book.library,
                )?,
                FilterOp::Url { .. } => unreachable!(),
                other => {
                    if let Some(matrix) = filter_matrix(other) {
                        apply_matrix(pixmap, width, height, matrix)
                    } else {
                        pixmap
                    }
                }
            };
        }
        context.set_transform(Affine::IDENTITY);
        context.set_paint(Brush {
            image: ImageSource::Pixmap(Arc::new(pixmap)),
            sampler: ImageSampler {
                x_extend: Extend::Pad,
                y_extend: Extend::Pad,
                quality: ImageQuality::Low,
                alpha: 1.0,
            },
        });
        context.set_paint_transform(Affine::IDENTITY);
        context.fill_rect(&Area::new(0.0, 0.0, f64::from(width), f64::from(height)));
        context.reset_paint_transform();
    } else {
        render_math_group_body(
            context, math, style, group, items, rect, inherited, child, book, bg_images, shadow,
            decoration,
        )?;
    }
    for _ in 0..filter_layers {
        context.pop_layer();
    }
    if opacity_layer {
        context.pop_layer();
    }
    if mask {
        context.pop_layer();
    }
    if clip.is_some() {
        context.pop_layer();
    }
    if blend {
        context.pop_layer();
    }
    context.set_transform(base);
    Ok(())
}

/// The background, border and contents of a MathML element, without its opacity, clip or filters.
#[allow(clippy::too_many_arguments)]
fn render_math_group_body(
    context: &mut RenderContext,
    math: &math::Math,
    style: &Style,
    group: Area,
    items: &[MathItem],
    rect: Rect,
    inherited: [u8; 4],
    base: Affine,
    book: Book,
    bg_images: &BgMap,
    shadow: bool,
    decoration: bool,
) -> Result<(), PaintError> {
    let scale = match (math.width > 0.0, rect.width > 0.0) {
        (true, true) => rect.width / math.width,
        _ => 1.0,
    };
    let top = rect.y + math.ascent * scale;
    let chrome = math_chrome(style, group, bg_images);
    if !chrome.is_empty() {
        render_ops(context, &chrome, book, base)?;
    }
    if decoration {
        draw_math_decorations(context, math, style, items, rect, top, scale, base, false);
    }
    if shadow {
        draw_math_shadows(context, math, style, items, rect, top, scale, base);
    }
    render_math_items(context, math, items, rect, inherited, base, book, bg_images)?;
    if decoration {
        draw_math_decorations(context, math, style, items, rect, top, scale, base, true);
    }
    context.set_transform(base);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn render_math_items(
    context: &mut RenderContext,
    math: &math::Math,
    items: &[MathItem],
    rect: Rect,
    inherited: [u8; 4],
    base: Affine,
    book: Book,
    bg_images: &BgMap,
) -> Result<(), PaintError> {
    context.set_transform(base);
    let scale = match (math.width > 0.0, rect.width > 0.0) {
        (true, true) => rect.width / math.width,
        _ => 1.0,
    };
    let top = rect.y + math.ascent * scale;
    let area = |x: f64, y: f64, width: f64, height: f64| {
        Area::new(
            rect.x + x * scale,
            top + y * scale,
            rect.x + (x + width) * scale,
            top + (y + height) * scale,
        )
    };
    let fill_area = |x: f64, y: f64, width: f64, height: f64| {
        let raw = area(x, y, width, height);
        snap_fill(raw, base).unwrap_or(raw)
    };
    let mut background: Option<([u8; 4], BezPath)> = None;
    let flush = |context: &mut RenderContext, background: &mut Option<([u8; 4], BezPath)>| {
        if let Some((color, path)) = background.take() {
            context.set_transform(base);
            context.set_paint(paint(color));
            context.fill_path(&path);
        }
    };
    let mut at = 0;
    while at < items.len() {
        if let Some(border) = math_border_box(&items[at..], inherited) {
            flush(context, &mut background);
            context.set_transform(base);
            let local = Rect {
                x: rect.x + border.x * scale,
                y: top + border.y * scale,
                width: border.width * scale,
                height: border.height * scale,
            };
            let widths = border.sides.map(|side| side * scale);
            let paths = border_paths(
                local,
                widths,
                border.colors,
                border.styles,
                [(0.0, 0.0); 4],
                WritingMode::Horizontal,
            );
            for (path, color) in paths {
                context.set_paint(paint(color));
                context.fill_path(&path);
            }
            at += 4;
            continue;
        }
        match &items[at] {
            MathItem::Background {
                x,
                y,
                width,
                height,
                color,
            } => {
                let area = fill_area(*x, *y, *width, *height);
                match &mut background {
                    Some((same, path)) if *same == *color => path.extend(area.to_path(0.1)),
                    _ => {
                        flush(context, &mut background);
                        background = Some((*color, area.to_path(0.1)));
                    }
                }
            }
            MathItem::Rule {
                x,
                y,
                width,
                height,
                color,
            } => {
                flush(context, &mut background);
                context.set_transform(base);
                context.set_paint(paint(color.unwrap_or(inherited)));
                context.fill_rect(&area(*x, *y, *width, *height));
            }
            MathItem::Glyph {
                glyph,
                face,
                x,
                y,
                size,
                advance,
                color,
                mirrored,
            } => {
                flush(context, &mut background);
                context.set_transform(base);
                let mut path = BezPath::new();
                math.faces[usize::from(*face)].outline_math(
                    *glyph,
                    *size * scale,
                    (rect.x + *x * scale, top + *y * scale),
                    *mirrored,
                    *advance * scale,
                    &mut path,
                );
                context.set_paint(paint(color.unwrap_or(inherited)));
                context.fill_path(&path);
            }
            MathItem::Border {
                x,
                y,
                width,
                height,
                color,
                ..
            } => {
                flush(context, &mut background);
                context.set_transform(base);
                context.set_paint(paint(color.unwrap_or(inherited)));
                context.fill_rect(&area(*x, *y, *width, *height));
            }
            MathItem::Group {
                style,
                x,
                y,
                width,
                height,
                shadow,
                decoration,
                items: children,
            } => {
                flush(context, &mut background);
                let group = area(*x, *y, *width, *height);
                render_math_group(
                    context,
                    math,
                    style,
                    group,
                    children,
                    rect,
                    inherited,
                    base,
                    book,
                    bg_images,
                    *shadow,
                    *decoration,
                )?;
                context.set_transform(base);
            }
        }
        at += 1;
    }
    flush(context, &mut background);
    context.set_transform(base);
    Ok(())
}

/// Four consecutive border-side items forming a rectangle.
struct BorderBox {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    sides: [f64; 4],
    colors: [[u8; 4]; 4],
    styles: [BorderStyle; 4],
}

fn math_border_box(items: &[MathItem], inherited: [u8; 4]) -> Option<BorderBox> {
    if items.len() < 4 {
        return None;
    }
    let near = |one: f64, other: f64| (one - other).abs() < 1e-3;
    let mut rules = [(
        0.0_f64,
        0.0_f64,
        0.0_f64,
        0.0_f64,
        [0u8; 4],
        BorderStyle::Solid,
    ); 4];
    for (at, rule) in rules.iter_mut().enumerate() {
        match items[at] {
            MathItem::Rule {
                x,
                y,
                width,
                height,
                color,
            } if width > 0.0 && height > 0.0 => {
                *rule = (
                    x,
                    y,
                    width,
                    height,
                    color.unwrap_or(inherited),
                    BorderStyle::Solid,
                );
            }
            MathItem::Border {
                x,
                y,
                width,
                height,
                color,
                style,
            } if width > 0.0 && height > 0.0 => {
                *rule = (x, y, width, height, color.unwrap_or(inherited), style);
            }
            _ => return None,
        }
    }
    let x = rules.iter().map(|r| r.0).fold(f64::INFINITY, f64::min);
    let y = rules.iter().map(|r| r.1).fold(f64::INFINITY, f64::min);
    let right = rules
        .iter()
        .map(|r| r.0 + r.2)
        .fold(f64::NEG_INFINITY, f64::max);
    let bottom = rules
        .iter()
        .map(|r| r.1 + r.3)
        .fold(f64::NEG_INFINITY, f64::max);
    let (width, height) = (right - x, bottom - y);
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    let mut sides = [None; 4];
    let mut colors = [[0u8; 4]; 4];
    let mut styles = [BorderStyle::Solid; 4];
    for &(rx, ry, rw, rh, color, style) in &rules {
        let side = if near(rx, x) && near(rw, width) && near(ry, y) && rh < height {
            Some(0)
        } else if near(rx, x) && near(rw, width) && near(ry + rh, bottom) && rh < height {
            Some(2)
        } else if near(ry, y) && near(rh, height) && near(rx, x) && rw < width {
            Some(3)
        } else if near(ry, y) && near(rh, height) && near(rx + rw, right) && rw < width {
            Some(1)
        } else {
            None
        };
        let side = side?;
        if sides[side]
            .replace(if side == 0 || side == 2 { rh } else { rw })
            .is_some()
        {
            return None;
        }
        colors[side] = color;
        styles[side] = style;
    }
    let sides = sides.map(|one| one.unwrap_or(0.0));
    Some(BorderBox {
        x,
        y,
        width,
        height,
        sides,
        colors,
        styles,
    })
}

fn render_text(context: &mut RenderContext, text: &Text, book: Book) -> Result<(), PaintError> {
    if text.style.visibility != Visibility::Visible {
        return Ok(());
    }
    let place = *context.transform();
    let mut path = BezPath::new();
    for glyph in &text.glyphs {
        if glyph.bitmap.is_some() || text.face.is_color(glyph.id) {
            continue;
        }
        text.face.outline(
            glyph.id,
            text.size,
            (glyph.x, glyph.y),
            text.stand,
            &mut path,
        );
    }
    let image_place = |glyph: &crate::layout::PlacedGlyph, bitmap: &crate::layout::GlyphBitmap| {
        match text.stand {
            Stand::Along => Affine::translate((glyph.x + bitmap.x, glyph.y + bitmap.y)),
            Stand::Upright(times) => Affine::new([
                0.0,
                -times,
                1.0,
                0.0,
                glyph.x + bitmap.y,
                glyph.y - times * bitmap.x,
            ]),
        }
    };
    let any_bitmap = text.glyphs.iter().any(|glyph| glyph.bitmap.is_some());
    let any_color = text
        .glyphs
        .iter()
        .any(|glyph| glyph.bitmap.is_none() && text.face.is_color(glyph.id));
    render_lines(context, text, &path, false);
    let is_vertical = text.style.is_vertical();
    for shadow in text.style.text_shadow.iter().rev() {
        let color = text.style.rgba(shadow.color);
        if color[3] == 0 {
            continue;
        }
        let (ox, oy) = if is_vertical {
            match text.style.writing_mode {
                WritingMode::SidewaysLeft => (-shadow.y.value, shadow.x.value),
                _ => (shadow.y.value, -shadow.x.value),
            }
        } else {
            (shadow.x.value, shadow.y.value)
        };
        let shift = Affine::translate((ox, oy));
        let std_dev = (shadow.blur.value * 0.5).clamp(0.0, 256.0) as f32;
        let filter =
            || Filter::from_primitive(FilterPrimitive::gaussian_blur(std_dev, EdgeMode::default()));
        if !path.elements().is_empty() || any_bitmap {
            if std_dev > 0.0 {
                context.push_filter_layer(filter());
            }
            if !path.elements().is_empty() {
                let shifted = shift * path.clone();
                context.set_paint(paint(color));
                context.fill_path(&shifted);
            }
            for glyph in &text.glyphs {
                let Some(bitmap) = glyph.bitmap else {
                    continue;
                };
                let picture = &*book.images[bitmap.image].1;
                let rect = Area::new(0.0, 0.0, bitmap.width, bitmap.height);
                context.set_tint(Some(Tint {
                    color: paint(color),
                    mode: TintMode::AlphaMask,
                }));
                pixmap(
                    context,
                    (picture, book.library),
                    &mut None,
                    rect,
                    rect,
                    place * shift * image_place(glyph, &bitmap),
                )?;
                context.reset_tint();
                context.set_transform(place);
            }
            if std_dev > 0.0 {
                context.pop_layer();
            }
        }
        if any_color {
            let opacity = f32::from(color[3]) / 255.0;
            let layer = std_dev > 0.0 || opacity < 1.0;
            if std_dev > 0.0 {
                context.push_layer(None, None, Some(opacity), None, Some(filter()));
            } else if opacity < 1.0 {
                context.push_opacity_layer(opacity);
            }
            let solid = [color[0], color[1], color[2], 255];
            for glyph in &text.glyphs {
                if glyph.bitmap.is_some() || !text.face.is_color(glyph.id) {
                    continue;
                }
                let transform = shift
                    * text
                        .face
                        .glyph_place(text.size, (glyph.x, glyph.y), text.stand);
                draw_color_glyph(context, text, glyph, place, transform, Some(solid))?;
                context.set_transform(place);
            }
            if layer {
                context.pop_layer();
            }
        }
    }
    let fill_color = text.style.text_fill_color.unwrap_or(text.style.color);
    let fill = text.style.rgba(fill_color);
    let draw_fill = |context: &mut RenderContext| {
        context.set_paint(paint(fill));
        context.fill_path(&path);
    };
    let draw_stroke = |context: &mut RenderContext| {
        if text.style.text_stroke_width.value > 0.0 {
            context.set_paint(paint(text.style.rgba(text.style.text_stroke_color)));
            context.set_stroke(Stroke::new(
                text.style.text_stroke_width.value.clamp(0.0, 512.0),
            ));
            context.stroke_path(&path);
        }
    };
    if text.style.paint_order_stroke {
        draw_stroke(context);
        draw_fill(context);
    } else {
        draw_fill(context);
        draw_stroke(context);
    }
    context.set_transform(place);
    for glyph in &text.glyphs {
        if let Some(bitmap) = glyph.bitmap {
            let picture = &*book.images[bitmap.image].1;
            let rect = Area::new(0.0, 0.0, bitmap.width, bitmap.height);
            if bitmap.mask {
                context.set_tint(Some(Tint {
                    color: paint(fill),
                    mode: TintMode::AlphaMask,
                }));
            }
            pixmap(
                context,
                (picture, book.library),
                &mut None,
                rect,
                rect,
                place * image_place(glyph, &bitmap),
            )?;
            if bitmap.mask {
                context.reset_tint();
            }
            context.set_transform(place);
        } else if text.face.is_color(glyph.id) {
            let transform = text
                .face
                .glyph_place(text.size, (glyph.x, glyph.y), text.stand);
            draw_color_glyph(context, text, glyph, place, transform, None)?;
            context.set_transform(place);
        }
    }
    if let Some(thick) = text.face.bolder(text.size) {
        // shortcut: text that can be seen through is darker where the two meet, use a layer if a book
        // has such text in a font without bold letters.
        context.set_paint(paint(fill));
        context.set_stroke(Stroke::new(thick));
        context.stroke_path(&path);
    }
    render_lines(context, text, &path, true);
    Ok(())
}

struct ColorSink<'a> {
    context: &'a mut RenderContext,
    face: &'a Face,
    palette: Vec<[u8; 4]>,
    transforms: Vec<Affine>,
    /// The clip in the text's own coordinates, at each depth.
    clips: Vec<BezPath>,
    /// The whole viewport in the text's own coordinates, for a fill with no clip.
    page: Area,
    /// A single color for every fill, for a text shadow rather than the glyph itself.
    override_color: Option<[u8; 4]>,
    error: Option<PaintError>,
}

impl ColorSink<'_> {
    fn transform(&self) -> Affine {
        self.transforms.last().copied().unwrap_or(Affine::IDENTITY)
    }

    fn color(&self, index: u16, alpha: f32) -> AlphaColor<Srgb> {
        let [r, g, b, a] = self
            .palette
            .get(index as usize)
            .copied()
            .unwrap_or([0, 0, 0, 0]);
        let alpha = f64::from(a) * f64::from(alpha.clamp(0.0, 1.0));
        paint([r, g, b, alpha.round().clamp(0.0, 255.0) as u8])
    }

    fn stops(&self, stops: &[ColorStopDef], reverse: bool) -> Vec<ColorStop> {
        let one = |stop: &ColorStopDef| -> ColorStop {
            let offset = if reverse {
                1.0 - stop.offset
            } else {
                stop.offset
            };
            (offset, self.color(stop.palette_index, stop.alpha)).into()
        };
        if reverse {
            stops.iter().rev().map(one).collect()
        } else {
            stops.iter().map(one).collect()
        }
    }

    fn retract(&self, extend: ColorExtend) -> Extend {
        match extend {
            ColorExtend::Pad | ColorExtend::Unknown => Extend::Pad,
            ColorExtend::Repeat => Extend::Repeat,
            ColorExtend::Reflect => Extend::Reflect,
        }
    }

    fn fill(&mut self, brush: ColorBrush<'_>) {
        if self.error.is_some() {
            return;
        }
        let path = match self.clips.last() {
            Some(path) => path.clone(),
            None => self.page.to_path(0.0),
        };
        if path.elements().is_empty() || self.clips.iter().any(|c| c.elements().is_empty()) {
            return;
        }
        let transform = self.transform();
        if let Some(color) = self.override_color {
            self.context.set_paint(paint(color));
            self.context.reset_paint_transform();
        } else {
            match brush {
                ColorBrush::Solid {
                    palette_index,
                    alpha,
                } => {
                    self.context.set_paint(self.color(palette_index, alpha));
                    self.context.reset_paint_transform();
                }
                ColorBrush::LinearGradient {
                    p0,
                    p1,
                    color_stops,
                    extend,
                } => {
                    let stops = self.stops(color_stops, false);
                    let gradient = Gradient::new_linear((p0.x, p0.y), (p1.x, p1.y))
                        .with_stops(&*stops)
                        .with_extend(self.retract(extend));
                    self.context.set_paint(gradient);
                    self.context.set_paint_transform(transform);
                }
                ColorBrush::RadialGradient {
                    c0,
                    r0,
                    c1,
                    r1,
                    color_stops,
                    extend,
                } => {
                    if r0 < 0.0 || r1 < 0.0 {
                        self.error = Some(PaintError::Font(
                            "a radial gradient in a color glyph has a negative radius".into(),
                        ));
                        return;
                    }
                    let stops = self.stops(color_stops, false);
                    let gradient =
                        Gradient::new_two_point_radial((c0.x, c0.y), r0, (c1.x, c1.y), r1)
                            .with_stops(&*stops)
                            .with_extend(self.retract(extend));
                    self.context.set_paint(gradient);
                    self.context.set_paint_transform(transform);
                }
                ColorBrush::SweepGradient {
                    c0,
                    start_angle,
                    end_angle,
                    color_stops,
                    extend,
                } => {
                    let start = f64::from(start_angle).to_radians();
                    let end = f64::from(end_angle).to_radians();
                    if end <= start {
                        self.error = Some(PaintError::Font(
                            "a sweep gradient in a color glyph has no angle".into(),
                        ));
                        return;
                    }
                    // The font's angles go clockwise on a y-down grid, while its
                    // outlines are on a y-up one. The gradient is in a mirrored
                    // space so that its angles can be used as they are.
                    let stops = self.stops(color_stops, false);
                    let gradient = Gradient::new_sweep((c0.x, -c0.y), start as f32, end as f32)
                        .with_stops(&*stops)
                        .with_extend(self.retract(extend));
                    let mirror = Affine::new([1.0, 0.0, 0.0, -1.0, 0.0, 0.0]);
                    self.context.set_paint(gradient);
                    self.context.set_paint_transform(transform * mirror);
                }
            }
        }
        self.context.set_fill_rule(Fill::NonZero);
        self.context.fill_path(&path);
        self.context.reset_paint_transform();
    }
}

impl PaintSink for ColorSink<'_> {
    fn push_transform(&mut self, transform: FontMatrix<f32>) {
        let [xx, yx, xy, yy, dx, dy] = transform.elements().map(f64::from);
        let next = self.transform() * Affine::new([xx, yx, xy, yy, dx, dy]);
        self.transforms.push(next);
    }

    fn pop_transform(&mut self) {
        if self.transforms.len() > 1 {
            self.transforms.pop();
        }
    }

    fn push_clip_glyph(&mut self, glyph: FontGlyph) {
        let mut path = self.face.outline_units(glyph.to_u32()).unwrap_or_default();
        path.apply_affine(self.transform());
        self.context.set_fill_rule(Fill::NonZero);
        self.context.push_clip_path(&path);
        self.clips.push(path);
    }

    fn push_clip_box(&mut self, clip_box: FontBounds<f32>) {
        let mut path = if clip_box.x_min < clip_box.x_max && clip_box.y_min < clip_box.y_max {
            Area::new(
                f64::from(clip_box.x_min),
                f64::from(clip_box.y_min),
                f64::from(clip_box.x_max),
                f64::from(clip_box.y_max),
            )
            .to_path(0.01)
        } else {
            BezPath::new()
        };
        path.apply_affine(self.transform());
        self.context.set_fill_rule(Fill::NonZero);
        self.context.push_clip_path(&path);
        self.clips.push(path);
    }

    fn pop_clip(&mut self) {
        if self.clips.pop().is_some() {
            self.context.pop_clip();
        }
    }

    fn fill(&mut self, brush: ColorBrush<'_>) {
        ColorSink::fill(self, brush);
    }

    fn fill_glyph(
        &mut self,
        glyph: FontGlyph,
        brush_transform: Option<FontMatrix<f32>>,
        brush: ColorBrush<'_>,
    ) {
        self.push_clip_glyph(glyph);
        if let Some(transform) = brush_transform {
            self.push_transform(transform);
            self.fill(brush);
            self.pop_transform();
        } else {
            self.fill(brush);
        }
        self.pop_clip();
    }

    fn push_layer(&mut self, mode: ColorComposite) {
        let blend = color_blend(mode);
        match blend {
            Some(blend) => self.context.push_blend_layer(blend),
            None => {
                if self.error.is_none() {
                    self.error = Some(PaintError::Font(
                        "a color glyph uses a composite mode that cannot be drawn".into(),
                    ));
                }
                self.context.push_blend_layer(PenikoBlend::default());
            }
        }
    }

    fn pop_layer(&mut self) {
        self.context.pop_layer();
    }
}

fn color_blend(mode: ColorComposite) -> Option<PenikoBlend> {
    use read_fonts::model::glyph::color::CompositeMode::*;
    let mix = |mix, compose| Some(PenikoBlend::new(mix, compose));
    match mode {
        Clear => Some(PenikoBlend::new(Mix::Normal, Compose::Clear)),
        Src => Some(PenikoBlend::new(Mix::Normal, Compose::Copy)),
        Dest => Some(PenikoBlend::new(Mix::Normal, Compose::Dest)),
        SrcOver => Some(PenikoBlend::new(Mix::Normal, Compose::SrcOver)),
        DestOver => Some(PenikoBlend::new(Mix::Normal, Compose::DestOver)),
        SrcIn => Some(PenikoBlend::new(Mix::Normal, Compose::SrcIn)),
        DestIn => Some(PenikoBlend::new(Mix::Normal, Compose::DestIn)),
        SrcOut => Some(PenikoBlend::new(Mix::Normal, Compose::SrcOut)),
        DestOut => Some(PenikoBlend::new(Mix::Normal, Compose::DestOut)),
        SrcAtop => Some(PenikoBlend::new(Mix::Normal, Compose::SrcAtop)),
        DestAtop => Some(PenikoBlend::new(Mix::Normal, Compose::DestAtop)),
        Xor => Some(PenikoBlend::new(Mix::Normal, Compose::Xor)),
        Plus => Some(PenikoBlend::new(Mix::Normal, Compose::Plus)),
        Screen => mix(Mix::Screen, Compose::SrcOver),
        Overlay => mix(Mix::Overlay, Compose::SrcOver),
        Darken => mix(Mix::Darken, Compose::SrcOver),
        Lighten => mix(Mix::Lighten, Compose::SrcOver),
        ColorDodge => mix(Mix::ColorDodge, Compose::SrcOver),
        ColorBurn => mix(Mix::ColorBurn, Compose::SrcOver),
        HardLight => mix(Mix::HardLight, Compose::SrcOver),
        SoftLight => mix(Mix::SoftLight, Compose::SrcOver),
        Difference => mix(Mix::Difference, Compose::SrcOver),
        Exclusion => mix(Mix::Exclusion, Compose::SrcOver),
        Multiply => mix(Mix::Multiply, Compose::SrcOver),
        HslHue => mix(Mix::Hue, Compose::SrcOver),
        HslSaturation => mix(Mix::Saturation, Compose::SrcOver),
        HslColor => mix(Mix::Color, Compose::SrcOver),
        HslLuminosity => mix(Mix::Luminosity, Compose::SrcOver),
        Unknown => None,
    }
}

fn draw_color_glyph(
    context: &mut RenderContext,
    text: &Text,
    glyph: &crate::layout::PlacedGlyph,
    place: Affine,
    transform: Affine,
    override_color: Option<[u8; 4]>,
) -> Result<(), PaintError> {
    let face = &*text.face;
    let whole = Area::new(
        0.0,
        0.0,
        f64::from(context.width()),
        f64::from(context.height()),
    );
    let page = place.inverse().transform_rect_bbox(whole);
    let mut sink = ColorSink {
        context,
        face,
        palette: face.palette(),
        transforms: vec![transform],
        clips: Vec::new(),
        page,
        override_color,
        error: None,
    };
    let result = face.paint_color(glyph.id, &mut sink);
    let error = sink.error.take();
    sink.context.set_transform(place);
    sink.context.reset_paint_transform();
    sink.context.set_fill_rule(Fill::NonZero);
    if let Some(error) = error {
        return Err(error);
    }
    match result {
        Ok(_) => Ok(()),
        Err(error) => Err(PaintError::Font(format!(
            "the color glyph U+{:04X} cannot be drawn: {error}",
            glyph.id
        ))),
    }
}

/// An image, and what resizes it.
pub type Source<'a> = (&'a dyn pixels::Picture, &'a dyn Images);

/// Draws an image in `rect`, as far as that is in `clip`. `ready` keeps it for the next time that it is
/// drawn as large.
pub fn pixmap(
    context: &mut RenderContext,
    (image, library): Source,
    ready: &mut Option<Arc<Pixmap>>,
    rect: Area,
    clip: Area,
    place: Affine,
) -> Result<(), PaintError> {
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return Ok(());
    }
    // `vello_cpu` makes a rough one of a large one, so it only gets the pixels that it has on the page.
    // One that is made larger stays as it is, as a book could ask for a size that fills the memory.
    let [a, b, c, d, ..] = place.as_coeffs();
    let natural = image.size();
    let side = |length: f64, most: u32| (length.round() as u32).clamp(1, most.min(MAX_SIDE));
    let (width, height) = (
        side(rect.width() * a.hypot(b), natural.0),
        side(rect.height() * c.hypot(d), natural.1),
    );
    let same = |ready: &Arc<Pixmap>| {
        (u32::from(ready.width()), u32::from(ready.height())) == (width, height)
    };
    let pixmap = match ready.take().filter(same) {
        Some(ready) => ready,
        None => {
            let mut pixels = image.pixels().map_err(PaintError::Edit)?;
            if pixels.size != (width, height) {
                let resized = library.resize(pixels, (width, height));
                pixels = resized.map_err(PaintError::Edit)?;
            }
            let Pixels { data, size } = pixels;
            if size != (width, height) || data.len() != width as usize * height as usize * 4 {
                let what = "an image did not get the size that it needs";
                return Err(PaintError::Edit(what.into()));
            }
            let kind = PixelMetadata {
                may_have_transparency: true,
                alpha_type: ImageAlphaType::Alpha,
            };
            // `vello_cpu` needs a capacity that it can take four bytes at a time from.
            let data = data.into_boxed_slice().into_vec();
            let made = Pixmap::from_parts(data, width as u16, height as u16, kind);
            Arc::new(made)
        }
    };
    *ready = Some(Arc::clone(&pixmap));

    // One that has its pixels now goes on whole pixels of the page, as in a browser. Anything between
    // them would make it blurry.
    let on_page = place.transform_rect_bbox(rect);
    let (wide, high) = (f64::from(width), f64::from(height));
    let is_upright = b == 0.0 && c == 0.0 && a > 0.0 && d > 0.0;
    let is_exact =
        is_upright && (on_page.width().round(), on_page.height().round()) == (wide, high);
    context.set_paint(Brush {
        image: ImageSource::Pixmap(pixmap),
        sampler: ImageSampler {
            x_extend: Extend::Pad,
            y_extend: Extend::Pad,
            quality: match is_exact {
                true => ImageQuality::Low,
                false => ImageQuality::High,
            },
            alpha: 1.0,
        },
    });
    if is_exact {
        let corner = on_page.origin().round();
        let whole = Area::from_origin_size(corner, (wide, high));
        let shown = match clip.contains_rect(rect) {
            true => whole,
            false => whole.intersect(place.transform_rect_bbox(clip)),
        };
        context.set_transform(Affine::IDENTITY);
        context.set_paint_transform(Affine::translate(corner.to_vec2()));
        context.fill_rect(&shown);
        context.reset_paint_transform();
        context.set_transform(place);
        return Ok(());
    }
    let fit = Affine::translate(rect.origin().to_vec2())
        * Affine::scale_non_uniform(
            rect.width() / f64::from(width),
            rect.height() / f64::from(height),
        );
    context.set_paint_transform(fit);
    context.set_transform(place);
    context.fill_rect(&rect.intersect(clip));
    context.reset_paint_transform();
    Ok(())
}
