//! Feature-independent tests of the 0.2 public API additions: `probe`,
//! `Item::Glyph::advance`, the `GlyphId` newtype, and Arabic-text detection.

use formulary::{layout, layout_with_fonts, parse, GlyphId, Item, LayoutOptions, MathFont};

fn stix() -> Vec<u8> {
    std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/fonts/STIXTwoMath-Regular.otf"
    ))
    .expect("vendored test font")
}

#[test]
fn probe_accepts_math_font_and_agrees_with_new() {
    let data = stix();
    assert!(MathFont::probe(&data, 0));
    assert!(MathFont::new(&data, 0).is_ok());
}

#[test]
fn probe_rejects_non_fonts() {
    assert!(!MathFont::probe(&[], 0));
    assert!(!MathFont::probe(b"definitely not a font", 0));
    assert!(!MathFont::probe(&stix()[..64], 0));
}

#[test]
fn probe_rejects_font_without_math_table() {
    // Rename the MATH tag in the table directory so the same otherwise-valid
    // font no longer carries one.
    let mut data = stix();
    let num_tables = u16::from_be_bytes([data[4], data[5]]) as usize;
    let mut renamed = false;
    for i in 0..num_tables {
        let at = 12 + 16 * i;
        if &data[at..at + 4] == b"MATH" {
            data[at..at + 4].copy_from_slice(b"XATH");
            renamed = true;
        }
    }
    assert!(renamed, "test font should have a MATH table to rename");
    assert!(!MathFont::probe(&data, 0));
    assert!(MathFont::new(&data, 0).is_err());
}

#[test]
fn glyph_items_carry_the_nominal_advance() {
    let data = stix();
    let font = MathFont::new(&data, 0).unwrap();
    let tree = parse("<math><mi>x</mi></math>").unwrap();
    let laid = layout(&tree, &font, &LayoutOptions { font_size: 16.0 });
    let glyphs: Vec<_> = laid
        .items
        .iter()
        .filter_map(|item| match *item {
            Item::Glyph { id, advance, .. } => Some((id, advance)),
            _ => None,
        })
        .collect();
    assert_eq!(glyphs.len(), 1);
    let (id, advance) = glyphs[0];
    assert!(id != GlyphId(0, 0), "x should map to a real glyph");
    assert!(advance > 0.0);
    // The nominal advance and the run width coincide here because a lone
    // glyph gets no kerning and STIX applies no GPOS width adjustment to
    // it — an empirical check on the vendored font, not a contract: shaped
    // runs may bake different spacing into positions than the nominal
    // advance reports.
    assert!((advance - laid.width).abs() < 1e-4);
}

#[test]
fn advance_scales_with_font_size() {
    let data = stix();
    let font = MathFont::new(&data, 0).unwrap();
    let tree = parse("<math><mn>7</mn></math>").unwrap();
    let advance_at = |size: f32| {
        let laid = layout(&tree, &font, &LayoutOptions { font_size: size });
        laid.items
            .iter()
            .find_map(|item| match *item {
                Item::Glyph { advance, .. } => Some(advance),
                _ => None,
            })
            .unwrap()
    };
    let a16 = advance_at(16.0);
    let a32 = advance_at(32.0);
    assert!((a32 - 2.0 * a16).abs() < 1e-3);
}

#[test]
fn arabic_text_detection() {
    let has = |markup: &str| parse(markup).unwrap().has_arabic_text();
    assert!(!has("<math><mi>x</mi><mo>+</mo><mn>2</mn></math>"));
    // An Arabic letter in a token.
    assert!(has("<math><mi>\u{0633}</mi></math>"));
    // Nested inside structure.
    assert!(has(
        "<math><mfrac><mn>1</mn><mrow><mi>\u{0645}</mi></mrow></mfrac></math>"
    ));
    assert!(has(
        "<math><mtable><mtr><mtd><mtext>\u{FEB3}</mtext></mtd></mtr></mtable></math>"
    ));
    // Arabic Mathematical Alphabetic Symbols block.
    assert!(has("<math><mi>\u{1EE00}</mi></math>"));
    // Latin structure under dir=rtl is NOT flagged: the gate is Arabic
    // text, not RTL layout.
    assert!(!has("<math dir=\"rtl\"><msqrt><mi>x</mi></msqrt></math>"));
}

#[test]
fn tokens_keep_source_text_for_words() {
    let data = stix();
    let font = MathFont::new(&data, 0).unwrap();
    let tree = parse("<math><mi>x</mi><mo>+</mo><mn>2</mn></math>").unwrap();
    let laid = layout(&tree, &font, &LayoutOptions { font_size: 16.0 });
    let words: Vec<&str> = laid.words.iter().map(|word| word.text.as_str()).collect();
    assert_eq!(words, ["x", "+", "2"]);
    assert!(laid.words.iter().all(|word| word.width > 0.0));
}

#[test]
fn ms_is_not_a_space_like_operand() {
    let data = stix();
    let font = MathFont::new(&data, 0).unwrap();
    let opts = LayoutOptions { font_size: 18.0 }; // 1/18 em == 1 unit
    let spaced = layout(
        &parse("<math><ms lquote=\"\" rquote=\"\">a</ms><mo>+</mo><mn>1</mn></math>").unwrap(),
        &font,
        &opts,
    );
    let bare = layout(
        &parse("<math><ms lquote=\"\" rquote=\"\">a</ms><mtext>+</mtext><mn>1</mn></math>")
            .unwrap(),
        &font,
        &opts,
    );
    assert!((spaced.width - bare.width - 8.0).abs() < 1e-3);
    // mtext is space-like, so the minus before an identifier stays prefix.
    let after_mtext = layout(
        &parse("<math><mtext>pad</mtext><mo>&#x2212;</mo><mi>b</mi></math>").unwrap(),
        &font,
        &opts,
    );
    let as_text = layout(
        &parse("<math><mtext>pad</mtext><mtext>&#x2212;</mtext><mi>b</mi></math>").unwrap(),
        &font,
        &opts,
    );
    assert!((after_mtext.width - as_text.width).abs() < 1e-3);
}

#[test]
fn layout_with_fonts_selects_face_per_element() {
    let data = stix();
    let first = MathFont::new(&data, 0).unwrap();
    // A global face id that is not the font list index, to check that the
    // layout reports face ids rather than font list indices.
    let second = MathFont::with_math_face_ids(&data, 0, &data, 0, 7, &[]).unwrap();
    let tree = parse(r#"<math><mi>x</mi><mo data-cetak-face="1">+</mo><mn>2</mn></math>"#).unwrap();
    let laid = layout_with_fonts(&tree, &[first, second], &LayoutOptions { font_size: 16.0 });
    let faces: Vec<u8> = laid
        .items
        .iter()
        .filter_map(|item| match *item {
            Item::Glyph { id, .. } => Some(id.face()),
            _ => None,
        })
        .collect();
    assert_eq!(faces, [0, 7, 0]);
    let word_faces: Vec<u8> = laid.words.iter().map(|word| word.face).collect();
    assert_eq!(word_faces, [0, 7, 0]);
    let fonts = [
        MathFont::new(&data, 0).unwrap(),
        MathFont::with_math_face_ids(&data, 0, &data, 0, 7, &[]).unwrap(),
    ];
    let svg = formulary::svg::to_svg_with_fonts(&laid, &fonts);
    assert!(svg.contains("<path"));
}

#[test]
fn face_override_out_of_range_is_ignored() {
    let data = stix();
    let font = MathFont::new(&data, 0).unwrap();
    let tree = parse(r#"<math><mo data-cetak-face="99">+</mo></math>"#).unwrap();
    let laid = layout_with_fonts(&tree, &[font], &LayoutOptions { font_size: 16.0 });
    assert_eq!(laid.words.len(), 1);
    assert_eq!(laid.words[0].face, 0);
}
