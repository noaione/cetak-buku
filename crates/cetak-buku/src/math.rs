//! MathML: uses the vendored `formulary` crate to lay out a `<math>` subtree.

use std::fmt::Write;
use std::sync::Arc;

use crate::PaintError;
use crate::doc::{Document, Kind};
use crate::font::Face;
use crate::style::Styles;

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
    let font = formulary::MathFont::with_fallbacks(primary_data, face.face_index(), &extra)
        .map_err(|error| {
            PaintError::Font(format!(
                "the font of {} has no MATH table: {error}",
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
            let has_color = !is_root && color != parent_color;
            let background = style.rgba(style.background_color);
            let has_background = background[3] > 0;
            let size = style.em();
            let has_size = !is_root && (size - parent_style.em()).abs() > 1e-4;

            let _ = write!(out, "<{}", element.name);
            for (name, value) in &element.attributes {
                // Namespaces and prefixed attributes that are not the built-in XML ones would make
                // `roxmltree` fail unless they were declared. MathML Core does not use them.
                if name
                    .strip_prefix("xmlns")
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with(':'))
                    || name.contains(':') && !name.starts_with("xml:")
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
            out.push('>');
            for &child in &document.nodes[node].children {
                write_node(document, styles, child, false, out);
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
