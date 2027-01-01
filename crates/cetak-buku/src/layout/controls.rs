//! Native-looking controls for the HTML form elements that are drawn statically.

use super::*;
use crate::style::{BorderStyle, Color, Overflow, Style, TextAlign, px as len_px};

pub(super) fn is_control(name: &str) -> bool {
    matches!(
        name,
        "progress" | "meter" | "button" | "select" | "input" | "textarea"
    )
}

const BLUE: [u8; 4] = [0, 117, 255, 255];
const WHITE: [u8; 4] = [255, 255, 255, 255];
const EDGE: [u8; 4] = [118, 118, 118, 255];
const PLACEHOLDER: [u8; 4] = [117, 117, 117, 255];
const TINY: f64 = 0.01;

type ControlPieces = Option<(Vec<Piece>, Option<Baseline>)>;

impl Layout<'_> {
    pub(super) fn control_natural(&mut self, node: usize) -> Result<(f64, f64), PaintError> {
        let name = self.name(node);
        let style = self.style(node);
        let em = style.em();
        Ok(match name {
            "progress" => (em * 10.0, em),
            "meter" => (em * 5.0, em),
            "button" => {
                let text = self.control_text(node);
                let width = self.control_measure(node, &text)?;
                let metrics = self.metrics(node)?;
                let height = line_height(&style, metrics).round().max(1.0);
                (width, height)
            }
            "select" => {
                self.check_closed_select(node)?;
                let labels = self.control_select_labels(node);
                let mut width = 0.0_f64;
                for label in &labels {
                    width = width.max(self.control_measure(node, label)?);
                }
                let metrics = self.metrics(node)?;
                let height = line_height(&style, metrics).round().max(1.0) + 2.0;
                (width + 21.0, height)
            }
            "input" => self.control_input_natural(node)?,
            "textarea" => self.control_textarea_natural(node)?,
            _ => (0.0, 0.0),
        })
    }

    pub(super) fn control_picture(
        &mut self,
        node: usize,
        area: Rect,
    ) -> Result<ControlPieces, PaintError> {
        match self.name(node) {
            "button" => {
                let text = self.control_text(node);
                self.control_button_picture(node, area, text)
            }
            "select" => self.control_select_picture(node, area),
            "input" => self.control_input_picture(node, area),
            "textarea" => self.control_textarea_picture(node, area),
            "progress" | "meter" => self.control_bar_picture(node, area),
            _ => Ok(None),
        }
    }

    fn check_closed_select(&self, node: usize) -> Result<(), PaintError> {
        let Some(element) = self.document.element(node) else {
            return Ok(());
        };
        let multiple = element.get("multiple").is_some();
        let large = element
            .get("size")
            .and_then(|one| one.trim().parse::<u32>().ok())
            .is_some_and(|one| one > 1);
        if multiple || large {
            return Err(self.unsupported(node, "a `<select>` with `multiple` or a `size` above 1"));
        }
        Ok(())
    }

    fn control_button_picture(
        &mut self,
        node: usize,
        area: Rect,
        text: String,
    ) -> Result<ControlPieces, PaintError> {
        let style = self.style(node);
        let metrics = self.metrics(node)?;
        let line = line_height(&style, metrics);
        let top = ((area.height - line) / 2.0).max(0.0);
        let width = self.control_measure(node, &text)?;
        let x = match style.text_align {
            TextAlign::Center => area.x + (area.width - width) / 2.0,
            TextAlign::End | TextAlign::Right => area.x + (area.width - width).max(0.0),
            _ => area.x,
        };
        let (above, _) = leaded(&style, metrics);
        let baseline_y = area.y + top + above;
        let mut pieces = Vec::new();
        self.control_write(&mut pieces, node, &style, &text, x, baseline_y)?;
        Ok(Some((pieces, None)))
    }

    fn control_select_picture(
        &mut self,
        node: usize,
        area: Rect,
    ) -> Result<ControlPieces, PaintError> {
        self.check_closed_select(node)?;
        let style = self.style(node);
        let text = self.control_selected_label(node);
        let metrics = self.metrics(node)?;
        let line = line_height(&style, metrics);
        let top = ((area.height - line) / 2.0).max(0.0);
        let (above, _) = leaded(&style, metrics);
        let baseline_y = area.y + top + above;
        let text_width = (area.width - 21.0).max(0.0);
        let mut inner = Vec::new();
        if !text.is_empty() {
            let shaped = self.shape_all(&text, &[(0, node)], None)?;
            let full: f64 = shaped.iter().map(|(_, one)| one.width).sum();
            let start = match style.text_align {
                TextAlign::Center => ((text_width - full) / 2.0).max(0.0),
                TextAlign::End | TextAlign::Right => (text_width - full).max(0.0),
                _ => 0.0,
            };
            let mut pen = start;
            for (_, letters) in &shaped {
                if pen + letters.width > text_width + TINY && pen > start {
                    break;
                }
                self.write(node, letters, &style, (pen, top + above), &mut inner)?;
                pen += letters.width;
            }
        }
        let mut pieces = Vec::new();
        if !inner.is_empty() {
            pieces.push(clipped(
                area,
                text_width,
                area.height,
                inner,
                style.writing_mode,
            ));
        }
        let arrow = Style {
            color: Color::Rgba([0, 0, 0, 255]),
            ..Style::default()
        };
        let (arrow_w, arrow_h) = (7.0_f64, 4.0_f64);
        let rx = area.x + (area.width - 12.0 - arrow_w).max(0.0);
        let ry = area.y + (area.height - arrow_h) / 2.0 + 0.5;
        pieces.push(Piece::Triangle(
            Rc::new(arrow),
            Rect {
                x: rx,
                y: ry,
                width: arrow_w,
                height: arrow_h,
            },
            true,
        ));
        Ok(Some((
            pieces,
            Some(Baseline {
                y: baseline_y,
                middle: area.y + area.height / 2.0,
            }),
        )))
    }

    fn control_bar_picture(
        &mut self,
        node: usize,
        area: Rect,
    ) -> Result<ControlPieces, PaintError> {
        let name = self.name(node);
        let Some(element) = self.document.element(node) else {
            return Ok(None);
        };
        let piece = match name {
            "progress" => {
                let fraction = progress_fraction(element);
                let (color, fraction) = match fraction {
                    Some(one) => ([0, 117, 255, 255], one),
                    None => ([0, 117, 255, 255], 0.3),
                };
                bar_piece(area, [239, 239, 239, 255], color, fraction)
            }
            "meter" => {
                let (fraction, color) = meter_state(element);
                bar_piece(area, [203, 203, 203, 255], color, fraction)
            }
            _ => return Ok(None),
        };
        Ok(Some((vec![piece], None)))
    }

    // ---- input ----

    fn input_type(&self, node: usize) -> String {
        self.document
            .element(node)
            .and_then(|one| one.get("type"))
            .map_or_else(|| "text".to_owned(), |one| one.trim().to_ascii_lowercase())
    }

    fn control_input_natural(&mut self, node: usize) -> Result<(f64, f64), PaintError> {
        let kind = self.input_type(node);
        let style = self.style(node);
        let metrics = self.metrics(node)?;
        let line = line_height(&style, metrics).round().max(1.0);
        let em = style.em();
        Ok(match kind.as_str() {
            "checkbox" | "radio" => (13.0, 13.0),
            "submit" | "reset" | "button" => {
                let text = self.input_label(node, &kind);
                (self.control_measure(node, &text)?, line)
            }
            "image" => {
                let link = self
                    .document
                    .element(node)
                    .and_then(|one| one.get("src"))
                    .unwrap_or_default();
                if link.is_empty() {
                    (0.0, 0.0)
                } else {
                    match self.image(node, link)? {
                        Source::Pixels(at) => self.size(at),
                        Source::Svg(found) => svg::size_of(&found),
                    }
                }
            }
            "hidden" => (0.0, 0.0),
            "file" | "date" | "month" | "week" | "time" | "datetime-local" | "datetime"
            | "range" | "color" => {
                return Err(self.unsupported(node, format!("an `<input>` of type `{kind}`")));
            }
            _ => {
                let size = self
                    .document
                    .element(node)
                    .and_then(|one| one.get("size"))
                    .and_then(|one| one.trim().parse::<f64>().ok())
                    .filter(|one| one.is_finite() && *one > 0.0)
                    .map(|one| one.min(100_000.0))
                    .unwrap_or(20.0);
                (size * em * 0.525 + 5.0, line)
            }
        })
    }

    fn input_label(&self, node: usize, kind: &str) -> String {
        let value = self
            .document
            .element(node)
            .and_then(|one| one.get("value"))
            .map(str::to_owned);
        match (kind, value) {
            ("submit", None) => "Submit".to_owned(),
            ("reset", None) => "Reset".to_owned(),
            (_, Some(value)) => value.split_whitespace().collect::<Vec<_>>().join(" "),
            (_, None) => String::new(),
        }
    }

    fn control_input_picture(
        &mut self,
        node: usize,
        area: Rect,
    ) -> Result<ControlPieces, PaintError> {
        let kind = self.input_type(node);
        let style = self.style(node);
        let metrics = self.metrics(node)?;
        let line = line_height(&style, metrics);
        let top = ((area.height - line) / 2.0).max(0.0);
        let (above, _) = leaded(&style, metrics);
        let baseline_y = area.y + top + above;
        match kind.as_str() {
            "hidden" => Ok(Some((Vec::new(), None))),
            "checkbox" => {
                let checked = self
                    .document
                    .element(node)
                    .is_some_and(|one| one.get("checked").is_some());
                let disabled = control_disabled(self.document, node);
                let mut pieces = Vec::new();
                if checked {
                    pieces.push(rounded_box(
                        area,
                        if disabled { [170, 170, 170, 255] } else { BLUE },
                        None,
                        1.0,
                        2.0,
                    ));
                    if area.width > 2.0 && area.height > 2.0 {
                        let inner = Rect {
                            x: area.x + 0.5,
                            y: area.y + 0.5,
                            width: (area.width - 1.0).max(0.0),
                            height: (area.height - 1.0).max(0.0),
                        };
                        pieces.push(Piece::Check(inner, WHITE));
                    }
                } else {
                    pieces.push(rounded_box(
                        area,
                        WHITE,
                        Some(if disabled { [200, 200, 200, 255] } else { EDGE }),
                        1.0,
                        2.0,
                    ));
                }
                Ok(Some((pieces, None)))
            }
            "radio" => {
                let checked = self
                    .document
                    .element(node)
                    .is_some_and(|one| one.get("checked").is_some());
                let disabled = control_disabled(self.document, node);
                let color = if disabled { [170, 170, 170, 255] } else { BLUE };
                let mut pieces = Vec::new();
                if checked {
                    pieces.push(circle(area, color));
                    let white = inset(area, 1.75);
                    pieces.push(circle(white, WHITE));
                    pieces.push(circle(inset(area, 3.25), color));
                } else {
                    pieces.push(rounded_box(
                        area,
                        WHITE,
                        Some(if disabled { [200, 200, 200, 255] } else { EDGE }),
                        1.0,
                        area.width.min(area.height) / 2.0,
                    ));
                }
                Ok(Some((pieces, None)))
            }
            "submit" | "reset" | "button" => {
                let text = self.input_label(node, &kind);
                self.control_button_picture(node, area, text)
            }
            "image" => {
                let link = self
                    .document
                    .element(node)
                    .and_then(|one| one.get("src"))
                    .unwrap_or_default();
                if link.is_empty() {
                    return Ok(Some((Vec::new(), None)));
                }
                let fit = style.object_fit;
                let pos = style.object_position;
                let mut pieces = Vec::new();
                match self.image(node, link)? {
                    Source::Pixels(image) => {
                        let rect = fitted(self.size(image), area, fit, pos);
                        let clip = (fit != ObjectFit::Fill).then_some(area);
                        pieces.push(Piece::Picture(Picture { image, rect, clip }));
                    }
                    Source::Svg(found) => {
                        let rect = fitted(svg::size_of(&found), area, fit, pos);
                        let size = (rect.width, rect.height);
                        let drawing = Svg::of_file(&found, link, size, self.svg_book(node))?;
                        pieces.push(Piece::Svg(Rc::new(drawing), rect, area));
                    }
                }
                Ok(Some((pieces, None)))
            }
            "file" | "date" | "month" | "week" | "time" | "datetime-local" | "datetime"
            | "range" | "color" => {
                Err(self.unsupported(node, format!("an `<input>` of type `{kind}`")))
            }
            _ => {
                let element = self.document.element(node);
                let value = element
                    .and_then(|one| one.get("value"))
                    .unwrap_or_default()
                    .to_owned();
                let placeholder = element
                    .and_then(|one| one.get("placeholder"))
                    .unwrap_or_default()
                    .to_owned();
                let (text, placeholder_shown) = if value.is_empty() && !placeholder.is_empty() {
                    (placeholder, true)
                } else {
                    (value, false)
                };
                let text = if kind == "password" && !placeholder_shown {
                    "\u{2022}".repeat(text.chars().count())
                } else {
                    text
                };
                let text_style = if placeholder_shown {
                    let mut muted = (*style).clone();
                    muted.color = Color::Rgba(PLACEHOLDER);
                    Rc::new(muted)
                } else {
                    Rc::clone(&style)
                };
                let mut inner = Vec::new();
                if !text.is_empty() {
                    let width = self.control_measure(node, &text)?;
                    let x = align_x(&style, area.width, width);
                    self.control_write(&mut inner, node, &text_style, &text, x, top + above)?;
                }
                let pieces = vec![clipped(
                    area,
                    area.width,
                    area.height,
                    inner,
                    style.writing_mode,
                )];
                Ok(Some((
                    pieces,
                    Some(Baseline {
                        y: baseline_y,
                        middle: area.y + area.height / 2.0,
                    }),
                )))
            }
        }
    }

    // ---- textarea ----

    fn control_textarea_natural(&mut self, node: usize) -> Result<(f64, f64), PaintError> {
        let style = self.style(node);
        let metrics = self.metrics(node)?;
        let line = line_height(&style, metrics).round().max(1.0);
        let element = self.document.element(node);
        let cols = element
            .and_then(|one| one.get("cols"))
            .and_then(|one| one.trim().parse::<f64>().ok())
            .filter(|one| one.is_finite() && *one > 0.0)
            .map(|one| one.min(100_000.0))
            .unwrap_or(20.0);
        let rows = element
            .and_then(|one| one.get("rows"))
            .and_then(|one| one.trim().parse::<f64>().ok())
            .filter(|one| one.is_finite() && *one > 0.0)
            .map(|one| one.min(100_000.0))
            .unwrap_or(2.0);
        let char_w = self.control_measure(node, "0")?;
        let width = cols * char_w + 16.0;
        let height = (rows * line).max(1.0);
        Ok((width, height))
    }

    fn control_textarea_picture(
        &mut self,
        node: usize,
        area: Rect,
    ) -> Result<ControlPieces, PaintError> {
        let style = self.style(node);
        let metrics = self.metrics(node)?;
        let line = line_height(&style, metrics);
        let (above, _) = leaded(&style, metrics);
        let raw = self.document.text(node);
        let value = raw.trim_matches('\n').to_owned();
        let placeholder = self
            .document
            .element(node)
            .and_then(|one| one.get("placeholder"))
            .unwrap_or_default()
            .to_owned();
        let (text, placeholder_shown) = if value.is_empty() && !placeholder.is_empty() {
            (placeholder, true)
        } else {
            (value, false)
        };
        let text_style = if placeholder_shown {
            let mut muted = (*style).clone();
            muted.color = Color::Rgba(PLACEHOLDER);
            Rc::new(muted)
        } else {
            Rc::clone(&style)
        };
        let width = area.width.max(1.0);
        let mut inner = Vec::new();
        if !text.is_empty() {
            let lines = self.control_wrap(node, &text, width)?;
            for (at, text) in lines.into_iter().enumerate() {
                if text.is_empty() {
                    continue;
                }
                let y = above + line * at as f64;
                let x = align_x(&style, width, self.control_measure(node, &text)?);
                self.control_write(&mut inner, node, &text_style, &text, x, y)?;
            }
        }
        let pieces = vec![clipped(
            area,
            area.width,
            area.height,
            inner,
            style.writing_mode,
        )];
        let baseline_y = area.y + above;
        Ok(Some((
            pieces,
            Some(Baseline {
                y: baseline_y,
                middle: area.y + area.height / 2.0,
            }),
        )))
    }

    fn control_wrap(
        &mut self,
        node: usize,
        text: &str,
        width: f64,
    ) -> Result<Vec<String>, PaintError> {
        let mut lines = Vec::new();
        for paragraph in text.split('\n') {
            if paragraph.is_empty() {
                lines.push(String::new());
                continue;
            }
            let shaped = self.shape_all(paragraph, &[(0, node)], None)?;
            if shaped.is_empty() {
                lines.push(String::new());
                continue;
            }
            let starts: Vec<usize> = shaped.iter().map(|&(at, _)| at).collect();
            let mut prefix = Vec::with_capacity(shaped.len() + 1);
            prefix.push(0.0_f64);
            for (_, letters) in &shaped {
                prefix.push(prefix.last().copied().unwrap_or(0.0) + letters.width);
            }
            let mut line_start = 0usize;
            let mut last_space = None;
            let mut at = 0usize;
            while at < shaped.len() {
                if prefix[at + 1] - prefix[line_start] > width + TINY && at > line_start {
                    let cut = last_space
                        .filter(|&one| one > line_start && one <= at)
                        .unwrap_or(at);
                    let end = if cut < shaped.len() {
                        starts[cut]
                    } else {
                        paragraph.len()
                    };
                    lines.push(paragraph[starts[line_start]..end].to_owned());
                    line_start = cut;
                    last_space = None;
                    continue;
                }
                if shaped[at].1.text.chars().all(char::is_whitespace) {
                    last_space = Some(at + 1);
                }
                at += 1;
            }
            lines.push(paragraph[starts[line_start]..].to_owned());
        }
        Ok(lines)
    }

    // ---- helpers ----

    fn control_text(&self, node: usize) -> String {
        self.document
            .text(node)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn control_option_nodes(&self, node: usize) -> Vec<usize> {
        let mut found = Vec::new();
        for &child in &self.document.nodes[node].children {
            let Some(element) = self.document.element(child) else {
                continue;
            };
            if element.name == "option" {
                found.push(child);
            } else if element.name == "optgroup" {
                for &inner in &self.document.nodes[child].children {
                    if self
                        .document
                        .element(inner)
                        .is_some_and(|one| one.name == "option")
                    {
                        found.push(inner);
                    }
                }
            }
        }
        found
    }

    fn control_option_label(&self, option: usize) -> String {
        let element = self.document.element(option);
        if let Some(label) = element.and_then(|one| one.get("label"))
            && !label.trim().is_empty()
        {
            return label.split_whitespace().collect::<Vec<_>>().join(" ");
        }
        self.document
            .text(option)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn control_select_labels(&self, node: usize) -> Vec<String> {
        self.control_option_nodes(node)
            .into_iter()
            .map(|option| self.control_option_label(option))
            .collect()
    }

    fn control_selected_label(&self, node: usize) -> String {
        let options = self.control_option_nodes(node);
        let chosen = options
            .iter()
            .copied()
            .find(|&one| {
                self.document
                    .element(one)
                    .is_some_and(|element| element.get("selected").is_some())
            })
            .or_else(|| options.first().copied());
        chosen.map_or_else(String::new, |option| self.control_option_label(option))
    }

    fn control_measure(&mut self, node: usize, text: &str) -> Result<f64, PaintError> {
        if text.is_empty() {
            return Ok(0.0);
        }
        let shaped = self.shape_all(text, &[(0, node)], None)?;
        Ok(shaped.iter().map(|(_, letters)| letters.width).sum())
    }

    fn control_write(
        &mut self,
        out: &mut Vec<Piece>,
        node: usize,
        style: &Rc<Style>,
        text: &str,
        x: f64,
        baseline: f64,
    ) -> Result<f64, PaintError> {
        if text.is_empty() {
            return Ok(0.0);
        }
        let shaped = self.shape_all(text, &[(0, node)], None)?;
        let mut pen = x;
        for (_, letters) in &shaped {
            self.write(node, letters, style, (pen, baseline), out)?;
            pen += letters.width;
        }
        Ok(pen - x)
    }
}

fn align_x(style: &Style, room: f64, width: f64) -> f64 {
    let rtl = style.is_rtl();
    let end = (room - width).max(0.0);
    match style.text_align {
        TextAlign::Center => (room - width) / 2.0,
        TextAlign::End if rtl => 0.0,
        TextAlign::End => end,
        TextAlign::Start if rtl => end,
        TextAlign::Start => 0.0,
        TextAlign::Right if rtl => 0.0,
        TextAlign::Right => end,
        TextAlign::Left if rtl => end,
        TextAlign::Left => 0.0,
        _ => 0.0,
    }
}

fn control_disabled(document: &Document, at: usize) -> bool {
    let Some(element) = document.element(at) else {
        return false;
    };
    if element.get("disabled").is_some() {
        return true;
    }
    let mut parent = document.nodes[at].parent;
    while let Some(cur) = parent {
        if let Some(ancestor) = document.element(cur)
            && matches!(ancestor.name.as_str(), "optgroup" | "fieldset")
            && ancestor.get("disabled").is_some()
        {
            return true;
        }
        parent = document.nodes[cur].parent;
    }
    false
}

fn progress_fraction(element: &crate::doc::Element) -> Option<f64> {
    let value = element.get("value")?.trim().parse::<f64>().ok()?;
    if !value.is_finite() {
        return None;
    }
    let max = element
        .get("max")
        .and_then(|one| one.trim().parse::<f64>().ok())
        .filter(|one| one.is_finite() && *one > 0.0)
        .unwrap_or(1.0);
    let value = value.clamp(0.0, max);
    Some(value / max)
}

fn meter_state(element: &crate::doc::Element) -> (f64, [u8; 4]) {
    let number = |name: &str, fallback: Option<f64>| {
        element
            .get(name)
            .and_then(|one| one.trim().parse::<f64>().ok())
            .filter(|one| one.is_finite())
            .or(fallback)
    };
    let min = number("min", Some(0.0)).unwrap_or(0.0);
    let max = number("max", Some(1.0)).unwrap_or(1.0);
    let span = max - min;
    let span = if span.is_finite() && span > 0.0 {
        span
    } else {
        1.0
    };
    let top = min + span;
    let value = number("value", None).unwrap_or(min).clamp(min, top);
    let low = number("low", Some(min)).unwrap_or(min).clamp(min, top);
    let high = number("high", Some(top)).unwrap_or(top).clamp(min, top);
    let optimum = number("optimum", Some((low + high) / 2.0))
        .unwrap_or((low + high) / 2.0)
        .clamp(min, top);
    let bucket = |one: f64| {
        if one < low {
            0
        } else if one > high {
            2
        } else {
            1
        }
    };
    let good = bucket(optimum) == bucket(value);
    let bad = (bucket(optimum) == 0 && bucket(value) == 2)
        || (bucket(optimum) == 2 && bucket(value) == 0);
    let color = if good {
        [16, 124, 16, 255]
    } else if bad {
        [209, 52, 56, 255]
    } else {
        [255, 185, 0, 255]
    };
    let fraction = ((value - min) / span).clamp(0.0, 1.0);
    (if fraction.is_nan() { 0.0 } else { fraction }, color)
}

/// A rounded bar with the value filled from the left. The visible bar is half the element's height.
fn bar_piece(area: Rect, track: [u8; 4], fill: [u8; 4], fraction: f64) -> Piece {
    let height = (area.height / 2.0).max(1.0);
    let y = area.y + (area.height - height) / 2.0;
    let radius = height / 2.0;
    let round = len_px(radius);
    let track_style = Style {
        background_color: Color::Rgba(track),
        overflow: Overflow::Hidden,
        top_left: [round; 2],
        top_right: [round; 2],
        bottom_right: [round; 2],
        bottom_left: [round; 2],
        ..Style::default()
    };
    let width = area.width * fraction.clamp(0.0, 1.0);
    let mut pieces = Vec::new();
    if width > 0.0 {
        pieces.push(rounded_box(
            Rect {
                x: 0.0,
                y: 0.0,
                width,
                height,
            },
            fill,
            None,
            0.0,
            0.0,
        ));
    }
    Piece::Block(Fragment {
        node: None,
        style: Rc::new(track_style),
        rect: Rect {
            x: area.x,
            y,
            width: area.width,
            height,
        },
        look: Look::default(),
        pieces,
    })
}

fn inset(area: Rect, by: f64) -> Rect {
    Rect {
        x: area.x + by,
        y: area.y + by,
        width: (area.width - 2.0 * by).max(0.0),
        height: (area.height - 2.0 * by).max(0.0),
    }
}

fn rounded_box(
    area: Rect,
    background: [u8; 4],
    border: Option<[u8; 4]>,
    border_width: f64,
    radius: f64,
) -> Piece {
    let round = len_px(radius);
    let mut style = Style {
        background_color: Color::Rgba(background),
        top_left: [round; 2],
        top_right: [round; 2],
        bottom_right: [round; 2],
        bottom_left: [round; 2],
        ..Style::default()
    };
    if let Some(color) = border {
        let width = len_px(border_width);
        let color = Color::Rgba(color);
        style.border_top_width = width;
        style.border_right_width = width;
        style.border_bottom_width = width;
        style.border_left_width = width;
        style.border_top_style = BorderStyle::Solid;
        style.border_right_style = BorderStyle::Solid;
        style.border_bottom_style = BorderStyle::Solid;
        style.border_left_style = BorderStyle::Solid;
        style.border_top_color = color;
        style.border_right_color = color;
        style.border_bottom_color = color;
        style.border_left_color = color;
    }
    Piece::Block(Fragment {
        node: None,
        style: Rc::new(style),
        rect: area,
        look: Look::default(),
        pieces: Vec::new(),
    })
}

fn circle(area: Rect, color: [u8; 4]) -> Piece {
    rounded_box(area, color, None, 0.0, area.width.min(area.height) / 2.0)
}

/// Clips a control's text to its content area.
fn clipped(
    area: Rect,
    width: f64,
    height: f64,
    pieces: Vec<Piece>,
    writing_mode: WritingMode,
) -> Piece {
    Piece::Block(Fragment {
        node: None,
        style: Rc::new(Style {
            overflow: Overflow::Hidden,
            writing_mode,
            ..Style::default()
        }),
        rect: Rect {
            x: area.x,
            y: area.y,
            width,
            height,
        },
        look: Look::default(),
        pieces,
    })
}
