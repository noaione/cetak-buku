//! MathML: uses the vendored `formulary` crate to lay out a `<math>` subtree.

use std::collections::HashMap;
use std::fmt::Write;
use std::rc::Rc;
use std::sync::Arc;

use crate::Files;
use crate::PaintError;
use crate::css::FontFace;
use crate::doc::{Document, Kind};
use crate::font::{Face, Fonts, TextKind};
use crate::style::{
    BlendMode, BorderStyle, BoxSizing, Case, Display, Length, LineHeight, Position, Property,
    Style, Styles, TextDirection, Unit, Visibility, px,
};

/// A laid out formula, in CSS pixels, with its baseline at `y = 0` before painting.
pub struct Math {
    /// The primary MATH face, then any fallback faces used by tokens.
    pub faces: Vec<Arc<Face>>,
    pub width: f64,
    pub ascent: f64,
    pub descent: f64,
    pub items: Vec<Item>,
    pub words: Vec<MathWord>,
    pub root_style: Rc<Style>,
}

/// A token of the formula, for `Page::words`.
pub struct MathWord {
    pub text: String,
    pub x: f64,
    /// From the baseline of the formula, down.
    pub baseline: f64,
    pub width: f64,
    pub size: f64,
    pub face: u8,
}

impl Math {
    pub fn height(&self) -> f64 {
        self.ascent + self.descent
    }
}

/// One thing that a formula draws.
pub enum Item {
    Glyph {
        glyph: u32,
        face: u8,
        x: f64,
        y: f64,
        size: f64,
        advance: f64,
        color: Option<[u8; 4]>,
        mirrored: bool,
    },
    Rule {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        color: Option<[u8; 4]>,
    },
    Border {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        color: Option<[u8; 4]>,
        style: crate::style::BorderStyle,
    },
    Background {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        color: [u8; 4],
    },
    Group {
        style: Rc<Style>,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        shadow: bool,
        decoration: bool,
        items: Vec<Item>,
    },
}

/// A face selection for one MathML element, or one inherited by its subtree.
struct FaceSpec {
    glyph: Arc<Face>,
    math: Arc<Face>,
    stack: Vec<Arc<Face>>,
    style: Style,
    language: String,
    flows: bool,
}

/// The XML writer and face list for one formula.
struct Builder<'a, 'b, 'c> {
    fonts: &'a Fonts,
    css_faces: &'a [FontFace],
    files: &'a Files<'b>,
    first_lines: &'c HashMap<usize, Rc<Style>>,
    flows: bool,
    root_font_size: f64,
    root_line_height: f64,
    specs: Vec<FaceSpec>,
    effects: Vec<Style>,
}

impl Builder<'_, '_, '_> {
    fn select_face(&mut self, style: &Style, language: &str) -> Result<usize, PaintError> {
        if let Some(index) = self.specs.iter().position(|spec| {
            spec.language == language && spec.flows == self.flows && spec.style == *style
        }) {
            return Ok(index);
        }
        let kind = TextKind {
            language,
            flows: self.flows,
        };
        let (glyph, math, stack) =
            self.fonts
                .math_faces(style, kind, self.css_faces, self.files)?;
        if let Some(index) = self.specs.iter().position(|spec| {
            spec.language == language
                && spec.flows == self.flows
                && same_face(&spec.glyph, &glyph)
                && same_face(&spec.math, &math)
                && spec.stack.len() == stack.len()
                && spec
                    .stack
                    .iter()
                    .zip(&stack)
                    .all(|(one, other)| same_face(one, other))
                && spec.style.font_family == style.font_family
                && spec.style.font_weight == style.font_weight
                && spec.style.font_style == style.font_style
                && spec.style.font_stretch == style.font_stretch
                && spec.style.font_size == style.font_size
        }) {
            return Ok(index);
        }
        self.specs.push(FaceSpec {
            glyph,
            math,
            stack,
            style: style.clone(),
            language: language.to_owned(),
            flows: self.flows,
        });
        Ok(self.specs.len() - 1)
    }
}

fn same_face(one: &Arc<Face>, other: &Arc<Face>) -> bool {
    Arc::ptr_eq(one, other) || one.same_face(other)
}

fn add_face(faces: &mut Vec<Arc<Face>>, face: Arc<Face>) -> Result<u8, PaintError> {
    if let Some(at) = faces.iter().position(|one| same_face(one, &face)) {
        return Ok(at as u8);
    }
    if faces.len() > usize::from(u8::MAX) {
        return Err(PaintError::Font(
            "a formula has more than 256 font faces".into(),
        ));
    }
    faces.push(face);
    Ok((faces.len() - 1) as u8)
}

/// Lays out the `<math>` element at `node` at `size` pixels. A CSS
/// `font-family` on a descendant selects its own face from the page stack,
/// inherited through its MathML subtree.
#[allow(clippy::too_many_arguments)]
pub fn of<'a, 'b, 'c>(
    document: &Document,
    styles: &Styles,
    node: usize,
    fonts: &'a Fonts,
    css_faces: &'a [FontFace],
    files: &'a Files<'b>,
    first_lines: &'c HashMap<usize, Rc<Style>>,
    kind: TextKind,
    size: f64,
) -> Result<Math, PaintError> {
    let root_style = styles
        .get(node)
        .and_then(Option::as_deref)
        .cloned()
        .unwrap_or_default();
    let (glyph, math, stack) = fonts.math_faces(&root_style, kind, css_faces, files)?;
    let root_line = line_height_px(&root_style, &glyph);
    let page_root = styles
        .first()
        .and_then(Option::as_deref)
        .cloned()
        .unwrap_or_default();
    let mut builder = Builder {
        fonts,
        css_faces,
        files,
        first_lines,
        flows: kind.flows,
        root_font_size: page_root.em(),
        root_line_height: root_line,
        specs: vec![FaceSpec {
            glyph,
            math,
            stack,
            style: root_style.clone(),
            language: kind.language.to_owned(),
            flows: kind.flows,
        }],
        effects: Vec::new(),
    };
    let markup = markup(document, styles, node, &mut builder)?;
    let tree = formulary::parse(&markup)
        .map_err(|error| PaintError::Math(format!("{error} in {}", document.tag(node))))?;
    if tree.has_arabic_text() {
        return Err(PaintError::Unsupported {
            what: "Arabic text in MathML".into(),
            element: document.tag(node),
        });
    }

    let specs = std::mem::take(&mut builder.specs);
    let effects = std::mem::take(&mut builder.effects);
    let mut missing = vec![Vec::new(); specs.len()];
    collect_missing(&tree.children, 0, &specs, &mut missing);

    let mut faces: Vec<Arc<Face>> = Vec::new();
    let mut primary_ids = Vec::with_capacity(specs.len());
    for spec in &specs {
        primary_ids.push(add_face(&mut faces, Arc::clone(&spec.glyph))?);
    }
    let mut fallbacks: Vec<Vec<(u8, Arc<Face>)>> = vec![Vec::new(); specs.len()];
    for (index, spec) in specs.iter().enumerate() {
        for &letter in &missing[index] {
            let found = spec
                .stack
                .iter()
                .find(|one| one.has(letter))
                .cloned()
                .or_else(|| {
                    (spec.math.has(letter) && !same_face(&spec.math, &spec.glyph))
                        .then(|| Arc::clone(&spec.math))
                })
                .or_else(|| {
                    fonts.other(
                        letter,
                        &spec.style,
                        TextKind {
                            language: &spec.language,
                            flows: spec.flows,
                        },
                    )
                })
                .filter(|one| one.has(letter))
                .ok_or_else(|| {
                    PaintError::Font(format!(
                        "no math glyph has `{letter}` (U+{:04X}) in {}",
                        u32::from(letter),
                        document.tag(node)
                    ))
                })?;
            let id = add_face(&mut faces, Arc::clone(&found))?;
            if !fallbacks[index].iter().any(|(one, _)| *one == id) {
                fallbacks[index].push((id, found));
            }
        }
    }

    let mut math_fonts = Vec::with_capacity(specs.len());
    for (index, spec) in specs.iter().enumerate() {
        let primary_id = primary_ids[index];
        let glyph = &faces[usize::from(primary_id)];
        let glyph_data = glyph.data().ok_or_else(|| {
            PaintError::Font(format!(
                "the font of {} has no font file bytes",
                document.tag(node)
            ))
        })?;
        let math_data = spec.math.data().ok_or_else(|| {
            PaintError::Font(format!(
                "the math font of {} has no font file bytes",
                document.tag(node)
            ))
        })?;
        let mut fallback_refs = Vec::with_capacity(fallbacks[index].len());
        for (id, _) in &fallbacks[index] {
            let face = &faces[usize::from(*id)];
            let data = face.data().ok_or_else(|| {
                PaintError::Font(format!(
                    "a fallback font of {} has no font file bytes",
                    document.tag(node)
                ))
            })?;
            fallback_refs.push((*id, data, face.face_index()));
        }
        let font = formulary::MathFont::with_math_face_ids(
            glyph_data,
            glyph.face_index(),
            math_data,
            spec.math.face_index(),
            primary_id,
            &fallback_refs,
        )
        .map_err(|error| {
            PaintError::Font(format!(
                "the math font of {} has no MATH table: {error}",
                document.tag(node)
            ))
        })?;
        math_fonts.push(font);
    }

    let laid = formulary::layout_with_fonts(
        &tree,
        &math_fonts,
        &formulary::LayoutOptions {
            font_size: size.max(0.0) as f32,
        },
    );
    let color = |one: formulary::Color| Some([one.r, one.g, one.b, one.a]);
    let items = convert_items(laid.items, &effects, &color);
    let items = merge_backgrounds(items);
    Ok(Math {
        faces,
        width: f64::from(laid.width).max(0.0),
        ascent: f64::from(laid.ascent).max(0.0),
        descent: f64::from(laid.descent).max(0.0),
        items,
        root_style: Rc::new(root_style),
        words: laid
            .words
            .into_iter()
            .map(|word| MathWord {
                text: word.text,
                x: f64::from(word.x),
                baseline: f64::from(word.y),
                width: f64::from(word.width),
                size: f64::from(word.size),
                face: word.face,
            })
            .collect(),
    })
}

fn convert_items(
    items: Vec<formulary::Item>,
    effects: &[Style],
    color: &impl Fn(formulary::Color) -> Option<[u8; 4]>,
) -> Vec<Item> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        match item {
            formulary::Item::Glyph {
                id,
                x,
                y,
                size,
                advance,
                color: ink,
                mirrored,
            } => out.push(Item::Glyph {
                glyph: u32::from(id.0),
                face: id.face(),
                x: f64::from(x),
                y: f64::from(y),
                size: f64::from(size),
                advance: f64::from(advance),
                color: ink.and_then(color),
                mirrored,
            }),
            formulary::Item::Rule {
                x,
                y,
                w,
                h,
                color: ink,
            } => out.push(Item::Rule {
                x: f64::from(x),
                y: f64::from(y),
                width: f64::from(w),
                height: f64::from(h),
                color: ink.and_then(color),
            }),
            formulary::Item::Border {
                x,
                y,
                w,
                h,
                color: ink,
                style,
            } => out.push(Item::Border {
                x: f64::from(x),
                y: f64::from(y),
                width: f64::from(w),
                height: f64::from(h),
                color: ink.and_then(color),
                style: match style {
                    formulary::ast::LineStyle::Solid => BorderStyle::Solid,
                    formulary::ast::LineStyle::Dashed => BorderStyle::Dashed,
                    formulary::ast::LineStyle::Dotted => BorderStyle::Dotted,
                    formulary::ast::LineStyle::Double => BorderStyle::Double,
                    formulary::ast::LineStyle::Inset => BorderStyle::Inset,
                    formulary::ast::LineStyle::Outset => BorderStyle::Outset,
                    formulary::ast::LineStyle::Groove => BorderStyle::Groove,
                    formulary::ast::LineStyle::Ridge => BorderStyle::Ridge,
                },
            }),
            formulary::Item::Background {
                x,
                y,
                w,
                h,
                color: ink,
            } => out.push(Item::Background {
                x: f64::from(x),
                y: f64::from(y),
                width: f64::from(w),
                height: f64::from(h),
                color: [ink.r, ink.g, ink.b, ink.a],
            }),
            formulary::Item::Group {
                effect,
                x,
                y,
                width,
                height,
                shadow,
                decoration,
                items,
            } => {
                if let Some(style) = effects.get(effect) {
                    out.push(Item::Group {
                        style: Rc::new(style.clone()),
                        x: f64::from(x),
                        y: f64::from(y),
                        width: f64::from(width),
                        height: f64::from(height),
                        shadow,
                        decoration,
                        items: convert_items(items, effects, color),
                    });
                }
            }
            _ => {}
        }
    }
    out
}

fn css_length(length: Length) -> Option<String> {
    match length.unit {
        Unit::Px => Some(format!("{}px", length.value)),
        Unit::Percent => Some(format!("{}%", length.value * 100.0)),
        _ => None,
    }
}

fn line_height_px(style: &Style, face: &Face) -> f64 {
    match style.line_height {
        LineHeight::Normal => {
            let metrics = face.metrics(style.em());
            metrics.ascent + metrics.descent + metrics.gap
        }
        LineHeight::Times(times) => style.em() * times,
        LineHeight::Is(length) => length.of(style.em()),
    }
}

/// Writes the `<math>` subtree as XML for `formulary::parse`, carrying the CSS that the
/// surrounding page applies to its elements as MathML attributes.
fn markup<'a, 'b, 'c>(
    document: &Document,
    styles: &Styles,
    node: usize,
    builder: &mut Builder<'a, 'b, 'c>,
) -> Result<String, PaintError> {
    let mut out = String::new();
    write_node(document, styles, node, true, 0, &mut out, builder)?;
    Ok(out)
}

fn has_any(style: &Style, properties: &[Property]) -> bool {
    properties.iter().any(|&one| style.specified(one))
}

fn transformed(text: &str, case: Case) -> String {
    match case {
        Case::None => text.to_owned(),
        Case::Uppercase => text.to_uppercase(),
        Case::Lowercase => text.to_lowercase(),
        Case::Capitalize => {
            let mut upper = true;
            text.chars()
                .map(|one| {
                    if one.is_alphabetic() {
                        let found = if upper {
                            one.to_uppercase().next().unwrap_or(one)
                        } else {
                            one
                        };
                        upper = false;
                        found
                    } else {
                        upper = one.is_whitespace();
                        one
                    }
                })
                .collect()
        }
    }
}

fn math_size(text: &str, inherited: f64) -> Option<f64> {
    let text = text.trim();
    if let Some(percent) = text.strip_suffix('%') {
        let value: f64 = percent.trim().parse().ok()?;
        return Some(inherited * value / 100.0);
    }
    if let Some(em) = text.strip_suffix("em") {
        let value: f64 = em.trim().parse().ok()?;
        return Some(inherited * value);
    }
    if let Some(px) = text.strip_suffix("px") {
        let value: f64 = px.trim().parse().ok()?;
        return Some(value);
    }
    None
}

fn math_effects(style: &Style) -> bool {
    style.opacity != 1.0
        || style.has_transform()
        || !style.filter.is_empty()
        || style.mix_blend_mode != BlendMode::Normal
        || style.isolated
        || style.clip_path.is_some()
        || !style.mask_image.is_empty()
        || style.mask_box_image.is_some()
        || style.box_reflect.is_some()
        || !style.background_image.is_empty()
        || !style.box_shadow.is_empty()
        || style.is_round()
        || !matches!(style.outline_style, BorderStyle::None | BorderStyle::Hidden)
}

fn write_node<'a, 'b, 'c>(
    document: &Document,
    styles: &Styles,
    node: usize,
    is_root: bool,
    parent_face: usize,
    out: &mut String,
    builder: &mut Builder<'a, 'b, 'c>,
) -> Result<(), PaintError> {
    match &document.nodes[node].kind {
        Kind::Text(text) => {
            escape(text, out);
            Ok(())
        }
        Kind::Element(element) => {
            if element.is_generated() && element.name != "::first-letter" {
                return Ok(());
            }
            let style = styles.get(node).map(Option::as_deref);
            if !is_root && style == Some(None) {
                return Ok(());
            }
            let style = style.flatten().cloned().unwrap_or_default();
            if !is_root && style.display == Display::None {
                return Ok(());
            }
            let face = if is_root {
                0
            } else if style.specified(Property::FontFamily) {
                builder.select_face(&style, document.language(node).unwrap_or(""))?
            } else {
                parent_face
            };
            let parent = document.nodes[node].parent;
            let parent_style = parent
                .and_then(|parent| styles.get(parent))
                .and_then(Option::as_deref)
                .cloned()
                .unwrap_or_default();
            let color = style.rgba(style.color);
            let parent_color = parent_style.rgba(parent_style.color);
            let has_color = style.specified(Property::Color)
                || (color != parent_color && element.get("mathcolor").is_none());
            let background = style.rgba(style.background_color);
            // A CSS background on the root <math> is the ordinary box model
            // around the formula, which the page layout already paints. Its
            // presentation attribute stays in the formula.
            let root_background = is_root && style.specified(Property::BackgroundColor);
            let has_background = style.specified(Property::BackgroundColor) && !is_root;
            let size = style.em();
            let has_size = style.specified(Property::FontSize);
            let line = line_height_px(&style, &builder.specs[face].glyph);
            let parent_line = line_height_px(&parent_style, &builder.specs[parent_face].glyph);

            // Computed CSS that formulary understands, as a compact style
            // string. Box geometry belongs to the surrounding page for the
            // root <math> element itself.
            let mut css = String::new();
            let mut put = |name: &str, value: String| {
                use std::fmt::Write as _;
                let _ = write!(css, "{name}:{value};");
            };
            let own_shadow =
                !style.text_shadow.is_empty() && style.text_shadow != parent_style.text_shadow;
            let own_decoration = style.text_decoration.iter().any(|&line| line);
            if !is_root && (math_effects(&style) || own_shadow || own_decoration) {
                let id = builder.effects.len();
                let mut effect_style = style.clone();
                if !style.specified(Property::BackgroundColor)
                    && let Some(attr) = element.get("mathbackground")
                    && let Some(found) = crate::css::color_value(attr)
                {
                    effect_style.background_color = found;
                }
                if !style.specified(Property::Color)
                    && let Some(attr) = element.get("mathcolor")
                    && let Some(found) = crate::css::color_value(attr)
                {
                    effect_style.color = found;
                }
                if !style.specified(Property::FontSize)
                    && let Some(attr) = element.get("mathsize")
                    && let Some(size) = math_size(attr, style.em())
                {
                    effect_style.font_size = px(size);
                }
                builder.effects.push(effect_style);
                put("--math-effect", id.to_string());
                if own_shadow {
                    put("--math-shadow", "1".into());
                }
                if own_decoration {
                    put("--math-decoration", "1".into());
                }
            }
            if is_root {
                put("line-height", format!("{line}px"));
                put("--math-rem", format!("{}px", builder.root_font_size));
                put("--math-rlh", format!("{}px", builder.root_line_height));
            } else if (line - parent_line).abs() > 0.001 {
                put("line-height", format!("{line}px"));
            }
            if !is_root {
                let pad_props = [
                    Property::PaddingTop,
                    Property::PaddingRight,
                    Property::PaddingBottom,
                    Property::PaddingLeft,
                ];
                let padding = style.padding(0.0);
                if has_any(&style, &pad_props) || padding.iter().any(|&one| one > 0.0) {
                    put(
                        "padding",
                        format!(
                            "{}px {}px {}px {}px",
                            padding[0], padding[1], padding[2], padding[3]
                        ),
                    );
                }
                let margin_props = [
                    Property::MarginTop,
                    Property::MarginRight,
                    Property::MarginBottom,
                    Property::MarginLeft,
                ];
                let margins = style
                    .margin()
                    .map(|one| one.map_or(0.0, |length| length.of(0.0)));
                if has_any(&style, &margin_props) || margins.iter().any(|&one| one > 0.0) {
                    put(
                        "margin",
                        format!(
                            "{}px {}px {}px {}px",
                            margins[0], margins[1], margins[2], margins[3]
                        ),
                    );
                }
                let widths = style.border();
                let colors = [
                    style.rgba(style.border_top_color),
                    style.rgba(style.border_right_color),
                    style.rgba(style.border_bottom_color),
                    style.rgba(style.border_left_color),
                ];
                let names = ["top", "right", "bottom", "left"];
                let border_styles = style.border_styles();
                for (at, side) in names.iter().enumerate() {
                    if widths[at] > 0.0 {
                        put(&format!("border-{side}-width"), format!("{}px", widths[at]));
                        let kind = match border_styles[at] {
                            crate::style::BorderStyle::Dashed => "dashed",
                            crate::style::BorderStyle::Dotted => "dotted",
                            crate::style::BorderStyle::Double => "double",
                            crate::style::BorderStyle::Inset => "inset",
                            crate::style::BorderStyle::Outset => "outset",
                            crate::style::BorderStyle::Groove => "groove",
                            crate::style::BorderStyle::Ridge => "ridge",
                            _ => "solid",
                        };
                        put(&format!("border-{side}-style"), kind.into());
                        let c = colors[at];
                        put(
                            &format!("border-{side}-color"),
                            format!("#{:02x}{:02x}{:02x}{:02x}", c[0], c[1], c[2], c[3]),
                        );
                    }
                }
                let mut width = style
                    .width
                    .and_then(|length| (!length.has_part()).then(|| length.of(0.0)));
                let mut height = style
                    .height
                    .and_then(|length| (!length.has_part()).then(|| length.of(0.0)));
                if style.box_sizing == BoxSizing::Border {
                    let horizontal = widths[1] + widths[3] + padding[1] + padding[3];
                    let vertical = widths[0] + widths[2] + padding[0] + padding[2];
                    width = width.map(|one| (one - horizontal).max(0.0));
                    height = height.map(|one| (one - vertical).max(0.0));
                }
                if style.specified(Property::Width)
                    && let Some(value) = width
                {
                    put("width", format!("{value}px"));
                }
                if style.specified(Property::Height)
                    && let Some(value) = height
                {
                    put("height", format!("{value}px"));
                }
                if let Some(width) = style.width
                    && style.specified(Property::Width)
                    && width.unit == Unit::Percent
                {
                    put("width", format!("{}%", width.value * 100.0));
                }
                if let Some(height) = style.height
                    && style.specified(Property::Height)
                    && height.unit == Unit::Percent
                {
                    put("height", format!("{}%", height.value * 100.0));
                }
                match style.position {
                    Position::Relative => put("position", "relative".into()),
                    Position::Absolute | Position::Fixed => put("position", "absolute".into()),
                    _ => {}
                }
                for (name, value) in [
                    ("left", style.left),
                    ("right", style.right),
                    ("top", style.top),
                    ("bottom", style.bottom),
                ] {
                    if let Some(length) = value
                        && let Some(text) = css_length(length)
                    {
                        put(name, text);
                    }
                }
            }
            if style.visibility != Visibility::Visible
                || (parent_style.visibility != Visibility::Visible
                    && style.specified(Property::Visibility))
                || (style.specified(Property::Visibility)
                    && style.visibility == Visibility::Visible
                    && parent_style.visibility != Visibility::Visible)
            {
                let value = match style.visibility {
                    Visibility::Visible => "visible",
                    Visibility::Hidden => "hidden",
                    Visibility::Collapse => "collapse",
                };
                put("visibility", value.into());
            }
            if let Some(math_style) = style.math_style {
                put(
                    "math-style",
                    match math_style {
                        crate::style::MathStyle::Normal => "normal",
                        crate::style::MathStyle::Compact => "compact",
                    }
                    .into(),
                );
            }
            if let Some(math_shift) = style.math_shift {
                put(
                    "math-shift",
                    match math_shift {
                        crate::style::MathShift::Normal => "normal",
                        crate::style::MathShift::Compact => "compact",
                    }
                    .into(),
                );
            }
            if let Some(depth) = style.math_depth {
                match depth {
                    crate::style::MathDepth::AutoAdd => {}
                    crate::style::MathDepth::Add(n) => put("math-depth", format!("add({n})")),
                    crate::style::MathDepth::Value(n) => put("math-depth", n.to_string()),
                }
            }

            let emit_dir = if style.specified(Property::TextDirection)
                || style.direction != parent_style.direction
            {
                Some(if style.direction == TextDirection::Rtl {
                    "rtl"
                } else {
                    "ltr"
                })
            } else if style.direction == TextDirection::Rtl
                && element
                    .get("dir")
                    .is_none_or(|one| !one.eq_ignore_ascii_case("rtl"))
            {
                Some("rtl")
            } else {
                None
            };

            let tag = if element.name == "::first-letter" {
                "span"
            } else {
                element.name.as_str()
            };
            let _ = write!(out, "<{tag}");
            for (name, value) in &element.attributes {
                // Namespaces and prefixed attributes that are not the built-in XML ones would make
                // `roxmltree` fail unless they were declared. MathML Core does not use them.
                if name
                    .strip_prefix("xmlns")
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with(':'))
                    || name.contains(':') && !name.starts_with("xml:")
                    || name == "style"
                    || name == "data-cetak-face"
                    || (emit_dir.is_some() && name == "dir")
                {
                    continue;
                }
                if (has_color && name == "mathcolor")
                    || ((has_background || root_background) && name == "mathbackground")
                    || (has_size && name == "mathsize")
                {
                    continue;
                }
                let _ = write!(out, " {name}=\"");
                escape(value, out);
                out.push('"');
            }
            if let Some(dir) = emit_dir {
                let _ = write!(out, " dir=\"{dir}\"");
            }
            if face != parent_face {
                let _ = write!(out, " data-cetak-face=\"{face}\"");
            }
            if has_color {
                if color[3] == 255 {
                    let _ = write!(
                        out,
                        " mathcolor=\"#{:02x}{:02x}{:02x}\"",
                        color[0], color[1], color[2]
                    );
                } else {
                    let _ = write!(
                        out,
                        " mathcolor=\"#{:02x}{:02x}{:02x}{:02x}\"",
                        color[0], color[1], color[2], color[3]
                    );
                }
            }
            if has_background {
                let _ = write!(
                    out,
                    " mathbackground=\"#{:02x}{:02x}{:02x}{:02x}\"",
                    background[0], background[1], background[2], background[3]
                );
            }
            if has_size {
                let _ = write!(out, " mathsize=\"{size}px\"");
            }
            if !css.is_empty() {
                let _ = write!(out, " style=\"");
                escape(&css, out);
                out.push('"');
            }
            out.push('>');
            let children = &document.nodes[node].children;
            let br_at = children
                .iter()
                .position(|&child| document.element(child).is_some_and(|one| one.name == "br"));
            let first_line = builder
                .first_lines
                .get(&node)
                .map(|fl| fl.rgba(fl.background_color));
            let write_child =
                |child: usize, out: &mut String, builder: &mut Builder| -> Result<(), PaintError> {
                    match &document.nodes[child].kind {
                        Kind::Text(text) => {
                            let mapped = transformed(text, style.text_transform.case);
                            escape(&mapped, out);
                        }
                        _ => write_node(document, styles, child, false, face, out, builder)?,
                    }
                    Ok(())
                };
            if let (Some(color), Some(br_at)) = (first_line.filter(|color| color[3] > 0), br_at) {
                let _ = write!(
                    out,
                    "<span mathbackground=\"#{:02x}{:02x}{:02x}{:02x}\">",
                    color[0], color[1], color[2], color[3]
                );
                for &child in &children[..br_at] {
                    write_child(child, out, builder)?;
                }
                out.push_str("</span>");
                for &child in &children[br_at..] {
                    write_child(child, out, builder)?;
                }
            } else {
                for &child in children {
                    write_child(child, out, builder)?;
                }
            }
            let _ = write!(out, "</{tag}>");
            Ok(())
        }
    }
}

/// Every token character that each selected face does not have (deduplicated).
fn collect_missing(
    nodes: &[formulary::ast::Node],
    face: usize,
    specs: &[FaceSpec],
    out: &mut [Vec<char>],
) {
    for node in nodes {
        collect_node_missing(node, face, specs, out);
    }
}

fn collect_node_missing(
    node: &formulary::ast::Node,
    face: usize,
    specs: &[FaceSpec],
    out: &mut [Vec<char>],
) {
    use formulary::ast::Node;
    let add_text = |text: &str, out: &mut [Vec<char>]| {
        for letter in text.chars() {
            if !letter.is_whitespace()
                && !letter.is_control()
                && !specs[face].glyph.has(letter)
                && !out[face].contains(&letter)
            {
                out[face].push(letter);
            }
        }
    };
    match node {
        Node::Break => {}
        Node::Identifier { text, .. }
        | Node::Number { text, .. }
        | Node::Text { text, .. }
        | Node::String { text, .. }
        | Node::Operator { text, .. } => add_text(text, out),
        Node::Row(children)
        | Node::FracFallback(children)
        | Node::Sqrt(children)
        | Node::Phantom(children)
        | Node::Padded { children, .. } => collect_missing(children, face, specs, out),
        Node::Styled { styles, children } => {
            let next = styles
                .face
                .filter(|&next| next < specs.len())
                .unwrap_or(face);
            collect_missing(children, next, specs, out);
        }
        Node::Frac { num, den, .. } => {
            collect_node_missing(num, face, specs, out);
            collect_node_missing(den, face, specs, out);
        }
        Node::Scripts { base, sub, sup } => {
            collect_node_missing(base, face, specs, out);
            if let Some(sub) = sub {
                collect_node_missing(sub, face, specs, out);
            }
            if let Some(sup) = sup {
                collect_node_missing(sup, face, specs, out);
            }
        }
        Node::MultiScripts { base, post, pre } => {
            collect_node_missing(base, face, specs, out);
            for (sub, sup) in post.iter().chain(pre) {
                if let Some(sub) = sub {
                    collect_node_missing(sub, face, specs, out);
                }
                if let Some(sup) = sup {
                    collect_node_missing(sup, face, specs, out);
                }
            }
        }
        Node::Root { base, index } => {
            collect_node_missing(base, face, specs, out);
            collect_node_missing(index, face, specs, out);
        }
        Node::UnderOver {
            base, under, over, ..
        } => {
            collect_node_missing(base, face, specs, out);
            if let Some(under) = under {
                collect_node_missing(under, face, specs, out);
            }
            if let Some(over) = over {
                collect_node_missing(over, face, specs, out);
            }
        }
        Node::Table { rows, .. } => {
            for row in rows {
                for cell in row {
                    collect_node_missing(&cell.content, face, specs, out);
                }
            }
        }
        Node::Space { .. } => {}
    }
}

/// Merge touching same-color background rectangles into their exact union.
/// Painting adjacent vector rectangles separately would composite their
/// shared antialiased edge twice (or lose coverage) along fractional pixels.
fn merge_backgrounds(mut items: Vec<Item>) -> Vec<Item> {
    let near = |one: f64, other: f64| (one - other).abs() < 1e-3;
    let mut at = 0;
    while at + 1 < items.len() {
        let merged = match (&items[at], &items[at + 1]) {
            (
                &Item::Background {
                    x: ax,
                    y: ay,
                    width: aw,
                    height: ah,
                    color: ac,
                },
                &Item::Background {
                    x: bx,
                    y: by,
                    width: bw,
                    height: bh,
                    color: bc,
                },
            ) if ac == bc => {
                if near(ay, by) && near(ah, bh) && (near(ax + aw, bx) || near(bx + bw, ax)) {
                    Some(Item::Background {
                        x: ax.min(bx),
                        y: ay,
                        width: aw + bw,
                        height: ah,
                        color: ac,
                    })
                } else if near(ax, bx) && near(aw, bw) && (near(ay + ah, by) || near(by + bh, ay)) {
                    Some(Item::Background {
                        x: ax,
                        y: ay.min(by),
                        width: aw,
                        height: ah + bh,
                        color: ac,
                    })
                } else {
                    None
                }
            }
            _ => None,
        };
        if let Some(merged) = merged {
            items[at] = merged;
            items.remove(at + 1);
            at = at.saturating_sub(1);
        } else {
            at += 1;
        }
    }
    items
}

fn escape(text: &str, out: &mut String) {
    for letter in text.chars() {
        match letter {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
}
