//! Lengths that are more than a number and a unit: `calc()`, `min()`, `max()` and `clamp()`.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use cssparser::{ParseError, Parser, Token};

use crate::css::word;
use crate::style::{Length, Unit, Units, px};

type Parsed<T> = Result<T, ParseError<()>>;

const FUNCTIONS: [&str; 22] = [
    "calc", "min", "max", "clamp", "sin", "cos", "tan", "asin", "acos", "atan", "atan2", "pow",
    "sqrt", "hypot", "log", "exp", "abs", "sign", "mod", "rem", "round", "tan2",
];

#[derive(Debug, Clone, PartialEq)]
pub enum Calc {
    One(Length),
    /// A part of the whole, and pixels. All that is left of most once units are known.
    Line(f64, f64),
    Sum(Vec<Calc>),
    Times(f64, Box<Calc>),
    Min(Vec<Calc>),
    Max(Vec<Calc>),
    Abs(Box<Calc>),
    Mod(Box<Calc>, Box<Calc>),
    Rem(Box<Calc>, Box<Calc>),
    Round(Round, Box<Calc>, Option<Box<Calc>>),
    Hypot(Vec<Calc>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Round {
    Nearest,
    Up,
    Down,
    ToZero,
}

impl Calc {
    pub fn of_length(length: Length) -> Self {
        match length.unit {
            Unit::Calc(calc) => calc.clone(),
            _ => Self::One(length).simple(),
        }
    }

    /// In pixels, once [`Self::compute`] has turned the units into those.
    pub fn of(&self, whole: f64) -> f64 {
        let all = |all: &[Self]| all.iter().map(|one| one.of(whole)).collect::<Vec<_>>();
        match self {
            Self::One(length) => length.of(whole),
            Self::Line(part, pixels) => part * whole + pixels,
            Self::Sum(parts) => all(parts).iter().sum(),
            Self::Times(times, one) => times * one.of(whole),
            Self::Min(parts) => all(parts).into_iter().fold(f64::INFINITY, f64::min),
            Self::Max(parts) => all(parts).into_iter().fold(f64::NEG_INFINITY, f64::max),
            Self::Abs(one) => one.of(whole).abs(),
            Self::Mod(a, b) => {
                let (a, b) = (a.of(whole), b.of(whole));
                if b == 0.0 {
                    f64::NAN
                } else {
                    a - b * (a / b).floor()
                }
            }
            Self::Rem(a, b) => {
                let (a, b) = (a.of(whole), b.of(whole));
                if b == 0.0 { f64::NAN } else { a % b }
            }
            Self::Round(mode, a, b) => {
                let a = a.of(whole);
                let b = b.as_ref().map_or(1.0, |b| b.of(whole));
                if b == 0.0 {
                    return f64::NAN;
                }
                let value = match mode {
                    Round::Nearest => (a / b).round(),
                    Round::Up => (a / b).ceil(),
                    Round::Down => (a / b).floor(),
                    Round::ToZero => (a / b).trunc(),
                };
                value * b
            }
            Self::Hypot(parts) => all(parts)
                .into_iter()
                .map(|one| one * one)
                .sum::<f64>()
                .sqrt(),
        }
    }

    pub fn compute(&self, units: &Units) -> Self {
        let all = |all: &[Self]| all.iter().map(|one| one.compute(units)).collect();
        let new = match self {
            Self::One(length) => Self::One(length.compute(units)),
            Self::Line(..) => self.clone(),
            Self::Sum(parts) => Self::Sum(all(parts)),
            Self::Times(times, one) => Self::Times(*times, Box::new(one.compute(units))),
            Self::Min(parts) => Self::Min(all(parts)),
            Self::Max(parts) => Self::Max(all(parts)),
            Self::Abs(one) => Self::Abs(Box::new(one.compute(units))),
            Self::Mod(a, b) => Self::Mod(Box::new(a.compute(units)), Box::new(b.compute(units))),
            Self::Rem(a, b) => Self::Rem(Box::new(a.compute(units)), Box::new(b.compute(units))),
            Self::Round(mode, a, b) => Self::Round(
                *mode,
                Box::new(a.compute(units)),
                b.as_ref().map(|b| Box::new(b.compute(units))),
            ),
            Self::Hypot(parts) => Self::Hypot(all(parts)),
        };
        new.simple()
    }

    /// As few parts as it needs, so that one without a percentage is only pixels.
    fn simple(self) -> Self {
        let line = |one: &Self| match one {
            Self::Line(part, pixels) => Some((*part, *pixels)),
            _ => None,
        };
        let lines = |all: &[Self]| all.iter().map(line).collect::<Option<Vec<_>>>();
        let found = match &self {
            Self::One(Length { value, unit }) => match unit {
                Unit::Px => Some((0.0, *value)),
                Unit::Percent => Some((*value, 0.0)),
                _ => None,
            },
            Self::Sum(all) => lines(all).map(|all| {
                let sum = |(a, b), (c, d)| (a + c, b + d);
                all.into_iter().fold((0.0, 0.0), sum)
            }),
            Self::Times(times, one) => line(one).map(|(a, b)| (a * times, b * times)),
            Self::Min(all) | Self::Max(all) => lines(all)
                .filter(|all| all.iter().all(|one| one.0 == 0.0))
                .map(|_| (0.0, self.of(0.0))),
            Self::Line(..)
            | Self::Abs(_)
            | Self::Mod(..)
            | Self::Rem(..)
            | Self::Round(..)
            | Self::Hypot(_) => None,
        };
        found.map_or(self, |(part, pixels)| Self::Line(part, pixels))
    }

    pub fn length(self) -> Length {
        match self.simple() {
            Self::One(length) => length,
            Self::Line(0.0, pixels) => px(pixels),
            Self::Line(value, 0.0) => Length {
                value,
                unit: Unit::Percent,
            },
            calc => Length {
                value: 1.0,
                unit: Unit::Calc(keep(calc)),
            },
        }
    }
}

/// The same one for each that looks the same.
///
/// shortcut: they are never given back, which is what lets a length be copied as any number. A book has a few
/// hundred at most. Keep them in the style sheet if one program ever draws a lot of books with many.
fn keep(calc: Calc) -> &'static Calc {
    static ALL: Mutex<Option<HashMap<String, &'static Calc>>> = Mutex::new(None);
    let mut all = ALL.lock().unwrap_or_else(PoisonError::into_inner);
    let all = all.get_or_insert_default();
    all.entry(format!("{calc:?}"))
        .or_insert_with(|| Box::leak(Box::new(calc)))
}

pub fn is_function(name: &str) -> bool {
    FUNCTIONS.iter().any(|one| one.eq_ignore_ascii_case(name))
}

/// What is in the brackets can be either, and has to be the same on both sides of a `+`.
pub enum Term {
    Number(f64),
    /// Radians.
    Angle(f64),
    Length(Calc),
}

/// What a function makes of numbers and angles, if it takes these.
fn made(name: &str, all: &[Term]) -> Option<Term> {
    let is_angle = matches!(all, [Term::Angle(_)]);
    let of = |one: &Term| match one {
        Term::Number(number) => Some(*number),
        Term::Angle(angle) if matches!(name, "sin" | "cos" | "tan" | "abs" | "sign") => {
            Some(*angle)
        }
        _ => None,
    };
    let all: Vec<f64> = all.iter().map(of).collect::<Option<_>>()?;
    let found = match (name, all.as_slice()) {
        ("sin", [one]) => one.sin(),
        ("cos", [one]) => one.cos(),
        ("tan", [one]) => one.tan(),
        ("asin", [one]) => one.asin(),
        ("acos", [one]) => one.acos(),
        ("atan", [one]) => one.atan(),
        ("atan2", [y, x]) => y.atan2(*x),
        ("pow", [one, times]) => one.powf(*times),
        ("sqrt", [one]) => one.sqrt(),
        ("hypot", all) => all.iter().map(|one| one * one).sum::<f64>().sqrt(),
        ("log", [one]) => one.ln(),
        ("log", [one, base]) => one.ln() / base.ln(),
        ("exp", [one]) => one.exp(),
        ("abs", [one]) => one.abs(),
        ("sign", [one]) if *one == 0.0 => 0.0,
        ("sign", [one]) => one.signum(),
        ("mod", [a, b]) if *b != 0.0 => a - b * (a / b).floor(),
        ("rem", [a, b]) if *b != 0.0 => a % b,
        ("tan2", [y, x]) => y.atan2(*x),
        _ => return None,
    };
    let is_angle = match name {
        "asin" | "acos" | "atan" | "atan2" | "tan2" => true,
        "abs" => is_angle,
        _ => false,
    };
    found.is_finite().then_some(match is_angle {
        true => Term::Angle(found),
        false => Term::Number(found),
    })
}

/// The rest of a function with this name, from after its bracket. There are `depth` of them around it.
pub fn function(name: &str, input: &mut Parser, depth: usize) -> Parsed<Term> {
    let name = name.to_ascii_lowercase();
    // As many as CSS asks for. Each calls itself.
    if depth > 32 {
        return Err(input.new_error_for_next_token());
    }
    input.parse_nested_block(|input| {
        if name == "calc" {
            return sum(input, depth);
        }
        if name == "round" {
            let mode = input
                .try_parse(|input| {
                    let mode = word(input, |word| match word {
                        "nearest" => Some(Round::Nearest),
                        "up" => Some(Round::Up),
                        "down" => Some(Round::Down),
                        "to-zero" => Some(Round::ToZero),
                        _ => None,
                    })?;
                    input.expect_comma()?;
                    Ok::<_, ParseError<()>>(mode)
                })
                .unwrap_or(Round::Nearest);
            let a = sum(input, depth)?;
            let b = if input.try_parse(|input| input.expect_comma()).is_ok() {
                Some(sum(input, depth)?)
            } else {
                None
            };
            return match (a, b) {
                (Term::Number(a), None) => {
                    let found = match mode {
                        Round::Nearest => a.round(),
                        Round::Up => a.ceil(),
                        Round::Down => a.floor(),
                        Round::ToZero => a.trunc(),
                    };
                    Ok(Term::Number(found))
                }
                (Term::Number(a), Some(Term::Number(b))) if b != 0.0 => {
                    let value = match mode {
                        Round::Nearest => (a / b).round(),
                        Round::Up => (a / b).ceil(),
                        Round::Down => (a / b).floor(),
                        Round::ToZero => (a / b).trunc(),
                    };
                    Ok(Term::Number(value * b))
                }
                (Term::Angle(a), None) => {
                    let found = match mode {
                        Round::Nearest => a.round(),
                        Round::Up => a.ceil(),
                        Round::Down => a.floor(),
                        Round::ToZero => a.trunc(),
                    };
                    Ok(Term::Angle(found))
                }
                (Term::Angle(a), Some(Term::Angle(b))) if b != 0.0 => {
                    let value = match mode {
                        Round::Nearest => (a / b).round(),
                        Round::Up => (a / b).ceil(),
                        Round::Down => (a / b).floor(),
                        Round::ToZero => (a / b).trunc(),
                    };
                    Ok(Term::Angle(value * b))
                }
                (Term::Length(a), None) => Ok(Term::Length(Calc::Round(mode, Box::new(a), None))),
                (Term::Length(a), Some(Term::Length(b))) => Ok(Term::Length(Calc::Round(
                    mode,
                    Box::new(a),
                    Some(Box::new(b)),
                ))),
                _ => Err(input.new_error_for_next_token()),
            };
        }
        let all = input.parse_comma_separated(|input| sum(input, depth))?;
        if matches!(name.as_str(), "mod" | "rem") {
            if !matches!(
                all.as_slice(),
                [Term::Number(_), Term::Number(_)]
                    | [Term::Angle(_), Term::Angle(_)]
                    | [Term::Length(_), Term::Length(_)]
            ) {
                return Err(input.new_error_for_next_token());
            }
            return match name.as_str() {
                "mod" => match all.as_slice() {
                    [Term::Number(a), Term::Number(b)] if *b != 0.0 => {
                        Ok(Term::Number(a - b * (a / b).floor()))
                    }
                    [Term::Angle(a), Term::Angle(b)] if *b != 0.0 => {
                        Ok(Term::Angle(a - b * (a / b).floor()))
                    }
                    [Term::Length(a), Term::Length(b)] => Ok(Term::Length(Calc::Mod(
                        Box::new(a.clone()),
                        Box::new(b.clone()),
                    ))),
                    _ => Err(input.new_error_for_next_token()),
                },
                _ => match all.as_slice() {
                    [Term::Number(a), Term::Number(b)] if *b != 0.0 => Ok(Term::Number(a % b)),
                    [Term::Angle(a), Term::Angle(b)] if *b != 0.0 => Ok(Term::Angle(a % b)),
                    [Term::Length(a), Term::Length(b)] => Ok(Term::Length(Calc::Rem(
                        Box::new(a.clone()),
                        Box::new(b.clone()),
                    ))),
                    _ => Err(input.new_error_for_next_token()),
                },
            };
        }
        if name == "abs"
            && let [Term::Length(one)] = all.as_slice()
        {
            return Ok(Term::Length(
                Calc::Abs(Box::new(Calc::Times(1.0, Box::new(one.clone())))).simple(),
            ));
        }
        if name == "hypot" && all.iter().all(|one| matches!(one, Term::Length(_))) {
            let parts = all
                .iter()
                .filter_map(|one| match one {
                    Term::Length(one) => Some(Calc::Times(1.0, Box::new(one.clone())).simple()),
                    _ => None,
                })
                .collect();
            return Ok(Term::Length(Calc::Hypot(parts)));
        }
        if !matches!(name.as_str(), "min" | "max" | "clamp") {
            return made(&name, &all).ok_or_else(|| input.new_error_for_next_token());
        }
        let is_number = matches!(all.first(), Some(Term::Number(_)));
        let is_angle = matches!(all.first(), Some(Term::Angle(_)));
        let mut parts = Vec::new();
        for one in all {
            parts.push(match one {
                // Numbers are the same with a unit that is taken away again.
                Term::Number(number) if is_number => Calc::One(px(number)),
                Term::Angle(angle) if is_angle => Calc::One(px(angle)),
                Term::Length(calc) if !is_number && !is_angle => calc,
                _ => return Err(input.new_error_for_next_token()),
            });
        }
        let found = match name.as_str() {
            "min" => Calc::Min(parts),
            "max" => Calc::Max(parts),
            _ => {
                let parts = <[Calc; 3]>::try_from(parts);
                let [least, wanted, most] = parts.map_err(|_| input.new_error_for_next_token())?;
                Calc::Max(vec![least, Calc::Min(vec![wanted, most])])
            }
        };
        Ok(match (is_number, is_angle) {
            (true, _) => Term::Number(found.of(0.0)),
            (_, true) => Term::Angle(found.of(0.0)),
            _ => Term::Length(found.simple()),
        })
    })
}

fn sum(input: &mut Parser, depth: usize) -> Parsed<Term> {
    let mut found = product(input, depth)?;
    loop {
        let sign = input.try_parse(|input| match input.next()? {
            Token::Delim('+') => Ok(1.0),
            Token::Delim('-') => Ok(-1.0),
            _ => Err(input.new_error_for_next_token::<()>()),
        });
        let Ok(sign) = sign else {
            return Ok(found);
        };
        found = match (found, product(input, depth)?) {
            (Term::Number(a), Term::Number(b)) => Term::Number(a + sign * b),
            (Term::Angle(a), Term::Angle(b)) => Term::Angle(a + sign * b),
            (Term::Length(a), Term::Length(b)) => {
                Term::Length(Calc::Sum(vec![a, Calc::Times(sign, Box::new(b)).simple()]))
            }
            _ => return Err(input.new_error_for_next_token()),
        };
    }
}

fn product(input: &mut Parser, depth: usize) -> Parsed<Term> {
    let mut found = one(input, depth)?;
    loop {
        let is_part = input.try_parse(|input| match input.next()? {
            Token::Delim('*') => Ok(false),
            Token::Delim('/') => Ok(true),
            _ => Err(input.new_error_for_next_token::<()>()),
        });
        let Ok(is_part) = is_part else {
            return Ok(found);
        };
        found = match (found, one(input, depth)?) {
            (Term::Number(a), Term::Number(b)) if is_part => Term::Number(a / b),
            (Term::Length(a), Term::Number(b)) if is_part && b != 0.0 => times(1.0 / b, a),
            (Term::Number(a), Term::Number(b)) => Term::Number(a * b),
            (Term::Angle(a), Term::Number(b)) if is_part => Term::Angle(a / b),
            (Term::Angle(a), Term::Number(b)) | (Term::Number(b), Term::Angle(a)) if !is_part => {
                Term::Angle(a * b)
            }
            (Term::Length(a), Term::Number(b)) | (Term::Number(b), Term::Length(a)) if !is_part => {
                times(b, a)
            }
            _ => return Err(input.new_error_for_next_token()),
        };
        if matches!(&found, Term::Number(one) | Term::Angle(one) if !one.is_finite()) {
            return Err(input.new_error_for_next_token());
        }
    }
}

fn times(times: f64, calc: Calc) -> Term {
    Term::Length(Calc::Times(times, Box::new(calc)).simple())
}

fn one(input: &mut Parser, depth: usize) -> Parsed<Term> {
    let start = input.state();
    match input.next()?.clone() {
        Token::Number { value, .. } => Ok(Term::Number(f64::from(value))),
        Token::ParenthesisBlock => function("calc", input, depth + 1),
        Token::Function(name) if is_function(&name) => function(&name, input, depth + 1),
        Token::Ident(name) if name.eq_ignore_ascii_case("pi") => {
            Ok(Term::Number(std::f64::consts::PI))
        }
        Token::Ident(name) if name.eq_ignore_ascii_case("e") => {
            Ok(Term::Number(std::f64::consts::E))
        }
        Token::Dimension { .. } => {
            input.reset(&start);
            if let Ok(angle) = input.try_parse(crate::css::angle) {
                return Ok(Term::Angle(angle));
            }
            let length = crate::css::length(input)?;
            Ok(Term::Length(Calc::One(length).simple()))
        }
        _ => {
            input.reset(&start);
            let length = crate::css::length(input)?;
            Ok(Term::Length(Calc::One(length).simple()))
        }
    }
}
