//! Applies SVG filters to a rendered group of shapes, in page pixels.

use std::rc::Rc;
use std::sync::Arc;

use usvg::filtra_types::{
    Blend, BlendMode as FilterBlend, Color, ColorChannel, ColorInterpolation, ColorMatrix,
    ComponentTransfer, Composite, CompositeOperator, ConvolveMatrix, DisplacementMap, DropShadow,
    EdgeMode, Flood, GaussianBlur, Input, Morphology, MorphologyOperator, Primitive,
    TransferFunction,
};
use vello_cpu::filter_effects::{EdgeMode as VelloEdge, Filter as VelloFilter, FilterPrimitive};
use vello_cpu::kurbo::{Affine, Point, Rect};
use vello_cpu::peniko::{Extend, ImageAlphaType, ImageQuality, ImageSampler};
use vello_cpu::{Image as Brush, ImageSource, PixelMetadata, Pixmap, RenderContext, Resources};

use crate::PaintError;

/// Most pixels of a filter primitive before it is refused, so a bad file cannot take long.
const MAX_KERNEL: i32 = 32;

/// Pixels of a filter region, in the straight RGBA order that a page uses.
#[derive(Clone)]
pub(super) struct Raster {
    pub width: u16,
    pub height: u16,
    pub data: Vec<u8>,
}

impl Raster {
    fn new(width: u16, height: u16) -> Self {
        Self {
            width,
            height,
            data: vec![0; usize::from(width) * usize::from(height) * 4],
        }
    }

    pub(super) fn from_pixmap(pixmap: Pixmap) -> Self {
        let width = pixmap.width();
        let height = pixmap.height();
        let data = pixmap.take_rgba8(ImageAlphaType::Alpha);
        Self {
            width,
            height,
            data,
        }
    }

    fn to_pixmap(&self) -> Pixmap {
        Pixmap::from_parts(
            self.data.clone(),
            self.width,
            self.height,
            PixelMetadata::new(ImageAlphaType::Alpha, true),
        )
    }

    fn at(&self, x: i32, y: i32) -> Option<usize> {
        if x < 0 || y < 0 || x >= i32::from(self.width) || y >= i32::from(self.height) {
            return None;
        }
        Some((usize::try_from(y).ok()? * usize::from(self.width) + usize::try_from(x).ok()?) * 4)
    }

    fn pixel(&self, at: usize) -> [f64; 4] {
        [
            f64::from(self.data[at]) / 255.0,
            f64::from(self.data[at + 1]) / 255.0,
            f64::from(self.data[at + 2]) / 255.0,
            f64::from(self.data[at + 3]) / 255.0,
        ]
    }

    fn set(&mut self, at: usize, color: [f64; 4]) {
        for (to, value) in self.data[at..at + 4].iter_mut().zip(color) {
            *to = (value.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }

    /// Samples the premultiplied pixel at `(x, y)` with bilinear interpolation.
    fn sample(&self, x: f64, y: f64, edge: EdgeMode) -> [f64; 4] {
        let x = x.floor();
        let y = y.floor();
        let (ix, iy) = (x as i32, y as i32);
        let (fx, fy) = (x - f64::from(ix), y - f64::from(iy));
        let read = |px: i32, py: i32| -> [f64; 4] {
            let (px, py) = match edge {
                EdgeMode::Duplicate => (
                    px.clamp(0, i32::from(self.width) - 1),
                    py.clamp(0, i32::from(self.height) - 1),
                ),
                EdgeMode::Wrap => (
                    px.rem_euclid(i32::from(self.width)),
                    py.rem_euclid(i32::from(self.height)),
                ),
                EdgeMode::Mirror => {
                    let mirror = |p: i32, n: i32| {
                        if n <= 1 {
                            0
                        } else {
                            let period = 2 * (n - 1);
                            let p = p.rem_euclid(period);
                            if p >= n { period - p } else { p }
                        }
                    };
                    (
                        mirror(px, i32::from(self.width)),
                        mirror(py, i32::from(self.height)),
                    )
                }
                EdgeMode::None => (px, py),
            };
            let Some(at) = self.at(px, py) else {
                return [0.0; 4];
            };
            let [r, g, b, a] = self.pixel(at);
            [r * a, g * a, b * a, a]
        };
        let a = read(ix, iy);
        let b = read(ix + 1, iy);
        let c = read(ix, iy + 1);
        let d = read(ix + 1, iy + 1);
        let mix = |one: f64, two: f64, three: f64, four: f64| {
            let top = one * (1.0 - fx) + two * fx;
            let bottom = three * (1.0 - fx) + four * fx;
            top * (1.0 - fy) + bottom * fy
        };
        [
            mix(a[0], b[0], c[0], d[0]),
            mix(a[1], b[1], c[1], d[1]),
            mix(a[2], b[2], c[2], d[2]),
            mix(a[3], b[3], c[3], d[3]),
        ]
    }
}

fn to_straight(premul: [f64; 4]) -> [f64; 4] {
    let a = premul[3];
    if a <= 1.0 / 512.0 {
        return [0.0, 0.0, 0.0, 0.0];
    }
    [premul[0] / a, premul[1] / a, premul[2] / a, a]
}

/// The transform from the filtered element's coordinates to page pixels.
struct View {
    origin: (f64, f64),
    axis: Option<(f64, f64)>,
    uniform: Option<f64>,
}

impl View {
    fn new(place: Affine, origin: (f64, f64)) -> Self {
        let zero = place * Point::new(0.0, 0.0);
        let x = place * Point::new(1.0, 0.0) - zero;
        let y = place * Point::new(0.0, 1.0) - zero;
        let axis = (x.y.abs() < 1e-6 && y.x.abs() < 1e-6)
            .then_some((x.x.abs().max(1e-12), y.y.abs().max(1e-12)));
        let same = (x.hypot2() - y.hypot2()).abs() <= 1e-5 * x.hypot2().max(y.hypot2()).max(1e-12);
        let right = (x.x * y.x + x.y * y.y).abs() <= 1e-5 * x.hypot2().max(y.hypot2()).max(1e-12);
        let uniform = (same && right).then(|| x.hypot().max(1e-12));
        Self {
            origin,
            axis,
            uniform,
        }
    }

    fn vector(&self, place: &Affine, x: f64, y: f64) -> (f64, f64) {
        let zero = *place * Point::new(0.0, 0.0);
        let point = *place * Point::new(x, y);
        (point.x - zero.x, point.y - zero.y)
    }

    fn blur_signals(&self, x: f64, y: f64) -> Result<(f64, f64), PaintError> {
        if let Some((sx, sy)) = self.axis {
            Ok((x * sx, y * sy))
        } else if (x - y).abs() <= 1e-6 * x.max(y).max(1.0)
            && let Some(scale) = self.uniform
        {
            Ok((x * scale, y * scale))
        } else {
            Err(PaintError::Unsupported {
                what: "a rotated or skewed blur in an SVG `filter`".into(),
                element: "an SVG".into(),
            })
        }
    }
}

/// The part of the page that `filters` need, in whole pixels.
pub(super) fn bounds(
    filters: &[Arc<usvg::filter::Filter>],
    place: Affine,
    page: (u16, u16),
) -> Option<(i64, i64, u16, u16)> {
    let (mut left, mut top, mut right, mut bottom) = (
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    );
    for filter in filters {
        let rect = filter.rect();
        let x = f64::from(rect.x());
        let y = f64::from(rect.y());
        let w = f64::from(rect.width());
        let h = f64::from(rect.height());
        for (px, py) in [(x, y), (x + w, y), (x, y + h), (x + w, y + h)] {
            let point = place * Point::new(px, py);
            left = left.min(point.x);
            top = top.min(point.y);
            right = right.max(point.x);
            bottom = bottom.max(point.y);
        }
    }
    let (pw, ph) = (f64::from(page.0), f64::from(page.1));
    let left = left.floor().clamp(0.0, pw);
    let top = top.floor().clamp(0.0, ph);
    let right = right.ceil().clamp(0.0, pw);
    let bottom = bottom.ceil().clamp(0.0, ph);
    if right <= left || bottom <= top {
        return None;
    }
    Some((
        left as i64,
        top as i64,
        (right - left) as u16,
        (bottom - top) as u16,
    ))
}

/// Applies each filter of a chain, one after the other.
pub(super) fn apply(
    source: Raster,
    filters: &[Arc<usvg::filter::Filter>],
    place: Affine,
    origin: (f64, f64),
) -> Result<Raster, PaintError> {
    let view = View::new(place, origin);
    let mut current = Rc::new(source);
    for filter in filters {
        let next = apply_one(&current, filter, &place, &view)?;
        current = Rc::new(next);
    }
    Ok(Rc::try_unwrap(current).unwrap_or_else(|one| (*one).clone()))
}

/// Draws a filter result where it was on the parent page.
pub(super) fn draw(context: &mut RenderContext, raster: &Raster, origin: (i64, i64)) {
    let saved = *context.transform();
    // The image brush places its first pixel at the origin of user space, so the fill happens
    // where the region starts.
    context.set_transform(Affine::translate((origin.0 as f64, origin.1 as f64)));
    context.set_paint(Brush {
        image: ImageSource::Pixmap(Arc::new(raster.to_pixmap())),
        sampler: ImageSampler {
            x_extend: Extend::Pad,
            y_extend: Extend::Pad,
            quality: ImageQuality::Low,
            alpha: 1.0,
        },
    });
    context.set_paint_transform(Affine::IDENTITY);
    let rect = Rect::new(0.0, 0.0, f64::from(raster.width), f64::from(raster.height));
    context.fill_rect(&rect);
    context.reset_paint_transform();
    context.set_transform(saved);
}

fn apply_one(
    source: &Raster,
    filter: &usvg::filter::Filter,
    place: &Affine,
    view: &View,
) -> Result<Raster, PaintError> {
    let width = source.width;
    let height = source.height;
    let source = Rc::new(source.clone());
    let transparent = Rc::new(Raster::new(width, height));
    let alpha = {
        // A black image with the alpha of the source.
        let mut only_alpha = Raster::new(width, height);
        for (at, pixel) in only_alpha
            .data
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .enumerate()
        {
            pixel[0] = 0;
            pixel[1] = 0;
            pixel[2] = 0;
            pixel[3] = source.data[at * 4 + 3];
        }
        Rc::new(only_alpha)
    };
    let subregions = filter.subregions();
    let mut results: Vec<Rc<Raster>> = Vec::new();
    for node in filter.nodes() {
        let linear = !matches!(node.color_interpolation, ColorInterpolation::Srgb);
        let input = |at: usize| -> Rc<Raster> {
            match node.inputs.get(at).copied() {
                Some(Input::SourceGraphic) | None => Rc::clone(&source),
                Some(Input::SourceAlpha) => Rc::clone(&alpha),
                Some(Input::Result(at)) => results
                    .get(at)
                    .map(Rc::clone)
                    .unwrap_or_else(|| Rc::clone(&transparent)),
            }
        };
        let mut result = match &node.primitive {
            Primitive::Flood(found) => flood(width, height, found, linear),
            Primitive::Offset(found) => offset(&input(0), found, place, view),
            Primitive::GaussianBlur(found) => blur(&input(0), found, view, linear)?,
            Primitive::DropShadow(found) => drop_shadow(&input(0), found, place, view, linear)?,
            Primitive::ColorMatrix(found) => color_matrix(&input(0), found, linear),
            Primitive::ComponentTransfer(found) => component_transfer(&input(0), found, linear),
            Primitive::Composite(found) => composite(&input(0), &input(1), found, linear),
            Primitive::Merge(_) => {
                let mut out = Raster::new(width, height);
                for at in 0..node.inputs.len().max(1) {
                    let part = input(at);
                    out = composite_rasters(
                        &part,
                        &Rc::new(out),
                        Composite {
                            operator: CompositeOperator::Over,
                        },
                        linear,
                    );
                }
                out
            }
            Primitive::Blend(found) => blend(&input(0), &input(1), found, linear),
            Primitive::Morphology(found) => morphology(&input(0), found, view, linear)?,
            Primitive::ConvolveMatrix(found) => convolve(&input(0), found, view, linear)?,
            Primitive::DisplacementMap(found) => {
                displacement(&input(0), &input(1), found, place, view, linear)
            }
            Primitive::Tile(_) => return Err(unsupported("a `feTile`")),
            Primitive::Image(_) => return Err(unsupported("a `feImage`")),
            Primitive::Turbulence(_) => return Err(unsupported("a `feTurbulence`")),
            Primitive::DiffuseLighting(_) => return Err(unsupported("a `feDiffuseLighting`")),
            Primitive::SpecularLighting(_) => return Err(unsupported("a `feSpecularLighting`")),
        };
        clip_subregion(
            &mut result,
            &node.subregion,
            &subregions[results.len()],
            place,
            view,
        );
        results.push(Rc::new(result));
    }
    let Some(last) = results.pop() else {
        return Ok(Raster::new(width, height));
    };
    Ok((*last).clone())
}

fn unsupported(what: &str) -> PaintError {
    PaintError::Unsupported {
        what: format!("{what} filter primitive"),
        element: "an SVG".into(),
    }
}

fn clip_subregion(
    result: &mut Raster,
    subregion: &usvg::filtra_types::Subregion,
    bounds: &usvg::filtra_types::Rect,
    place: &Affine,
    view: &View,
) {
    if subregion.x.is_none()
        && subregion.y.is_none()
        && subregion.width.is_none()
        && subregion.height.is_none()
    {
        return;
    }
    let x = f64::from(bounds.x);
    let y = f64::from(bounds.y);
    let w = f64::from(bounds.width);
    let h = f64::from(bounds.height);
    let corners = [(x, y), (x + w, y), (x, y + h), (x + w, y + h)];
    let (mut min_x, mut max_x) = (f64::INFINITY, f64::NEG_INFINITY);
    let (mut min_y, mut max_y) = (f64::INFINITY, f64::NEG_INFINITY);
    for (cx, cy) in corners {
        let point = *place * Point::new(cx, cy);
        min_x = min_x.min(point.x);
        max_x = max_x.max(point.x);
        min_y = min_y.min(point.y);
        max_y = max_y.max(point.y);
    }
    let left = (min_x - view.origin.0).floor() as i32;
    let top = (min_y - view.origin.1).floor() as i32;
    let right = (max_x - view.origin.0).ceil() as i32;
    let bottom = (max_y - view.origin.1).ceil() as i32;
    for y in 0..i32::from(result.height) {
        for x in 0..i32::from(result.width) {
            if x >= left && x < right && y >= top && y < bottom {
                continue;
            }
            if let Some(at) = result.at(x, y) {
                result.data[at..at + 4].fill(0);
            }
        }
    }
}

fn srgb_to_linear(c: f64) -> f64 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(c: f64) -> f64 {
    if c <= 0.0031308 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

fn read_working(raster: &Raster, at: usize, linear: bool) -> [f64; 4] {
    let [r, g, b, a] = raster.pixel(at);
    if linear {
        [srgb_to_linear(r), srgb_to_linear(g), srgb_to_linear(b), a]
    } else {
        [r, g, b, a]
    }
}

fn write_working(raster: &mut Raster, at: usize, color: [f64; 4], linear: bool) {
    let color = if linear {
        [
            linear_to_srgb(color[0].clamp(0.0, 1.0)),
            linear_to_srgb(color[1].clamp(0.0, 1.0)),
            linear_to_srgb(color[2].clamp(0.0, 1.0)),
            color[3],
        ]
    } else {
        color
    };
    raster.set(at, color);
}

fn convert_space(raster: &Raster, to_linear: bool) -> Raster {
    let mut out = raster.clone();
    for (at, pixel) in out.data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let _ = at;
        for channel in &mut pixel[..3] {
            let value = f64::from(*channel) / 255.0;
            let changed = if to_linear {
                srgb_to_linear(value)
            } else {
                linear_to_srgb(value)
            };
            *channel = (changed.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }
    out
}

fn convert_color(color: &Color, opacity: f32, linear: bool) -> [f64; 4] {
    let (r, g, b) = (f64::from(color.r), f64::from(color.g), f64::from(color.b));
    let (r, g, b) = if linear {
        (srgb_to_linear(r), srgb_to_linear(g), srgb_to_linear(b))
    } else {
        (r, g, b)
    };
    [r, g, b, f64::from(color.a) * f64::from(opacity)]
}

fn flood(width: u16, height: u16, found: &Flood, linear: bool) -> Raster {
    let color = convert_color(&found.color, found.opacity, linear);
    let mut out = Raster::new(width, height);
    let written = if linear {
        [
            linear_to_srgb(color[0].clamp(0.0, 1.0)),
            linear_to_srgb(color[1].clamp(0.0, 1.0)),
            linear_to_srgb(color[2].clamp(0.0, 1.0)),
            color[3],
        ]
    } else {
        color
    };
    for pixel in out.data.as_chunks_mut::<4>().0 {
        pixel[0] = (written[0].clamp(0.0, 1.0) * 255.0).round() as u8;
        pixel[1] = (written[1].clamp(0.0, 1.0) * 255.0).round() as u8;
        pixel[2] = (written[2].clamp(0.0, 1.0) * 255.0).round() as u8;
        pixel[3] = (written[3].clamp(0.0, 1.0) * 255.0).round() as u8;
    }
    out
}

fn offset(
    input: &Raster,
    found: &usvg::filtra_types::Offset,
    place: &Affine,
    view: &View,
) -> Raster {
    let (dx, dy) = view.vector(place, f64::from(found.dx), f64::from(found.dy));
    let mut out = Raster::new(input.width, input.height);
    for y in 0..i32::from(out.height) {
        for x in 0..i32::from(out.width) {
            let sample = input.sample(f64::from(x) - dx, f64::from(y) - dy, EdgeMode::None);
            let at = out.at(x, y).unwrap();
            out.set(at, to_straight(sample));
        }
    }
    out
}

fn blur(
    input: &Raster,
    found: &GaussianBlur,
    view: &View,
    linear: bool,
) -> Result<Raster, PaintError> {
    let (sx, sy) = view.blur_signals(f64::from(found.std_dev_x), f64::from(found.std_dev_y))?;
    let working = if linear {
        convert_space(input, true)
    } else {
        input.clone()
    };
    let blurred = spatial_blur(&working, sx, sy);
    Ok(if linear {
        convert_space(&blurred, false)
    } else {
        blurred
    })
}

fn spatial_blur(input: &Raster, sx: f64, sy: f64) -> Raster {
    if sx <= 1e-6 && sy <= 1e-6 {
        return input.clone();
    }
    let (width, height) = (input.width, input.height);
    let mut context = RenderContext::new(width, height);
    let filter = VelloFilter::from_primitive(FilterPrimitive::GaussianBlur {
        std_deviation_x: sx as f32,
        std_deviation_y: sy as f32,
        edge_mode: VelloEdge::None,
    });
    context.push_filter_layer(filter);
    context.set_paint(Brush {
        image: ImageSource::Pixmap(Arc::new(input.to_pixmap())),
        sampler: ImageSampler {
            x_extend: Extend::Pad,
            y_extend: Extend::Pad,
            quality: ImageQuality::Low,
            alpha: 1.0,
        },
    });
    context.set_paint_transform(Affine::IDENTITY);
    context.fill_rect(&Rect::new(0.0, 0.0, f64::from(width), f64::from(height)));
    context.reset_paint_transform();
    context.pop_layer();
    context.flush();
    let mut out = Pixmap::new(width, height);
    context.render(&mut out, &mut Resources::default());
    Raster::from_pixmap(out)
}

fn tint(alpha: &Raster, color: [f64; 4]) -> Raster {
    let mut out = Raster::new(alpha.width, alpha.height);
    for (at, pixel) in out.data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let a = f64::from(alpha.data[at * 4 + 3]) / 255.0 * color[3];
        pixel[0] = (color[0].clamp(0.0, 1.0) * 255.0).round() as u8;
        pixel[1] = (color[1].clamp(0.0, 1.0) * 255.0).round() as u8;
        pixel[2] = (color[2].clamp(0.0, 1.0) * 255.0).round() as u8;
        pixel[3] = (a.clamp(0.0, 1.0) * 255.0).round() as u8;
    }
    out
}

fn drop_shadow(
    input: &Raster,
    found: &DropShadow,
    place: &Affine,
    view: &View,
    linear: bool,
) -> Result<Raster, PaintError> {
    let (sx, sy) = view.blur_signals(f64::from(found.std_dev_x), f64::from(found.std_dev_y))?;
    let color = convert_color(&found.color, found.opacity, linear);
    let shadow = tint(input, color);
    let shadow = spatial_blur(&shadow, sx, sy);
    let (dx, dy) = view.vector(place, f64::from(found.dx), f64::from(found.dy));
    let moved = offset_raw(&shadow, dx, dy);
    let moved = if linear {
        convert_space(&moved, false)
    } else {
        moved
    };
    Ok(composite(
        input,
        &moved,
        &Composite {
            operator: CompositeOperator::Over,
        },
        linear,
    ))
}

fn offset_raw(input: &Raster, dx: f64, dy: f64) -> Raster {
    let mut out = Raster::new(input.width, input.height);
    for y in 0..i32::from(out.height) {
        for x in 0..i32::from(out.width) {
            let sample = input.sample(f64::from(x) - dx, f64::from(y) - dy, EdgeMode::None);
            let at = out.at(x, y).unwrap();
            out.set(at, to_straight(sample));
        }
    }
    out
}

fn color_matrix(input: &Raster, found: &ColorMatrix, linear: bool) -> Raster {
    let matrix: [f64; 20] = match found {
        ColorMatrix::Matrix(values) => values.map(f64::from),
        ColorMatrix::Saturate(s) => {
            let s = f64::from(*s);
            [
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
            ]
        }
        ColorMatrix::HueRotate(degrees) => {
            let (sin, cos) = f64::from(*degrees).to_radians().sin_cos();
            [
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
            ]
        }
        ColorMatrix::LuminanceToAlpha => [
            0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.2125,
            0.7154, 0.0721, 0.0, 0.0,
        ],
    };
    let mut out = Raster::new(input.width, input.height);
    for (at, pixel) in input.data.as_chunks::<4>().0.iter().enumerate() {
        let index = at * 4;
        let input = read_working(input, index, linear);
        let mut result = [0.0; 4];
        for (row, target) in result.iter_mut().enumerate() {
            let base = row * 5;
            *target = matrix[base] * input[0]
                + matrix[base + 1] * input[1]
                + matrix[base + 2] * input[2]
                + matrix[base + 3] * input[3]
                + matrix[base + 4];
        }
        let _ = pixel;
        write_working(&mut out, index, result, linear);
    }
    out
}

fn eval_transfer(function: &TransferFunction, value: f64) -> f64 {
    let value = value.clamp(0.0, 1.0);
    match function {
        TransferFunction::Identity => value,
        TransferFunction::Table(values) => {
            if values.is_empty() {
                value
            } else if values.len() == 1 {
                f64::from(values[0])
            } else {
                let last = values.len() - 1;
                let at = value * last as f64;
                let index = at.floor() as usize;
                if index >= last {
                    f64::from(values[last])
                } else {
                    let part = at - index as f64;
                    f64::from(values[index]) * (1.0 - part) + f64::from(values[index + 1]) * part
                }
            }
        }
        TransferFunction::Discrete(values) => {
            if values.is_empty() {
                0.0
            } else {
                let index = ((value * values.len() as f64).floor() as usize).min(values.len() - 1);
                f64::from(values[index])
            }
        }
        TransferFunction::Linear { slope, intercept } => {
            f64::from(*slope) * value + f64::from(*intercept)
        }
        TransferFunction::Gamma {
            amplitude,
            exponent,
            offset,
        } => f64::from(*amplitude) * value.powf(f64::from(*exponent)) + f64::from(*offset),
    }
}

fn component_transfer(input: &Raster, found: &ComponentTransfer, linear: bool) -> Raster {
    let mut out = Raster::new(input.width, input.height);
    for (at, _) in input.data.as_chunks::<4>().0.iter().enumerate() {
        let index = at * 4;
        let color = read_working(input, index, linear);
        let result = [
            eval_transfer(&found.red, color[0]),
            eval_transfer(&found.green, color[1]),
            eval_transfer(&found.blue, color[2]),
            eval_transfer(&found.alpha, color[3]),
        ];
        write_working(&mut out, index, result, linear);
    }
    out
}

fn composite(source: &Raster, destination: &Raster, found: &Composite, linear: bool) -> Raster {
    let mut out = Raster::new(source.width, source.height);
    for (at, _) in source.data.as_chunks::<4>().0.iter().enumerate() {
        let index = at * 4;
        let s = read_working(source, index, linear);
        let d = read_working(destination, index, linear);
        let result = composite_one(s, d, found.operator);
        write_working(&mut out, index, result, linear);
    }
    out
}

fn composite_rasters(
    source: &Rc<Raster>,
    destination: &Rc<Raster>,
    found: Composite,
    linear: bool,
) -> Raster {
    composite(source, destination, &found, linear)
}

fn composite_one(source: [f64; 4], destination: [f64; 4], operator: CompositeOperator) -> [f64; 4] {
    let premul = |c: [f64; 4]| [c[0] * c[3], c[1] * c[3], c[2] * c[3], c[3]];
    let s = premul(source);
    let d = premul(destination);
    let (sa, da) = (s[3], d[3]);
    let mut out = [0.0; 4];
    match operator {
        CompositeOperator::Over => {
            for i in 0..4 {
                out[i] = s[i] + d[i] * (1.0 - sa);
            }
        }
        CompositeOperator::In => {
            for i in 0..4 {
                out[i] = s[i] * da;
            }
        }
        CompositeOperator::Out => {
            for i in 0..4 {
                out[i] = s[i] * (1.0 - da);
            }
        }
        CompositeOperator::Atop => {
            for i in 0..4 {
                out[i] = s[i] * da + d[i] * (1.0 - sa);
            }
        }
        CompositeOperator::Xor => {
            for i in 0..4 {
                out[i] = s[i] * (1.0 - da) + d[i] * (1.0 - sa);
            }
        }
        CompositeOperator::Lighter => {
            for i in 0..4 {
                out[i] = (s[i] + d[i]).min(1.0);
            }
        }
        CompositeOperator::Arithmetic { k1, k2, k3, k4 } => {
            let (k1, k2, k3, k4) = (f64::from(k1), f64::from(k2), f64::from(k3), f64::from(k4));
            for i in 0..4 {
                out[i] = k1 * s[i] * d[i] + k2 * s[i] + k3 * d[i] + k4;
            }
        }
    }
    let alpha = out[3].clamp(0.0, 1.0);
    if alpha <= 1.0 / 512.0 {
        return [0.0, 0.0, 0.0, 0.0];
    }
    [
        (out[0] / out[3]).clamp(0.0, 1.0),
        (out[1] / out[3]).clamp(0.0, 1.0),
        (out[2] / out[3]).clamp(0.0, 1.0),
        alpha,
    ]
}

fn blend(input: &Raster, backdrop: &Raster, found: &Blend, linear: bool) -> Raster {
    let mut out = Raster::new(input.width, input.height);
    for (at, _) in input.data.as_chunks::<4>().0.iter().enumerate() {
        let index = at * 4;
        let s = read_working(input, index, linear);
        let d = read_working(backdrop, index, linear);
        let mode = found.mode;
        let (sa, da) = (s[3], d[3]);
        let blended = blend_pixel(mode, [d[0], d[1], d[2]], [s[0], s[1], s[2]]);
        let result = if found.no_composite {
            [blended[0], blended[1], blended[2], sa]
        } else {
            let alpha = sa + da - sa * da;
            if alpha <= 1.0 / 512.0 {
                [0.0, 0.0, 0.0, 0.0]
            } else {
                let mut color = [0.0; 3];
                for i in 0..3 {
                    color[i] =
                        ((1.0 - da) * sa * s[i] + (1.0 - sa) * da * d[i] + sa * da * blended[i])
                            / alpha;
                }
                [color[0], color[1], color[2], alpha]
            }
        };
        write_working(&mut out, index, result, linear);
    }
    out
}

fn lum(c: [f64; 3]) -> f64 {
    0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2]
}

fn clip_color(mut c: [f64; 3]) -> [f64; 3] {
    let l = lum(c);
    let n = c[0].min(c[1]).min(c[2]);
    let x = c[0].max(c[1]).max(c[2]);
    if n < 0.0 {
        let k = l / (l - n);
        for one in &mut c {
            *one = l + (*one - l) * k;
        }
    }
    if x > 1.0 {
        let k = (1.0 - l) / (x - l);
        for one in &mut c {
            *one = l + (*one - l) * k;
        }
    }
    c
}

fn set_lum(c: [f64; 3], l: f64) -> [f64; 3] {
    let delta = l - lum(c);
    clip_color([c[0] + delta, c[1] + delta, c[2] + delta])
}

fn sat(c: [f64; 3]) -> f64 {
    c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])
}

fn set_sat(c: [f64; 3], s: f64) -> [f64; 3] {
    let mut sorted = c;
    sorted.sort_by(|a, b| a.total_cmp(b));
    let (min, mid, max) = (sorted[0], sorted[1], sorted[2]);
    if max > min {
        let middle = (mid - min) * s / (max - min);
        let high = s;
        // Put them back in the order of the original channels.
        let mut order = [0usize, 1, 2];
        order.sort_by(|&a, &b| c[a].total_cmp(&c[b]));
        let mut out = [0.0; 3];
        out[order[0]] = 0.0;
        out[order[1]] = middle;
        out[order[2]] = high;
        out
    } else {
        [0.0, 0.0, 0.0]
    }
}

fn blend_pixel(mode: FilterBlend, backdrop: [f64; 3], source: [f64; 3]) -> [f64; 3] {
    match mode {
        FilterBlend::Hue => set_lum(set_sat(source, sat(backdrop)), lum(backdrop)),
        FilterBlend::Saturation => set_lum(set_sat(backdrop, sat(source)), lum(backdrop)),
        FilterBlend::Color => set_lum(source, lum(backdrop)),
        FilterBlend::Luminosity => set_lum(backdrop, lum(source)),
        _ => [
            blend_channel(mode, backdrop[0], source[0]),
            blend_channel(mode, backdrop[1], source[1]),
            blend_channel(mode, backdrop[2], source[2]),
        ],
    }
}

fn blend_channel(mode: FilterBlend, backdrop: f64, source: f64) -> f64 {
    let (b, s) = (backdrop, source);
    match mode {
        FilterBlend::Normal => s,
        FilterBlend::Multiply => b * s,
        FilterBlend::Screen => b + s - b * s,
        FilterBlend::Overlay => hard_light(s, b),
        FilterBlend::Darken => b.min(s),
        FilterBlend::Lighten => b.max(s),
        FilterBlend::ColorDodge => {
            if b <= 0.0 {
                0.0
            } else if s >= 1.0 {
                1.0
            } else {
                (b / (1.0 - s)).min(1.0)
            }
        }
        FilterBlend::ColorBurn => {
            if b >= 1.0 {
                1.0
            } else if s <= 0.0 {
                0.0
            } else {
                1.0 - ((1.0 - b) / s).min(1.0)
            }
        }
        FilterBlend::HardLight => hard_light(b, s),
        FilterBlend::SoftLight => soft_light(b, s),
        FilterBlend::Difference => (b - s).abs(),
        FilterBlend::Exclusion => b + s - 2.0 * b * s,
        FilterBlend::Hue
        | FilterBlend::Saturation
        | FilterBlend::Color
        | FilterBlend::Luminosity => s,
    }
}

fn hard_light(b: f64, s: f64) -> f64 {
    if s <= 0.5 {
        2.0 * b * s
    } else {
        1.0 - 2.0 * (1.0 - b) * (1.0 - s)
    }
}

fn soft_light(b: f64, s: f64) -> f64 {
    if s <= 0.5 {
        b - (1.0 - 2.0 * s) * b * (1.0 - b)
    } else {
        let d = if b <= 0.25 {
            ((16.0 * b - 12.0) * b + 4.0) * b
        } else {
            b.sqrt()
        };
        b + (2.0 * s - 1.0) * (d - b)
    }
}

fn morphology(
    input: &Raster,
    found: &Morphology,
    view: &View,
    linear: bool,
) -> Result<Raster, PaintError> {
    let (sx, sy) = match view.axis {
        Some((sx, sy)) => (sx, sy),
        None => match view.uniform {
            Some(scale) if (found.radius_x - found.radius_y).abs() <= 1e-6 => (scale, scale),
            _ => {
                return Err(PaintError::Unsupported {
                    what: "a rotated `feMorphology`".into(),
                    element: "an SVG".into(),
                });
            }
        },
    };
    let radius_x = (f64::from(found.radius_x) * sx).round().max(0.0) as i32;
    let radius_y = (f64::from(found.radius_y) * sy).round().max(0.0) as i32;
    if radius_x > MAX_KERNEL || radius_y > MAX_KERNEL {
        return Err(unsupported("a wide `feMorphology`"));
    }
    if radius_x == 0 && radius_y == 0 {
        return Ok(input.clone());
    }
    let dilate = found.operator == MorphologyOperator::Dilate;
    let mut premul = Raster::new(input.width, input.height);
    for (at, _) in input.data.as_chunks::<4>().0.iter().enumerate() {
        let index = at * 4;
        let c = read_working(input, index, linear);
        let p = [c[0] * c[3], c[1] * c[3], c[2] * c[3], c[3]];
        for i in 0..4 {
            premul.data[index + i] = (p[i].clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }
    let (width, height) = (input.width, input.height);
    let mut horizontal = Raster::new(width, height);
    for y in 0..i32::from(height) {
        for x in 0..i32::from(width) {
            let mut best = if dilate { [0u8; 4] } else { [255u8; 4] };
            for dx in -radius_x..=radius_x {
                let sx = (x + dx).clamp(0, i32::from(width) - 1) as usize;
                let at = (usize::try_from(y).unwrap() * usize::from(width) + sx) * 4;
                let pixel = &premul.data[at..at + 4];
                for i in 0..4 {
                    if dilate {
                        best[i] = best[i].max(pixel[i]);
                    } else {
                        best[i] = best[i].min(pixel[i]);
                    }
                }
            }
            let at = (usize::try_from(y).unwrap() * usize::from(width)
                + usize::try_from(x).unwrap())
                * 4;
            horizontal.data[at..at + 4].copy_from_slice(&best);
        }
    }
    let mut out = Raster::new(width, height);
    for y in 0..i32::from(height) {
        for x in 0..i32::from(width) {
            let mut best = if dilate { [0u8; 4] } else { [255u8; 4] };
            for dy in -radius_y..=radius_y {
                let sy = (y + dy).clamp(0, i32::from(height) - 1) as usize;
                let at = (sy * usize::from(width) + usize::try_from(x).unwrap()) * 4;
                let pixel = &horizontal.data[at..at + 4];
                for i in 0..4 {
                    if dilate {
                        best[i] = best[i].max(pixel[i]);
                    } else {
                        best[i] = best[i].min(pixel[i]);
                    }
                }
            }
            let at = (usize::try_from(y).unwrap() * usize::from(width)
                + usize::try_from(x).unwrap())
                * 4;
            let premul = [
                f64::from(best[0]) / 255.0,
                f64::from(best[1]) / 255.0,
                f64::from(best[2]) / 255.0,
                f64::from(best[3]) / 255.0,
            ];
            let alpha = premul[3];
            let straight = if alpha <= 1.0 / 512.0 {
                [0.0; 4]
            } else {
                [
                    premul[0] / alpha,
                    premul[1] / alpha,
                    premul[2] / alpha,
                    alpha,
                ]
            };
            write_working(&mut out, at, straight, linear);
        }
    }
    Ok(out)
}

fn convolve(
    input: &Raster,
    found: &ConvolveMatrix,
    view: &View,
    linear: bool,
) -> Result<Raster, PaintError> {
    let (order_x, order_y) = (found.order_x as i32, found.order_y as i32);
    if order_x <= 0 || order_y <= 0 || order_x > MAX_KERNEL || order_y > MAX_KERNEL {
        return Err(unsupported("a large `feConvolveMatrix`"));
    }
    let expected = (order_x * order_y) as usize;
    if found.kernel.len() != expected {
        return Err(unsupported("a `feConvolveMatrix` with a wrong kernel"));
    }
    let divisor = match found.divisor {
        Some(value) if value != 0.0 => f64::from(value),
        Some(_) => 1.0,
        None => {
            let sum: f64 = found.kernel.iter().map(|&one| f64::from(one)).sum();
            if sum == 0.0 { 1.0 } else { sum }
        }
    };
    let bias = f64::from(found.bias);
    let target_x = found.target_x.unwrap_or(order_x / 2);
    let target_y = found.target_y.unwrap_or(order_y / 2);
    let _ = view;
    let mut out = Raster::new(input.width, input.height);
    for y in 0..i32::from(input.height) {
        for x in 0..i32::from(input.width) {
            let mut sum = [0.0; 4];
            for ky in 0..order_y {
                for kx in 0..order_x {
                    let weight = f64::from(found.kernel[(ky * order_x + kx) as usize]);
                    let sx = x + kx - target_x;
                    let sy = y + ky - target_y;
                    let sample = input.sample(f64::from(sx), f64::from(sy), found.edge_mode);
                    let sample = if linear {
                        // `sample` is premultiplied; convert RGB after removing alpha.
                        let a = sample[3];
                        if a <= 1.0 / 512.0 {
                            sample
                        } else {
                            let r = srgb_to_linear(sample[0] / a) * a;
                            let g = srgb_to_linear(sample[1] / a) * a;
                            let b = srgb_to_linear(sample[2] / a) * a;
                            [r, g, b, a]
                        }
                    } else {
                        sample
                    };
                    for i in 0..4 {
                        sum[i] += sample[i] * weight;
                    }
                }
            }
            let at = out.at(x, y).unwrap();
            let original = input.pixel(at);
            let alpha = if found.preserve_alpha {
                original[3]
            } else {
                (sum[3] / divisor + bias).clamp(0.0, 1.0)
            };
            let premul = [
                sum[0] / divisor + bias,
                sum[1] / divisor + bias,
                sum[2] / divisor + bias,
            ];
            let mut result = [0.0; 4];
            for i in 0..3 {
                result[i] = if alpha > 1.0 / 512.0 {
                    (premul[i] / alpha).clamp(0.0, 1.0)
                } else {
                    0.0
                };
            }
            if linear {
                result[0] = linear_to_srgb(result[0]);
                result[1] = linear_to_srgb(result[1]);
                result[2] = linear_to_srgb(result[2]);
            }
            result[3] = alpha;
            out.set(at, result);
        }
    }
    Ok(out)
}

fn displacement(
    input: &Raster,
    map: &Raster,
    found: &DisplacementMap,
    place: &Affine,
    view: &View,
    linear: bool,
) -> Raster {
    let channel = |color: [f64; 4], at: ColorChannel| match at {
        ColorChannel::R => color[0],
        ColorChannel::G => color[1],
        ColorChannel::B => color[2],
        ColorChannel::A => color[3],
    };
    let scale = f64::from(found.scale);
    let mut out = Raster::new(input.width, input.height);
    for y in 0..i32::from(input.height) {
        for x in 0..i32::from(input.width) {
            let index = map.at(x, y).unwrap();
            let m = read_working(map, index, linear);
            let dx = scale * (channel(m, found.x_channel) - 0.5);
            let dy = scale * (channel(m, found.y_channel) - 0.5);
            let (dx, dy) = view.vector(place, dx, dy);
            let sample = input.sample(f64::from(x) + dx, f64::from(y) + dy, EdgeMode::None);
            let at = out.at(x, y).unwrap();
            out.set(at, to_straight(sample));
        }
    }
    out
}
