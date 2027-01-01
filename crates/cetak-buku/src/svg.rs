//! Draws an SVG: `usvg` makes it simple, and this puts the paths and images that are left on a page.

mod filter;
mod foreign;

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt::Write;
use std::sync::{Arc, Mutex, PoisonError};

use usvg::tiny_skia_path::PathSegment;
use usvg::{BlendMode, Group, ImageKind, Node, Options, Paint, Resolvers, Transform, Tree};
use vello_cpu::color::{AlphaColor, Srgb};
use vello_cpu::kurbo::{Affine, BezPath, Cap, Join, Point, Rect, Shape, Stroke};
use vello_cpu::peniko::{
    ColorStop, Compose, Extend, Fill, Gradient, ImageAlphaType, ImageQuality, ImageSampler,
    InterpolationAlphaSpace, Mix,
};
use vello_cpu::{Image as Brush, ImageSource, Mask, Pixmap, RenderContext, Resources};

use crate::css::{self, FontFace, Item};
use crate::doc::{Document, Kind};
use crate::font::{Chosen, Fonts, SplitRun, TextKind};
use crate::paint::pixmap;
use crate::pixels::{Images, Pixels};
use crate::style::{Caps, FontStyle, Style};
use crate::{Files, PaintError, Word, layout, open};

/// How deep an SVG can have others as images.
const MAX_NESTED: usize = 4;

/// How large the tile of a pattern can be, in pixels.
const MAX_TILE: f64 = 4096.0;

/// An SVG that is ready to be painted, with a size that fits where it is.
pub struct Svg {
    tree: Tree,
    /// The words of its text, in the pixels of its own box.
    words: Vec<Word>,
}

/// What an SVG can use.
#[derive(Clone, Copy)]
pub struct Book<'a> {
    pub files: &'a Files<'a>,
    pub images: &'a dyn Images,
    pub fonts: &'a Fonts,
    pub text: TextKind<'a>,
}

impl Svg {
    /// The `svg` at `node` in a document at `path`, drawn `width` by `height` large. It gets the font
    /// and color of the text around it, which is `style`, and `css` and `faces` are for it too.
    pub fn of_page(
        (document, node, path): (&Document, usize, &str),
        size: (f64, f64),
        style: &Style,
        (css, faces): (&str, &[FontFace]),
        book: Book,
    ) -> Result<Self, PaintError> {
        let first = Some((size, inherited(style)));
        read_node(document, node, first, (css, faces), path, book, 0)
            .map(|(tree, words)| Self { tree, words })
    }

    /// The document at `path`, which is an SVG of its own.
    pub fn of_file(
        document: &Document,
        path: &str,
        size: (f64, f64),
        book: Book,
    ) -> Result<Self, PaintError> {
        of_file(document, path, size, book, 0).map(|(tree, words)| Self { tree, words })
    }

    /// Draws it with its corner at the start of `place`.
    pub fn draw(
        &self,
        context: &mut RenderContext,
        library: &dyn Images,
        place: Affine,
    ) -> Result<(), PaintError> {
        group(context, library, self.tree.root(), place)
    }

    /// The pixels of it, `scale` times as large as it is.
    pub fn to_image(
        &self,
        library: &dyn Images,
        scale: (f64, f64),
        (width, height): (u32, u32),
    ) -> Result<Pixels, PaintError> {
        let size = (width.max(1), height.max(1));
        let (w, h) = (size.0 as u16, size.1 as u16);
        let mut context = RenderContext::new(w, h);
        self.draw(
            &mut context,
            library,
            Affine::scale_non_uniform(scale.0, scale.1),
        )?;
        context.flush();
        let mut pixmap = Pixmap::new(w, h);
        context.render(&mut pixmap, &mut Resources::default());
        let data = pixmap.take_rgba8(ImageAlphaType::Alpha);
        Ok(Pixels { data, size })
    }
    /// The words of its text, in the pixels of its own box.
    pub(crate) fn words(&self) -> &[Word] {
        &self.words
    }

    /// The SVG markup of it, with text as paths.
    pub(crate) fn markup(&self) -> String {
        self.tree.to_string(&usvg::WriteOptions::default())
    }
}

fn of_file(
    document: &Document,
    path: &str,
    size: (f64, f64),
    book: Book,
    depth: usize,
) -> Result<(Tree, Vec<Word>), PaintError> {
    // `usvg` reads the rules in it, but not the ones for fonts.
    let mut faces = Vec::new();
    for at in 0..document.nodes.len() {
        if document.element(at).is_some_and(|one| one.name == "style") {
            let items = css::sheet(&document.text(at), path, size).into_iter();
            faces.extend(items.filter_map(|item| match item {
                Item::Font(face) => Some(face),
                _ => None,
            }));
        }
    }
    let first = Some((size, Vec::new()));
    read_node(document, 0, first, ("", &faces), path, book, depth)
}

/// What an `svg` has from the elements around it, as its attributes.
fn inherited(style: &Style) -> Vec<(&'static str, String)> {
    let [r, g, b, a] = style.rgba(style.color);
    let families = style.font_family.iter();
    let families: Vec<String> = families
        .map(|name| format!("'{}'", name.replace('\'', "")))
        .collect();
    let italic = match style.font_style {
        FontStyle::Normal => "normal",
        FontStyle::Italic => "italic",
        FontStyle::Oblique => "oblique",
    };
    let mut all = vec![
        (
            "color",
            format!("rgba({r},{g},{b},{})", f64::from(a) / 255.0),
        ),
        ("font-size", format!("{}px", style.em())),
        ("font-weight", style.font_weight.to_string()),
        ("font-style", italic.to_owned()),
        (
            "letter-spacing",
            format!("{}px", style.letter_spacing.of(style.em())),
        ),
        (
            "word-spacing",
            format!("{}px", style.word_spacing.of(style.em())),
        ),
    ];
    if style.caps != Caps::Normal {
        all.push(("font-variant", "small-caps".to_owned()));
    }
    if !families.is_empty() {
        all.push(("font-family", families.join(", ")));
    }
    all
}

/// The size of the outer `svg`, and the attributes that it gets if it does not have them.
type First = ((f64, f64), Vec<(&'static str, String)>);

/// How `write_node` writes: with IDs for `usvg` to tell texts apart, and the runs of a second pass.
#[derive(Clone, Copy, Default)]
struct WriteMode<'a> {
    ids: bool,
    splits: Option<&'a HashMap<usize, Vec<SplitRun>>>,
}

/// What is around the SVG root, for the HTML inside a `foreignObject`.
#[derive(Clone, Copy)]
struct WriteContext<'a> {
    css: &'a str,
    faces: &'a [FontFace],
    path: &'a str,
    book: Book<'a>,
    root: usize,
    root_size: (f64, f64),
    words: &'a RefCell<Vec<Word>>,
}

fn text_id(document: &Document, node: usize) -> String {
    let own = document
        .element(node)
        .and_then(|element| element.get("id"))
        .filter(|id| !id.is_empty());
    own.map_or_else(|| format!("__cetak_text_{node}"), str::to_owned)
}

/// Whether every extension in a `requiredExtensions` list is one that we can draw.
fn extensions_supported(value: &str) -> bool {
    let mut any = false;
    for token in value.split_whitespace() {
        any = true;
        if token != "http://www.w3.org/1998/Math/MathML" {
            return false;
        }
    }
    any
}

fn write_node(
    document: &Document,
    node: usize,
    first: Option<First>,
    out: &mut String,
    mode: WriteMode,
    context: WriteContext,
) -> Result<(), PaintError> {
    let element = match &document.nodes[node].kind {
        Kind::Element(element) => element,
        Kind::Text(text) => {
            match mode.splits.and_then(|all| all.get(&node)) {
                Some(runs) => {
                    for run in runs {
                        out.push_str("<tspan");
                        if let Some(family) = &run.family {
                            let _ = write!(
                                out,
                                " font-family=\"{}\"",
                                quick_xml::escape::escape(family)
                            );
                        }
                        if run.small {
                            out.push_str(" font-size=\"70%\" font-variant=\"normal\"");
                        }
                        out.push('>');
                        out.push_str(&quick_xml::escape::escape(&run.text));
                        out.push_str("</tspan>");
                    }
                }
                None => out.push_str(&quick_xml::escape::escape(text.as_str())),
            }
            return Ok(());
        }
    };
    // `usvg` leaves out HTML inside `foreignObject`, so it is laid out and written as shapes.
    if element.name == "foreignObject" {
        let prefix = format!("__cetak_fo_{node}");
        let markup = foreign::render(
            document,
            node,
            context.root,
            context.root_size,
            (context.css, context.faces),
            context.path,
            context.book,
            &prefix,
            context.words,
        )?;
        out.push_str("<g");
        for (name, value) in &element.attributes {
            let name = match name.as_str() {
                "x" | "y" | "width" | "height" | "xmlns" => continue,
                "xlink:href" if element.get("href").is_none() => "href",
                "requiredExtensions" if extensions_supported(value) => continue,
                "xml:space" | "xml:lang" => name,
                name if name.contains(':') => continue,
                name => name,
            };
            let _ = write!(out, " {name}=\"{}\"", quick_xml::escape::escape(value));
        }
        out.push('>');
        out.push_str(&markup);
        out.push_str("</g>");
        return Ok(());
    }
    let _ = write!(out, "<{}", element.name);
    let is_first = first.is_some();
    if let Some(((width, height), more)) = first {
        let _ = write!(
            out,
            " xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\""
        );
        for (name, value) in more {
            if element.get(name).is_none() {
                let _ = write!(out, " {name}=\"{}\"", quick_xml::escape::escape(&value));
            }
        }
    }
    if mode.ids && element.name == "text" && element.get("id").is_none() {
        let _ = write!(out, " id=\"{}\"", text_id(document, node));
    }
    for (name, value) in &element.attributes {
        // The size is that of its box, and nothing with another prefix changes how it looks.
        let name = match name.as_str() {
            "width" | "height" if is_first => continue,
            "xmlns" => continue,
            "xlink:href" if element.get("href").is_none() => "href",
            "requiredExtensions" if extensions_supported(value) => continue,
            "xml:space" => "xml:space",
            name if name.contains(':') => continue,
            name => name,
        };
        let value = quick_xml::escape::escape(value.as_str());
        let _ = write!(out, " {name}=\"{value}\"");
    }
    out.push('>');
    for &child in &document.nodes[node].children {
        write_node(document, child, None, out, mode, context)?;
    }
    let _ = write!(out, "</{}>", element.name);
    Ok(())
}

/// Reads the SVG at `root` of `document`. A text whose characters need more than one font is split
/// into runs first, because `usvg` would let a fallback font take all of it.
fn read_node(
    document: &Document,
    root: usize,
    first: Option<First>,
    (css, faces): (&str, &[FontFace]),
    base: &str,
    book: Book,
    depth: usize,
) -> Result<(Tree, Vec<Word>), PaintError> {
    let chosen = Chosen::new(book.fonts, faces, book.files, book.text);
    let root_size = first.as_ref().map_or_else(
        || size_of(document),
        |((width, height), _)| (*width, *height),
    );
    let collected: RefCell<Vec<Word>> = RefCell::new(Vec::new());
    let context = WriteContext {
        css,
        faces,
        path: base,
        book,
        root,
        root_size,
        words: &collected,
    };
    let mut written = String::new();
    let mode = WriteMode {
        ids: true,
        splits: None,
    };
    write_node(document, root, first.clone(), &mut written, mode, context)?;
    let tree = parse_text(&written, css, base, book, depth, &chosen)?;
    let splits = analyze_text(document, &tree, &chosen);
    let tree = if splits.is_empty() {
        tree
    } else {
        drop(tree);
        collected.borrow_mut().clear();
        chosen.stop_fallback();
        written.clear();
        let mode = WriteMode {
            ids: true,
            splits: Some(&splits),
        };
        write_node(document, root, first, &mut written, mode, context)?;
        parse_text(&written, css, base, book, depth, &chosen)?
    };
    let mut words = collect_svg_words(&tree, &chosen);
    let root_affine = root_transform(document, root, root_size);
    for mut word in std::mem::take(&mut *collected.borrow_mut()) {
        let origin = root_affine * Point::new(word.x, word.y);
        let corner = root_affine * Point::new(word.x + word.width, word.y + word.height);
        word.x = origin.x;
        word.y = origin.y;
        word.width = (corner.x - origin.x).abs();
        word.height = (corner.y - origin.y).abs();
        words.push(word);
    }
    if let Some(problem) = chosen.problem() {
        return Err(problem);
    }
    Ok((tree, words))
}

/// The transform from an SVG's user space to its own box, as `usvg` makes it.
fn root_transform(document: &Document, root: usize, (width, height): (f64, f64)) -> Affine {
    let Some(element) = document.element(root) else {
        return Affine::IDENTITY;
    };
    let Some([vx, vy, vw, vh]) = layout::view_box(element.get("viewBox")) else {
        return Affine::IDENTITY;
    };
    if vw <= 0.0 || vh <= 0.0 {
        return Affine::IDENTITY;
    }
    let ratio = element
        .get("preserveAspectRatio")
        .unwrap_or("xMidYMid meet");
    if ratio.contains("none") {
        return Affine::scale_non_uniform(width / vw, height / vh) * Affine::translate((-vx, -vy));
    }
    let sx = width / vw;
    let sy = height / vh;
    let scale = if ratio.contains("slice") {
        sx.max(sy)
    } else {
        sx.min(sy)
    };
    let share = |key: &str, low: &str, high: &str| match () {
        _ if ratio.contains(key) => 0.5,
        _ if ratio.contains(low) => 0.0,
        _ if ratio.contains(high) => 1.0,
        _ => 0.5,
    };
    let offset_x = (width - vw * scale) * share("xMid", "xMin", "xMax");
    let offset_y = (height - vh * scale) * share("YMid", "YMin", "YMax");
    Affine::translate((offset_x, offset_y)) * Affine::scale(scale) * Affine::translate((-vx, -vy))
}

fn parse_text(
    text: &str,
    css: &str,
    base: &str,
    book: Book,
    depth: usize,
    chosen: &Chosen,
) -> Result<Tree, PaintError> {
    // `usvg` leaves out an image that it cannot read, which a page has to say.
    let problem: Mutex<Option<PaintError>> = Mutex::new(None);
    let say = |error| {
        let mut problem = problem.lock().unwrap_or_else(PoisonError::into_inner);
        problem.get_or_insert(error);
    };
    // Not the ones that `usvg` has, as those read files of the computer.
    let mut resolvers = Resolvers::default();
    resolvers.image_href.resolve_string = Box::new(|link, _, _| {
        image(link, base, book, depth).map_or_else(
            |error| {
                say(error);
                None
            },
            Some,
        )
    });
    resolvers.image_href.resolve_data = Box::new(|kind, data, _, _| {
        let found = match kind {
            "image/svg+xml" => nested(&data, base, book, depth),
            _ => raster(data.to_vec(), "a `data:` link", book.images),
        };
        found.map_or_else(
            |error| {
                say(error);
                None
            },
            Some,
        )
    });
    resolvers.font = chosen;
    let language = book.text.language.trim();
    let mut languages = Vec::new();
    if !language.is_empty() {
        for tag in [language.to_owned(), language.to_ascii_lowercase()] {
            if !languages.contains(&tag) {
                languages.push(tag);
            }
        }
        let primary = language
            .split('-')
            .next()
            .unwrap_or(language)
            .to_ascii_lowercase();
        if !languages.contains(&primary) {
            languages.push(primary);
        }
    }
    if languages.is_empty() {
        languages.push("en".to_owned());
    }
    let options = Options {
        // As text on a page without a rule.
        font_family: "serif".into(),
        font_size: 16.0,
        languages,
        style_sheet: (!css.is_empty()).then(|| css.to_owned()),
        ..Options::default()
    };
    let tree = Tree::from_str(text, &options, &resolvers);
    drop(resolvers);
    if let Some(problem) = problem.into_inner().unwrap_or_else(PoisonError::into_inner) {
        return Err(problem);
    }
    tree.map_err(|error| PaintError::Svg(error.to_string()))
}

fn parse_filter_tree(
    text: &str,
    base: &str,
    files: &Files,
    images: &dyn Images,
    depth: usize,
) -> Result<Tree, PaintError> {
    if depth >= MAX_NESTED {
        return Err(PaintError::Svg(format!(
            "{base} has too many in each other"
        )));
    }
    let problem: Mutex<Option<PaintError>> = Mutex::new(None);
    let say = |error| {
        let mut problem = problem.lock().unwrap_or_else(PoisonError::into_inner);
        problem.get_or_insert(error);
    };
    let mut resolvers = Resolvers::default();
    resolvers.image_href.resolve_string = Box::new(|link, _, _| {
        let found = (|| -> Result<ImageKind, PaintError> {
            let file = open(files, base, link)
                .ok_or_else(|| PaintError::File(format!("the image {link} cannot be read")))?;
            match is_svg(&file.data) {
                true => parse_filter_tree(
                    &String::from_utf8_lossy(&file.data),
                    &file.path,
                    files,
                    images,
                    depth + 1,
                )
                .map(ImageKind::SVG),
                false => raster(file.data, &file.path, images),
            }
        })();
        found.map_or_else(
            |error| {
                say(error);
                None
            },
            Some,
        )
    });
    resolvers.image_href.resolve_data = Box::new(|kind, data, _, _| {
        let found = match kind {
            "image/svg+xml" => parse_filter_tree(
                &String::from_utf8_lossy(&data),
                base,
                files,
                images,
                depth + 1,
            )
            .map(ImageKind::SVG),
            _ => raster(data.to_vec(), "a `data:` link", images),
        };
        found.map_or_else(
            |error| {
                say(error);
                None
            },
            Some,
        )
    });
    let options = Options::default();
    let tree = Tree::from_str(text, &options, &resolvers);
    drop(resolvers);
    if let Some(problem) = problem.into_inner().unwrap_or_else(PoisonError::into_inner) {
        return Err(problem);
    }
    tree.map_err(|error| PaintError::Svg(error.to_string()))
}

fn first_filter(group: &Group) -> Option<Arc<usvg::filter::Filter>> {
    for child in group.children() {
        if let Node::Group(child) = child {
            if let Some(filter) = child.filters().first() {
                return Some(Arc::clone(filter));
            }
            if let Some(filter) = first_filter(child) {
                return Some(filter);
            }
        }
    }
    None
}

/// Applies an SVG filter to pixels of a CSS box, given the SVG markup that defines it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_css_filter(
    pixmap: Pixmap,
    defs: &str,
    id: &str,
    base: &str,
    (width, height): (f64, f64),
    place: Affine,
    files: &Files,
    library: &dyn Images,
) -> Result<Pixmap, PaintError> {
    let width = width.max(1e-3);
    let height = height.max(1e-3);
    let id = quick_xml::escape::escape(id);
    let text = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" width=\"{width}\" height=\"{height}\" viewBox=\"0 0 {width} {height}\"><defs>{defs}</defs><g filter=\"url(#{id})\"><rect width=\"{width}\" height=\"{height}\" fill=\"black\"/></g></svg>"
    );
    let tree = parse_filter_tree(&text, base, files, library, 0)?;
    let Some(filter) = first_filter(tree.root()) else {
        return Ok(pixmap);
    };
    let source = filter::Raster::from_pixmap(pixmap);
    let result = filter::apply(source, &[filter], place, (0.0, 0.0), library)?;
    Ok(result.to_pixmap())
}

/// A part of one text node that one font draws.
/// A part of one text node that one font draws.
struct TextPiece {
    text: String,
    family: Option<String>,
    small: bool,
    from: usize,
    to: usize,
}

fn gather_text_nodes(
    document: &Document,
    node: usize,
    all: &mut String,
    out: &mut Vec<(usize, String, usize, usize)>,
) {
    for &child in &document.nodes[node].children {
        match &document.nodes[child].kind {
            Kind::Text(text) => {
                let start = all.len();
                all.push_str(text);
                out.push((child, text.clone(), start, all.len()));
            }
            Kind::Element(_) => gather_text_nodes(document, child, all, out),
        }
    }
}

fn walk_group_texts(group: &Group, visit: &mut dyn FnMut(&usvg::Text)) {
    for child in group.children() {
        walk_node_texts(child, visit);
    }
}

fn walk_node_texts(node: &Node, visit: &mut dyn FnMut(&usvg::Text)) {
    if let Node::Text(text) = node {
        visit(text);
    }
    if let Node::Group(group) = node {
        walk_group_texts(group, visit);
    }
    node.subroots(&mut |group: &Group| walk_group_texts(group, visit));
}

fn push_text_piece(
    runs: &mut Vec<TextPiece>,
    text: String,
    family: Option<String>,
    small: bool,
    from: usize,
    to: usize,
) {
    if let Some(last) = runs.last_mut()
        && last.family == family
        && last.small == small
    {
        last.text.push_str(&text);
        last.to = to;
    } else {
        runs.push(TextPiece {
            text,
            family,
            small,
            from,
            to,
        });
    }
}

fn analyze_text(
    document: &Document,
    tree: &Tree,
    chosen: &Chosen,
) -> HashMap<usize, Vec<SplitRun>> {
    let mut ids: HashMap<String, usize> = HashMap::new();
    for at in 0..document.nodes.len() {
        if document
            .element(at)
            .is_some_and(|element| element.name == "text")
        {
            ids.entry(text_id(document, at)).or_insert(at);
        }
    }
    let mut splits: HashMap<usize, Vec<SplitRun>> = HashMap::new();
    let mut visit = |text: &usvg::Text| {
        let Some(&node) = ids.get(text.id()) else {
            return;
        };
        let mut flat = String::new();
        let mut nodes: Vec<(usize, String, usize, usize)> = Vec::new();
        gather_text_nodes(document, node, &mut flat, &mut nodes);
        if flat.is_empty() {
            return;
        }
        let mut pieces: HashMap<usize, Vec<TextPiece>> = HashMap::new();
        let mut search = 0;
        for chunk in text.chunks() {
            let chunk_text = chunk.text();
            for span in chunk.spans() {
                let (start, end) = (span.start(), span.end());
                if start > end
                    || end > chunk_text.len()
                    || !chunk_text.is_char_boundary(start)
                    || !chunk_text.is_char_boundary(end)
                {
                    continue;
                }
                let slice = &chunk_text[start..end];
                let Some(relative) = flat.get(search..).and_then(|rest| rest.find(slice)) else {
                    continue;
                };
                let at = search + relative;
                search = at + slice.len();
                let runs = chosen.split_runs(span.font(), slice, span.small_caps());
                let changed = runs.len() != 1
                    || runs[0].text != slice
                    || runs[0].family.is_some()
                    || runs[0].small;
                if !changed {
                    continue;
                }
                let Some((index, original, node_start, _)) =
                    nodes.iter().find(|(_, _, node_start, node_end)| {
                        *node_start <= at && at + slice.len() <= *node_end
                    })
                else {
                    continue;
                };
                let base = at - *node_start;
                let entry = pieces.entry(*index).or_default();
                for run in runs {
                    let (from, to) = (base + run.from, base + run.to);
                    if from > to || to > original.len() {
                        continue;
                    }
                    push_text_piece(entry, run.text, run.family, run.small, from, to);
                }
            }
        }
        for (index, mut list) in pieces {
            let Some((_, original, _, _)) = nodes.iter().find(|(at, ..)| *at == index) else {
                continue;
            };
            list.sort_by_key(|piece| piece.from);
            let mut runs: Vec<TextPiece> = Vec::new();
            let mut cursor = 0;
            let mut valid = true;
            for piece in list {
                if piece.from < cursor
                    || piece.to <= piece.from
                    || piece.to > original.len()
                    || !original.is_char_boundary(piece.from)
                    || !original.is_char_boundary(piece.to)
                {
                    valid = false;
                    break;
                }
                if cursor < piece.from {
                    push_text_piece(
                        &mut runs,
                        original[cursor..piece.from].to_owned(),
                        None,
                        false,
                        cursor,
                        piece.from,
                    );
                }
                push_text_piece(
                    &mut runs,
                    piece.text,
                    piece.family,
                    piece.small,
                    piece.from,
                    piece.to,
                );
                cursor = piece.to;
            }
            if !valid {
                continue;
            }
            if cursor < original.len() {
                push_text_piece(
                    &mut runs,
                    original[cursor..].to_owned(),
                    None,
                    false,
                    cursor,
                    original.len(),
                );
            }
            let unchanged = runs.len() == 1
                && runs[0].text == *original
                && runs[0].family.is_none()
                && !runs[0].small;
            if !unchanged {
                let converted = runs
                    .into_iter()
                    .map(|piece| SplitRun {
                        text: piece.text,
                        family: piece.family,
                        small: piece.small,
                        from: piece.from,
                        to: piece.to,
                    })
                    .collect();
                splits.insert(index, converted);
            }
        }
    };
    for node in tree.root().children() {
        walk_node_texts(node, &mut visit);
    }
    splits
}

/// The words of the text of an SVG, in the pixels of its own box.
fn collect_svg_words(tree: &Tree, chosen: &Chosen) -> Vec<Word> {
    struct Open {
        text: String,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        size: f64,
    }
    fn finish(open: &mut Option<Open>, end: Option<f64>, out: &mut Vec<Word>) {
        let Some(mut word) = open.take() else {
            return;
        };
        let width = end.map_or(word.width, |end| end - word.x).max(0.0);
        word.width = if width > 0.0 { width } else { word.size * 0.5 };
        out.push(Word {
            text: word.text,
            x: word.x,
            y: word.y,
            width: word.width,
            height: word.height,
        });
    }
    let mut out = Vec::new();
    let mut visit = |text: &usvg::Text| {
        let base = affine(text.abs_transform());
        let (mut ascent, mut descent) = (0.0_f64, 0.0_f64);
        for span in text.layouted().iter().filter(|span| span.visible) {
            for glyph in &span.positioned_glyphs {
                let size = f64::from(glyph.font_size());
                let (a, d) = chosen
                    .face(glyph.font)
                    .map_or((size * 0.8, size * 0.2), |face| {
                        let metrics = face.metrics(size);
                        (metrics.ascent, metrics.descent)
                    });
                ascent = ascent.max(a);
                descent = descent.max(d);
            }
        }
        if ascent <= 0.0 {
            return;
        }
        let mut open: Option<Open> = None;
        for span in text.layouted() {
            if !span.visible {
                continue;
            }
            for glyph in &span.positioned_glyphs {
                let size = f64::from(glyph.font_size());
                let combined = base * affine(glyph.transform());
                let point = combined * Point::new(0.0, 0.0);
                for ch in glyph.text.chars() {
                    let cjk = matches!(u32::from(ch), 0x3001..=0x9fff | 0xff00..=0xffef);
                    if ch.is_whitespace() {
                        finish(&mut open, Some(point.x), &mut out);
                    } else if cjk {
                        finish(&mut open, Some(point.x), &mut out);
                        open = Some(Open {
                            text: ch.to_string(),
                            x: point.x,
                            y: point.y - ascent,
                            width: 0.0,
                            height: ascent + descent,
                            size,
                        });
                    } else {
                        match &mut open {
                            Some(word) => word.text.push(ch),
                            None => {
                                open = Some(Open {
                                    text: ch.to_string(),
                                    x: point.x,
                                    y: point.y - ascent,
                                    width: 0.0,
                                    height: ascent + descent,
                                    size,
                                })
                            }
                        }
                    }
                }
            }
        }
        finish(&mut open, None, &mut out);
    };
    for node in tree.root().children() {
        walk_node_texts(node, &mut visit);
    }
    out
}

fn image(link: &str, base: &str, book: Book, depth: usize) -> Result<ImageKind, PaintError> {
    let missing = || PaintError::File(format!("the image {link} cannot be read"));
    let file = open(book.files, base, link).ok_or_else(missing)?;
    match is_svg(&file.data) {
        true => nested(&file.data, &file.path, book, depth),
        false => raster(file.data, &file.path, book.images),
    }
}

/// What a PNG starts with, until its width.
const PNG: [u8; 16] = *b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR";

/// `usvg` wants one of its formats, but only reads the size. So it gets the start of a PNG with that, and
/// then the file as it is.
fn raster(data: Vec<u8>, path: &str, images: &dyn Images) -> Result<ImageKind, PaintError> {
    let image = images.open(data.clone());
    let (width, height) = match image {
        Ok(image) => image.size(),
        Err(error) => {
            let path = path.to_owned();
            return Err(PaintError::Image { path, error });
        }
    };
    let all = [&PNG[..], &width.to_be_bytes(), &height.to_be_bytes(), &data];
    Ok(ImageKind::PNG(Arc::new(all.concat())))
}

fn nested(data: &[u8], base: &str, book: Book, depth: usize) -> Result<ImageKind, PaintError> {
    if depth >= MAX_NESTED {
        return Err(PaintError::Svg(format!(
            "{base} has too many in each other"
        )));
    }
    let document = Document::read(&String::from_utf8_lossy(data))?;
    of_file(&document, base, size_of(&document), book, depth + 1)
        .map(|(tree, _)| ImageKind::SVG(tree))
}

/// Whether a file is an SVG and not an image with pixels.
pub fn is_svg(data: &[u8]) -> bool {
    let data = data.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(data);
    data.trim_ascii_start().starts_with(b"<")
}

/// The size of a document that is an `svg`, as a browser has it where nothing else gives one.
pub fn size_of(document: &Document) -> (f64, f64) {
    let (width, height, ratio) = natural(document);
    match (width, height, ratio) {
        (Some(width), Some(height), _) => (width, height),
        (Some(width), None, Some(ratio)) => (width, width / ratio),
        (None, Some(height), Some(ratio)) => (height * ratio, height),
        (None, None, Some(ratio)) => (300.0, 300.0 / ratio),
        (width, height, None) => (width.unwrap_or(300.0), height.unwrap_or(150.0)),
    }
}

/// The width and height that an `svg` says it has, and their ratio.
pub fn natural(document: &Document) -> (Option<f64>, Option<f64>, Option<f64>) {
    let Some(root) = document.element(0) else {
        return (None, None, None);
    };
    let side = |name: &str| {
        let text = root.get(name)?.trim();
        let number = |text: &str| text.trim().parse::<f64>().ok();
        let units = [
            ("px", 1.0),
            ("pt", 96.0 / 72.0),
            ("in", 96.0),
            ("cm", 96.0 / 2.54),
            ("mm", 96.0 / 25.4),
        ];
        let found = units
            .iter()
            .find_map(|(unit, times)| Some(number(text.strip_suffix(unit)?)? * times));
        let found = found.or_else(|| number(text));
        found.filter(|side| side.is_finite() && *side > 0.0)
    };
    let (width, height) = (side("width"), side("height"));
    let view = crate::layout::view_box(root.get("viewBox"));
    let ratio = view.map(|[_, _, width, height]| width / height);
    let own = width.zip(height).map(|(width, height)| width / height);
    (width, height, own.or(ratio))
}

fn affine(transform: Transform) -> Affine {
    let all = [
        transform.sx,
        transform.ky,
        transform.kx,
        transform.sy,
        transform.tx,
        transform.ty,
    ];
    Affine::new(all.map(f64::from))
}

fn group(
    context: &mut RenderContext,
    library: &dyn Images,
    found: &Group,
    place: Affine,
) -> Result<(), PaintError> {
    let place = place * affine(found.transform());
    if !found.filters().is_empty() {
        return filtered(context, library, found, place);
    }
    let mut layers = 0;
    if let Some(clip) = found.clip_path() {
        context.push_mask_layer(clip_mask(context, library, clip, place)?);
        layers += 1;
    }
    if let Some(found) = found.mask() {
        context.push_mask_layer(mask(context, library, found, place)?);
        layers += 1;
    }
    let opacity = found.opacity().get();
    let blend = blend(found.blend_mode());
    if found.should_isolate() {
        let opacity = (opacity < 1.0).then_some(opacity);
        context.push_layer(None, blend, opacity, None, None);
        layers += 1;
    }
    render_children(context, library, found, place)?;
    for _ in 0..layers {
        context.pop_layer();
    }
    Ok(())
}

fn render_children(
    context: &mut RenderContext,
    library: &dyn Images,
    found: &Group,
    place: Affine,
) -> Result<(), PaintError> {
    for child in found.children() {
        match child {
            Node::Group(child) => group(context, library, child, place)?,
            Node::Path(child) => path(context, library, child, place)?,
            Node::Image(child) if child.is_visible() => image_node(context, library, child, place)?,
            Node::Image(_) => {}
            Node::Text(child) => {
                check(child)?;
                // Its letters as shapes.
                group(context, library, child.flattened(), place)?;
            }
        }
    }
    Ok(())
}

/// Draws a group that has filters around its shapes, in a buffer the size of the part of the page
/// that the filters need.
fn filtered(
    context: &mut RenderContext,
    library: &dyn Images,
    found: &Group,
    place: Affine,
) -> Result<(), PaintError> {
    let filters = found.filters();
    let page = (context.width(), context.height());
    let Some((x0, y0, width, height)) = filter::bounds(filters, place, page) else {
        return Ok(());
    };
    let mut inner = RenderContext::new(width, height);
    let offset = Affine::translate((-x0 as f64, -y0 as f64));
    render_children(&mut inner, library, found, offset * place)?;
    inner.flush();
    let mut pixels = Pixmap::new(width, height);
    inner.render(&mut pixels, &mut Resources::default());
    let source = filter::Raster::from_pixmap(pixels);
    let result = filter::apply(source, filters, place, (x0 as f64, y0 as f64), library)?;
    let mut layers = 0;
    if let Some(clip) = found.clip_path() {
        context.push_mask_layer(clip_mask(context, library, clip, place)?);
        layers += 1;
    }
    if let Some(found) = found.mask() {
        context.push_mask_layer(mask(context, library, found, place)?);
        layers += 1;
    }
    let opacity = found.opacity().get();
    let blend = blend(found.blend_mode());
    if found.should_isolate() {
        let opacity = (opacity < 1.0).then_some(opacity);
        context.push_layer(None, blend, opacity, None, None);
        layers += 1;
    }
    filter::draw(context, &result, (x0, y0));
    for _ in 0..layers {
        context.pop_layer();
    }
    Ok(())
}

/// Says what `usvg` could not do in a text, as it does not.
fn check(text: &usvg::Text) -> Result<(), PaintError> {
    let mut glyphs = text
        .layouted()
        .iter()
        .flat_map(|span| &span.positioned_glyphs);
    let is_shown = |text: &str| {
        text.chars()
            .any(|one| !one.is_whitespace() && !one.is_control())
    };
    match glyphs.find(|glyph| glyph.id.0 == 0 && is_shown(&glyph.text)) {
        Some(glyph) => Err(PaintError::Font(format!(
            "no font has `{}` in an SVG with all of its text",
            glyph.text
        ))),
        None => Ok(()),
    }
}

/// Draws on a page of its own with the same size.
fn apart(
    context: &RenderContext,
    draw: impl FnOnce(&mut RenderContext) -> Result<(), PaintError>,
) -> Result<Pixmap, PaintError> {
    let (width, height) = (context.width(), context.height());
    let mut inner = RenderContext::new(width, height);
    draw(&mut inner)?;
    inner.flush();
    let mut pixels = Pixmap::new(width, height);
    inner.render(&mut pixels, &mut Resources::default());
    Ok(pixels)
}

fn clip_mask(
    context: &RenderContext,
    library: &dyn Images,
    clip: &usvg::ClipPath,
    place: Affine,
) -> Result<Mask, PaintError> {
    let place = place * affine(clip.transform());
    let pixels = apart(context, |inner| {
        let around = clip.clip_path();
        if let Some(around) = around {
            let around = clip_mask(inner, library, around, place)?;
            inner.push_mask_layer(around);
        }
        group(inner, library, clip.root(), place)?;
        if around.is_some() {
            inner.pop_layer();
        }
        Ok(())
    })?;
    Ok(Mask::new_alpha(&pixels))
}

fn mask(
    context: &RenderContext,
    library: &dyn Images,
    found: &usvg::Mask,
    place: Affine,
) -> Result<Mask, PaintError> {
    let pixels = apart(context, |inner| {
        let around = found.mask();
        if let Some(around) = around {
            let around = mask(inner, library, around, place)?;
            inner.push_mask_layer(around);
        }
        let area = found.rect();
        let area = Rect::new(
            f64::from(area.left()),
            f64::from(area.top()),
            f64::from(area.right()),
            f64::from(area.bottom()),
        );
        inner.set_transform(place);
        inner.push_clip_path(&area.to_path(0.1));
        group(inner, library, found.root(), place)?;
        inner.pop_clip();
        if around.is_some() {
            inner.pop_layer();
        }
        Ok(())
    })?;
    Ok(match found.kind() {
        usvg::MaskType::Luminance => Mask::new_luminance(&pixels),
        usvg::MaskType::Alpha => Mask::new_alpha(&pixels),
    })
}

fn blend(mode: BlendMode) -> Option<vello_cpu::peniko::BlendMode> {
    let mix = match mode {
        BlendMode::Normal => return None,
        BlendMode::PlusLighter => return Some(Compose::PlusLighter.into()),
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
    };
    Some(mix.into())
}

fn path(
    context: &mut RenderContext,
    library: &dyn Images,
    found: &usvg::Path,
    place: Affine,
) -> Result<(), PaintError> {
    if !found.is_visible() {
        return Ok(());
    }
    let mut outline = BezPath::new();
    let point = |point: usvg::tiny_skia_path::Point| (f64::from(point.x), f64::from(point.y));
    for segment in found.data().segments() {
        match segment {
            PathSegment::MoveTo(to) => outline.move_to(point(to)),
            PathSegment::LineTo(to) => outline.line_to(point(to)),
            PathSegment::QuadTo(a, to) => outline.quad_to(point(a), point(to)),
            PathSegment::CubicTo(a, b, to) => outline.curve_to(point(a), point(b), point(to)),
            PathSegment::Close => outline.close_path(),
        }
    }
    let fill = |context: &mut RenderContext| -> Result<(), PaintError> {
        let Some(fill) = found.fill() else {
            return Ok(());
        };
        set_paint(context, library, fill.paint(), fill.opacity().get(), place)?;
        context.set_fill_rule(match fill.rule() {
            usvg::FillRule::NonZero => Fill::NonZero,
            usvg::FillRule::EvenOdd => Fill::EvenOdd,
        });
        context.fill_path(&outline);
        context.set_fill_rule(Fill::NonZero);
        context.reset_paint_transform();
        Ok(())
    };
    let stroke = |context: &mut RenderContext| -> Result<(), PaintError> {
        let Some(stroke) = found.stroke() else {
            return Ok(());
        };
        set_paint(
            context,
            library,
            stroke.paint(),
            stroke.opacity().get(),
            place,
        )?;
        let mut line = Stroke::new(f64::from(stroke.width().get()))
            .with_miter_limit(f64::from(stroke.miterlimit().get()))
            .with_caps(match stroke.linecap() {
                usvg::LineCap::Butt => Cap::Butt,
                usvg::LineCap::Round => Cap::Round,
                usvg::LineCap::Square => Cap::Square,
            })
            .with_join(match stroke.linejoin() {
                usvg::LineJoin::Miter | usvg::LineJoin::MiterClip => Join::Miter,
                usvg::LineJoin::Round => Join::Round,
                usvg::LineJoin::Bevel => Join::Bevel,
            });
        if let Some(dashes) = stroke.dasharray() {
            let dashes = dashes.iter().copied().map(f64::from);
            line = line.with_dashes(f64::from(stroke.dashoffset()), dashes);
        }
        context.set_stroke(line);
        context.stroke_path(&outline);
        context.reset_paint_transform();
        Ok(())
    };
    context.set_transform(place);
    match found.paint_order() {
        usvg::PaintOrder::FillAndStroke => fill(context).and_then(|()| stroke(context)),
        usvg::PaintOrder::StrokeAndFill => stroke(context).and_then(|()| fill(context)),
    }
}

fn set_paint(
    context: &mut RenderContext,
    library: &dyn Images,
    paint: &Paint,
    opacity: f32,
    place: Affine,
) -> Result<(), PaintError> {
    let color = |color: usvg::Color, opacity: f32| {
        AlphaColor::<Srgb>::from_rgb8(color.red, color.green, color.blue).with_alpha(opacity)
    };
    let stops = |stops: &[usvg::Stop]| -> Vec<ColorStop> {
        let all = stops.iter().map(|stop| {
            let shade = color(stop.color(), stop.opacity().get() * opacity);
            ColorStop::from((stop.offset().get(), shade))
        });
        all.collect()
    };
    let extend = |method: usvg::SpreadMethod| match method {
        usvg::SpreadMethod::Pad => Extend::Pad,
        usvg::SpreadMethod::Reflect => Extend::Reflect,
        usvg::SpreadMethod::Repeat => Extend::Repeat,
    };
    match paint {
        Paint::Color(found) => context.set_paint(color(*found, opacity)),
        Paint::LinearGradient(found) => {
            let start = (f64::from(found.x1()), f64::from(found.y1()));
            let end = (f64::from(found.x2()), f64::from(found.y2()));
            let gradient = Gradient::new_linear(start, end)
                .with_extend(extend(found.spread_method()))
                .with_interpolation_alpha_space(InterpolationAlphaSpace::Unpremultiplied)
                .with_stops(&*stops(found.stops()));
            context.set_paint(gradient);
            context.set_paint_transform(affine(found.transform()));
        }
        Paint::RadialGradient(found) => {
            let start = (f64::from(found.fx()), f64::from(found.fy()));
            let end = (f64::from(found.cx()), f64::from(found.cy()));
            let (inner, outer) = (found.fr().get(), found.r().get());
            let gradient = Gradient::new_two_point_radial(start, inner, end, outer)
                .with_extend(extend(found.spread_method()))
                .with_interpolation_alpha_space(InterpolationAlphaSpace::Unpremultiplied)
                .with_stops(&*stops(found.stops()));
            context.set_paint(gradient);
            context.set_paint_transform(affine(found.transform()));
        }
        Paint::Pattern(found) => {
            let own = affine(found.transform());
            let rect = found.rect();
            let (x, y) = (f64::from(rect.x()), f64::from(rect.y()));
            let (wide, high) = (f64::from(rect.width()), f64::from(rect.height()));
            // With as many pixels as it has on the page.
            let times = (place * own).determinant().abs().sqrt();
            let side = |side: f64| (side * times).ceil().clamp(1.0, MAX_TILE);
            let (width, height) = (side(wide), side(high));
            let to_tile = Affine::scale_non_uniform(width / wide, height / high)
                * Affine::translate((-x, -y));
            let mut tile = RenderContext::new(width as u16, height as u16);
            group(&mut tile, library, found.root(), to_tile)?;
            tile.flush();
            let mut pixels = Pixmap::new(width as u16, height as u16);
            tile.render(&mut pixels, &mut Resources::default());
            context.set_paint(Brush {
                image: ImageSource::Pixmap(Arc::new(pixels)),
                sampler: ImageSampler {
                    x_extend: Extend::Repeat,
                    y_extend: Extend::Repeat,
                    quality: ImageQuality::Medium,
                    alpha: opacity,
                },
            });
            context.set_paint_transform(own * to_tile.inverse());
        }
    }
    Ok(())
}

fn image_node(
    context: &mut RenderContext,
    library: &dyn Images,
    found: &usvg::Image,
    place: Affine,
) -> Result<(), PaintError> {
    let data = match found.kind() {
        ImageKind::SVG(tree) => return group(context, library, tree.root(), place),
        ImageKind::JPEG(data)
        | ImageKind::PNG(data)
        | ImageKind::GIF(data)
        | ImageKind::WEBP(data) => data,
    };
    // From `raster`, with the width and height before it.
    let data = data.get(PNG.len() + 8..).unwrap_or_default().to_vec();
    let image = library.open(data).map_err(PaintError::Edit)?;
    let size = found.size();
    let rect = Rect::new(0.0, 0.0, size.width().into(), size.height().into());
    pixmap(context, (&*image, library), &mut None, rect, rect, place)
}
