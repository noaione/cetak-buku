//! Draws the HTML inside an SVG `<foreignObject>` by laying it out as a page the size of the
//! `foreignObject` and writing what it found as SVG shapes and text outlines.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt::Write;

use crate::css::{self, FontFace, Item};
use crate::doc::{Document, Element, Kind};
use crate::font::TextKind;
use crate::layout::{self, Around, Fragment, Layout};
use crate::paint;
use crate::style::{self, FontUnit, Style};
use crate::svg::Book;
use crate::{PaintError, Word};

/// A length in the user space of the SVG, where a percentage is a share of `side`.
fn length(value: Option<&str>, side: f64) -> Option<f64> {
    let text = value?.trim();
    let number = |text: &str| text.trim().parse::<f64>().ok();
    if let Some(percent) = text.strip_suffix('%') {
        return number(percent).map(|share| share / 100.0 * side);
    }
    let units = [
        ("px", 1.0),
        ("pt", 96.0 / 72.0),
        ("pc", 16.0),
        ("in", 96.0),
        ("cm", 96.0 / 2.54),
        ("mm", 96.0 / 25.4),
    ];
    let found = units
        .iter()
        .find_map(|(unit, times)| Some(number(text.strip_suffix(unit)?)? * times));
    let found = found.or_else(|| number(text));
    found.filter(|value| value.is_finite())
}

/// The size of the SVG's user space, for percentages.
fn user_size(document: &Document, root: usize, fallback: (f64, f64)) -> (f64, f64) {
    let Some(element) = document.element(root) else {
        return fallback;
    };
    match layout::view_box(element.get("viewBox")) {
        Some([_, _, width, height]) if width > 0.0 && height > 0.0 => (width, height),
        _ => fallback,
    }
}

/// Attributes of a `foreignObject` that HTML can inherit, made into a style for its wrapper.
fn html_style(element: &Element) -> String {
    let mut out = String::new();
    if let Some(style) = element.get("style") {
        for part in style.split(';') {
            let Some((name, value)) = part.split_once(':') else {
                continue;
            };
            let name = name.trim().to_ascii_lowercase();
            if name.is_empty() || value.trim().is_empty() {
                continue;
            }
            let is_svg_effect = name == "filter"
                || name == "clip"
                || name == "clip-path"
                || name.starts_with("mask")
                || name == "transform"
                || name == "translate"
                || name == "rotate"
                || name == "scale"
                || name == "opacity";
            if is_svg_effect {
                continue;
            }
            let _ = write!(out, "{}:{};", name, value.trim());
        }
    }
    for name in [
        "color",
        "font-family",
        "font-size",
        "font-style",
        "font-weight",
        "letter-spacing",
        "word-spacing",
        "line-height",
        "text-align",
        "text-indent",
        "direction",
        "writing-mode",
        "white-space",
        "visibility",
    ] {
        if let Some(value) = element.get(name) {
            let _ = write!(out, "{name}:{};", value.trim());
        }
    }
    out
}

fn escape_attr(value: &str) -> String {
    let escaped = quick_xml::escape::escape(value);
    escaped.replace('"', "&quot;").replace('\'', "&apos;")
}

fn write_html(document: &Document, node: usize, out: &mut String) {
    match &document.nodes[node].kind {
        Kind::Text(text) => {
            out.push_str(&quick_xml::escape::escape(text.as_str()));
        }
        Kind::Element(element) => {
            let _ = write!(out, "<{}", element.name);
            for (name, value) in &element.attributes {
                if name == "xmlns" || name.starts_with("xmlns:") {
                    continue;
                }
                if name.contains(':') && name != "xml:lang" && name != "xml:space" {
                    continue;
                }
                let value = escape_attr(value);
                let _ = write!(out, " {name}=\"{value}\"");
            }
            out.push('>');
            for &child in &document.nodes[node].children {
                write_html(document, child, out);
            }
            let _ = write!(out, "</{}>", element.name);
        }
    }
}

fn container_sizes(fragment: &Fragment, out: &mut HashMap<usize, (f64, f64)>) {
    if let Some(node) = fragment.node
        && fragment.style.container_type != style::ContainerType::Normal
    {
        let border = fragment.style.border();
        let padding = fragment.style.padding(fragment.rect.width);
        let inline =
            (fragment.rect.width - border[1] - border[3] - padding[1] - padding[3]).max(0.0);
        let block =
            (fragment.rect.height - border[0] - border[2] - padding[0] - padding[2]).max(0.0);
        let size = if fragment.style.is_vertical() {
            (block, inline)
        } else {
            (inline, block)
        };
        out.insert(node, size);
    }
    for piece in &fragment.pieces {
        match piece {
            layout::Piece::Block(child)
            | layout::Piece::Atom(child)
            | layout::Piece::Turned(_, child) => container_sizes(child, out),
            _ => {}
        }
    }
}

/// Lays out the HTML of the `foreignObject` at `node` and returns a nested SVG that draws it at
/// `(x, y)`, clipped to the `foreignObject` viewport.
#[allow(clippy::too_many_arguments)]
pub(super) fn render(
    document: &Document,
    node: usize,
    root: usize,
    root_size: (f64, f64),
    (css_text, faces): (&str, &[FontFace]),
    path: &str,
    book: Book,
    prefix: &str,
    words: &RefCell<Vec<Word>>,
) -> Result<String, PaintError> {
    let element = document
        .element(node)
        .ok_or_else(|| PaintError::Unsupported {
            what: "a part of an SVG that is not one".into(),
            element: document.tag(node),
        })?;
    let user = user_size(document, root, root_size);
    let missing = || PaintError::Unsupported {
        what: "a `<foreignObject>` without a width and height".into(),
        element: document.tag(node),
    };
    let width = length(element.get("width"), user.0).ok_or_else(missing)?;
    let height = length(element.get("height"), user.1).ok_or_else(missing)?;
    if width <= 0.0 || height <= 0.0 {
        return Err(missing());
    }
    let x = length(element.get("x"), user.0).unwrap_or(0.0);
    let y = length(element.get("y"), user.1).unwrap_or(0.0);
    let view = (width, height);

    let mut html = String::from(
        "<html xmlns=\"http://www.w3.org/1999/xhtml\" style=\"margin:0;padding:0;\
         background-color:transparent;height:100%;\"><head><title>foreignObject</title></head>\
         <body style=\"margin:0;padding:0;border:0;background-color:transparent;height:100%;\">\
         <foreignObject",
    );
    for (name, value) in &element.attributes {
        if matches!(name.as_str(), "id" | "class" | "lang" | "dir" | "title") {
            let _ = write!(html, " {name}=\"{}\"", escape_attr(value));
        }
    }
    let style = html_style(element);
    if !style.is_empty() {
        let _ = write!(html, " style=\"{}\"", escape_attr(&style));
    }
    html.push('>');
    for &child in &document.nodes[node].children {
        write_html(document, child, &mut html);
    }
    html.push_str("</foreignObject>");
    if let Some(root_element) = document.element(root) {
        let _ = root_element;
        html.push_str(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" style=\"display:none\" width=\"0\" height=\"0\">",
        );
        for &child in &document.nodes[root].children {
            if document
                .element(child)
                .is_some_and(|one| one.name == "foreignObject")
            {
                continue;
            }
            write_html(document, child, &mut html);
        }
        html.push_str("</svg>");
    }
    html.push_str("</body></html>");

    let mut style_text = css_text.to_owned();
    if style_text.is_empty() {
        for at in 0..document.nodes.len() {
            if document
                .element(at)
                .is_some_and(|element| element.name == "style")
            {
                style_text.push_str(&document.text(at));
                style_text.push('\n');
            }
        }
    }
    let document = Document::read(&html)?;
    layout_foreign(
        document,
        view,
        (x, y),
        (&style_text, faces),
        path,
        book,
        prefix,
        words,
    )
}

#[allow(clippy::too_many_arguments)]
fn layout_foreign(
    document: Document,
    view: (f64, f64),
    at: (f64, f64),
    (page_css, faces): (&str, &[FontFace]),
    path: &str,
    book: Book,
    prefix: &str,
    words: &RefCell<Vec<Word>>,
) -> Result<String, PaintError> {
    let mut rules = Vec::new();
    for item in css::sheet(crate::DEFAULTS, "", view) {
        if let Item::Rule(rule) = item {
            rules.push(css::Rule { origin: 0, ..rule });
        }
    }
    for item in css::sheet(
        "foreignObject { display: block; margin: 0; padding: 0; border: 0 none; \
         background-color: transparent; width: 100%; height: 100%; box-sizing: border-box }",
        "",
        view,
    ) {
        if let Item::Rule(rule) = item {
            rules.push(css::Rule { origin: 0, ..rule });
        }
    }
    let mut all_faces = faces.to_vec();
    for item in css::sheet(page_css, path, view) {
        match item {
            Item::Rule(rule) => rules.push(rule),
            Item::Font(face) => {
                if !all_faces.contains(&face) {
                    all_faces.push(face);
                }
            }
            Item::Import(_) | Item::Unsupported(_) => {}
        }
    }
    let language = book.text.language;
    let files = book.files;
    let fonts = book.fonts;
    let measure = |document: &Document, at: usize, unit: FontUnit, style: &Style| -> f64 {
        let kind = TextKind {
            language: document.language(at).unwrap_or(language),
            flows: false,
        };
        fonts
            .stack(style, kind, &all_faces, files)
            .map_or(0.0, |stack| stack[0].unit(unit, style))
    };
    let base_document = style::generate(document, &rules);
    let has_containers = rules.iter().any(|rule| !rule.containers.is_empty());
    let mut containers: HashMap<usize, (f64, f64)> = HashMap::new();
    for pass in 0..5 {
        let mut document = base_document.clone();
        let mut styles =
            style::styles(&document, &rules, view, &containers, files, path, &measure)?;
        style::say(&mut document, &styles, language);
        let letters = style::first_letters(&document, &rules, &styles);
        if !letters.is_empty() {
            document = document.split(letters);
            styles = style::styles(&document, &rules, view, &containers, files, path, &measure)?;
        }
        style::lift(&mut document, &mut styles);
        let _vertical = style::turn(&document, &mut styles)?;
        let first_lines =
            style::first_lines(&document, &rules, &styles, view, &containers, &measure);
        let tables = layout::table::tables(&document, &mut styles)?;
        let around = Around {
            faces: &all_faces,
            css: page_css,
            files,
            images: book.images,
            fonts,
            path,
            language,
            flows: false,
            first_lines: &first_lines,
            frame: None,
        };
        let mut layout = Layout::new(&document, &styles, &tables, around, view);
        let page = layout.page()?;
        if has_containers && pass < 4 {
            let mut next = HashMap::new();
            container_sizes(&page, &mut next);
            if next != containers {
                containers = next;
                continue;
            }
        }
        let markup = match paint::svg_fragment(
            &page,
            &layout.bg_images,
            &layout.images,
            prefix,
            "<foreignObject>",
        ) {
            Ok(markup) => markup,
            Err(PaintError::Unsupported { .. }) => {
                let data = paint::fragment_png(
                    &page,
                    &layout.bg_images,
                    &layout.images,
                    files,
                    book.images,
                )?;
                format!(
                    "<image x=\"0\" y=\"0\" width=\"{}\" height=\"{}\" preserveAspectRatio=\"none\" href=\"{data}\"/>",
                    view.0, view.1
                )
            }
            Err(error) => return Err(error),
        };
        let mut found = paint::words(&page);
        for word in &mut found {
            word.x += at.0;
            word.y += at.1;
        }
        words.borrow_mut().extend(found);
        let mut out = String::new();
        let _ = write!(
            out,
            "<svg x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" viewBox=\"0 0 {} {}\" overflow=\"hidden\">",
            at.0, at.1, view.0, view.1, view.0, view.1
        );
        out.push_str(&markup);
        out.push_str("</svg>");
        return Ok(out);
    }
    unreachable!()
}
