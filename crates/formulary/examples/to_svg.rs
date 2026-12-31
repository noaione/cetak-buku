//! Renders a MathML fragment to an SVG, for comparing `formulary` with a browser.
//!
//! `to_svg [--size N] [--font PATH] [FILE]` reads `FILE`, or stdin when it is absent, and writes the SVG to stdout.

use std::io::{self, Read};
use std::path::PathBuf;
use std::process::ExitCode;

use formulary::{layout, parse, LayoutOptions, MathFont};

fn main() -> ExitCode {
    let mut size = 32.0_f32;
    let mut font_path = None;
    let mut input = None;
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--size") => {
                let Some(value) = args
                    .next()
                    .and_then(|one| one.to_str().and_then(|one| one.parse().ok()))
                else {
                    eprintln!("usage: to_svg [--size N] [--font PATH] [FILE]");
                    return ExitCode::FAILURE;
                };
                size = value;
            }
            Some("--font") => {
                let Some(value) = args.next() else {
                    eprintln!("usage: to_svg [--size N] [--font PATH] [FILE]");
                    return ExitCode::FAILURE;
                };
                font_path = Some(PathBuf::from(value));
            }
            _ => input = Some(PathBuf::from(arg)),
        }
    }
    match run(size, font_path, input) {
        Ok(svg) => {
            print!("{svg}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run(
    size: f32,
    font_path: Option<PathBuf>,
    input: Option<PathBuf>,
) -> Result<String, Box<dyn std::error::Error>> {
    let path = font_path.unwrap_or_else(|| {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("fonts")
            .join("STIXTwoMath-Regular.otf")
    });
    let data = std::fs::read(path)?;
    let font = MathFont::new(&data, 0)?;
    let markup = match input {
        Some(path) => std::fs::read_to_string(path)?,
        None => {
            let mut text = String::new();
            io::stdin().read_to_string(&mut text)?;
            text
        }
    };
    let tree = parse(&markup)?;
    let laid = layout(&tree, &font, &LayoutOptions { font_size: size });
    Ok(formulary::svg::to_svg(&laid, &font))
}
