//! MathML: uses the vendored `formulary` crate to lay out a `<math>` subtree.

use std::fmt::Write;
use std::sync::Arc;

use crate::PaintError;
use crate::doc::{Document, Kind};
use crate::font::Face;
use crate::style::{BoxSizing, Case, Property, Style, Styles, TextDirection, Visibility};

/// A laid out formula, in CSS pixels, with its baseline at `y = 0` before painting.
pub struct Math {
    /// The primary MATH face, then any fallback faces used by tokens.
    pub faces: Vec<Arc<Face>>,
    pub width: f64,
    pub ascent: f64,
    pub descent: f64,
    pub items: Vec<Item>,
    pub words: Vec<MathWord>,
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
    Background {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        color: [u8; 4],
    },
}

/// Lays out the `<math>` element at `node`, using the math font `face` at `size` pixels.
/// Characters missing from `face` are looked up with `fallback`.
pub fn of(
    document: &Document,
    styles: &Styles,
    node: usize,
    face: Arc<Face>,
    math_face: Arc<Face>,
    size: f64,
    fallback: &dyn Fn(char) -> Option<Arc<Face>>,
) -> Result<Math, PaintError> {
    let markup = markup(document, styles, node);
    let tree = formulary::parse(&markup)
        .map_err(|error| PaintError::Math(format!("{error} in {}", document.tag(node))))?;
    if tree.has_arabic_text() {
        return Err(PaintError::Unsupported {
            what: "Arabic text in MathML".into(),
            element: document.tag(node),
        });
    }
    let missing = missing_letters(&tree.children, &face);
    let mut faces = vec![Arc::clone(&face)];
    for letter in missing {
        if faces.iter().any(|one| one.has(letter)) {
            continue;
        }
        let found = fallback(letter)
            .filter(|one| one.has(letter))
            .ok_or_else(|| {
                PaintError::Font(format!(
                    "no math glyph has `{letter}` (U+{:04X}) in {}",
                    u32::from(letter),
                    document.tag(node)
                ))
            })?;
        faces.push(found);
    }
    let primary_data = face.data().ok_or_else(|| {
        PaintError::Font(format!(
            "the font of {} has no font file bytes",
            document.tag(node)
        ))
    })?;
    let math_data = math_face.data().ok_or_else(|| {
        PaintError::Font(format!(
            "the math font of {} has no font file bytes",
            document.tag(node)
        ))
    })?;
    let mut extra = Vec::with_capacity(faces.len().saturating_sub(1));
    for one in &faces[1..] {
        let data = one.data().ok_or_else(|| {
            PaintError::Font(format!(
                "a fallback font of {} has no font file bytes",
                document.tag(node)
            ))
        })?;
        extra.push((data, one.face_index()));
    }
    let font = formulary::MathFont::with_math_face(
        primary_data,
        face.face_index(),
        math_data,
        math_face.face_index(),
        &extra,
    )
    .map_err(|error| {
        PaintError::Font(format!(
            "the math font of {} has no MATH table: {error}",
            document.tag(node)
        ))
    })?;
    let laid = formulary::layout(
        &tree,
        &font,
        &formulary::LayoutOptions {
            font_size: size.max(0.0) as f32,
        },
    );
    let color = |one: formulary::Color| Some([one.r, one.g, one.b, one.a]);
    let mut items = Vec::with_capacity(laid.items.len());
    for item in laid.items {
        match item {
            formulary::Item::Glyph {
                id,
                x,
                y,
                size,
                advance,
                color: ink,
                mirrored,
            } => items.push(Item::Glyph {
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
            } => items.push(Item::Rule {
                x: f64::from(x),
                y: f64::from(y),
                width: f64::from(w),
                height: f64::from(h),
                color: ink.and_then(color),
            }),
            formulary::Item::Background {
                x,
                y,
                w,
                h,
                color: ink,
            } => items.push(Item::Background {
                x: f64::from(x),
                y: f64::from(y),
                width: f64::from(w),
                height: f64::from(h),
                color: [ink.r, ink.g, ink.b, ink.a],
            }),
            _ => {}
        }
    }
    Ok(Math {
        faces,
        width: f64::from(laid.width).max(0.0),
        ascent: f64::from(laid.ascent).max(0.0),
        descent: f64::from(laid.descent).max(0.0),
        items,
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

/// Writes the `<math>` subtree as XML for `formulary::parse`, carrying the CSS that the
/// surrounding page applies to its elements as MathML attributes.
fn markup(document: &Document, styles: &Styles, node: usize) -> String {
    let mut out = String::new();
    write_node(document, styles, node, true, &mut out);
    out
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

fn write_node(document: &Document, styles: &Styles, node: usize, is_root: bool, out: &mut String) {
    match &document.nodes[node].kind {
        Kind::Text(text) => escape(text, out),
        Kind::Element(element) => {
            if element.name.starts_with("::") || element.is_generated() {
                return;
            }
            let style = styles.get(node).map(Option::as_deref);
            if !is_root && style == Some(None) {
                return;
            }
            let style = style.flatten().cloned().unwrap_or_default();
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
            let has_background = style.specified(Property::BackgroundColor);
            let size = style.em();
            let has_size = style.specified(Property::FontSize);

            // Computed CSS that formulary understands, as a compact style
            // string. Box geometry belongs to the surrounding page for the
            // root <math> element itself.
            let mut css = String::new();
            let mut put = |name: &str, value: String| {
                use std::fmt::Write as _;
                let _ = write!(css, "{name}:{value};");
            };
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
                    .map(|one| one.map_or(0.0, |length| length.of(0.0).max(0.0)));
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
                for (at, side) in names.iter().enumerate() {
                    if widths[at] > 0.0 {
                        put(&format!("border-{side}-width"), format!("{}px", widths[at]));
                        put(&format!("border-{side}-style"), "solid".into());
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

            let _ = write!(out, "<{}", element.name);
            for (name, value) in &element.attributes {
                // Namespaces and prefixed attributes that are not the built-in XML ones would make
                // `roxmltree` fail unless they were declared. MathML Core does not use them.
                if name
                    .strip_prefix("xmlns")
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with(':'))
                    || name.contains(':') && !name.starts_with("xml:")
                    || name == "style"
                    || (emit_dir.is_some() && name == "dir")
                {
                    continue;
                }
                if (has_color && name == "mathcolor")
                    || (has_background && name == "mathbackground")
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
            for &child in &document.nodes[node].children {
                match &document.nodes[child].kind {
                    Kind::Text(text) => {
                        let mapped = transformed(text, style.text_transform.case);
                        escape(&mapped, out);
                    }
                    _ => write_node(document, styles, child, false, out),
                }
            }
            let _ = write!(out, "</{}>", element.name);
        }
    }
}

/// Every token character that the primary face does not have (deduplicated).
fn missing_letters(nodes: &[formulary::ast::Node], face: &Face) -> Vec<char> {
    fn of_text(text: &str, face: &Face, out: &mut Vec<char>) {
        for letter in text.chars() {
            if !letter.is_whitespace()
                && !letter.is_control()
                && !face.has(letter)
                && !out.contains(&letter)
            {
                out.push(letter);
            }
        }
    }
    fn of_node(node: &formulary::ast::Node, face: &Face, out: &mut Vec<char>) {
        use formulary::ast::Node;
        match node {
            Node::Identifier { text, .. }
            | Node::Number { text, .. }
            | Node::Text { text, .. }
            | Node::String { text, .. }
            | Node::Operator { text, .. } => of_text(text, face, out),
            Node::Row(children)
            | Node::FracFallback(children)
            | Node::Sqrt(children)
            | Node::Phantom(children)
            | Node::Styled { children, .. }
            | Node::Padded { children, .. } => missing_letters(children, face)
                .into_iter()
                .for_each(|letter| {
                    if !out.contains(&letter) {
                        out.push(letter);
                    }
                }),
            Node::Frac { num, den, .. } => {
                of_node(num, face, out);
                of_node(den, face, out);
            }
            Node::Scripts { base, sub, sup } => {
                of_node(base, face, out);
                if let Some(sub) = sub {
                    of_node(sub, face, out);
                }
                if let Some(sup) = sup {
                    of_node(sup, face, out);
                }
            }
            Node::MultiScripts { base, post, pre } => {
                of_node(base, face, out);
                for (sub, sup) in post.iter().chain(pre) {
                    if let Some(sub) = sub {
                        of_node(sub, face, out);
                    }
                    if let Some(sup) = sup {
                        of_node(sup, face, out);
                    }
                }
            }
            Node::Root { base, index } => {
                of_node(base, face, out);
                of_node(index, face, out);
            }
            Node::UnderOver {
                base, under, over, ..
            } => {
                of_node(base, face, out);
                if let Some(under) = under {
                    of_node(under, face, out);
                }
                if let Some(over) = over {
                    of_node(over, face, out);
                }
            }
            Node::Table { rows, .. } => {
                for row in rows {
                    for cell in row {
                        of_node(&cell.content, face, out);
                    }
                }
            }
            Node::Space { .. } => {}
        }
    }
    let mut out = Vec::new();
    fn walk(nodes: &[formulary::ast::Node], face: &Face, out: &mut Vec<char>) {
        for node in nodes {
            of_node(node, face, out);
        }
    }
    walk(nodes, face, &mut out);
    out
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
