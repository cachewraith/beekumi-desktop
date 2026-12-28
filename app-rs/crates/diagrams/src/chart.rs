//! Charts from Mermaid's `xychart-beta` (bars and lines) and `pie` blocks, drawn by Beekumi so
//! that they fit the chat's width and give their exact values under the pointer. One series is
//! in the accent; several are in colours that people who see colours differently can tell apart
//! too, and always named.

use std::f32::consts::{PI, TAU};
use std::fmt::Write as _;
use std::sync::Arc;

use crate::fonts::Fonts;
use crate::pen::{Anchor, Pen, Sketch};
use crate::{Area, Look, Refusal, Rgb, Row};

/// As many as there are colours that can be told apart.
const SERIES_MAX: usize = 6;
const POINTS_MAX: usize = 400;
const SLICES_MAX: usize = 60;
/// A bar is never thicker, and two that touch have this between them.
const BAR_MAX: f32 = 24.;
const GAP: f32 = 2.;
const LINE: f32 = 2.;

/// A number, and as the answer wrote it.
#[derive(Clone, Debug, PartialEq)]
struct Value(f64, String);

#[derive(Debug, Default, PartialEq)]
struct Series {
    bars: bool,
    name: String,
    values: Vec<Value>,
}

#[derive(Debug, Default, PartialEq)]
struct Axis {
    title: String,
    names: Vec<String>,
    range: Option<(f64, f64)>,
}

#[derive(Debug, Default, PartialEq)]
struct Chart {
    sideways: bool,
    title: String,
    x: Axis,
    y: Axis,
    series: Vec<Series>,
}

fn number(text: &str) -> Option<Value> {
    let text = text.trim();
    let n: f64 = text.parse().ok()?;
    // What is beyond this isn't told apart on any screen, and sums stay numbers.
    (n.is_finite() && n.abs() < 1e15).then(|| Value(n, text.to_string()))
}

fn unquoted(text: &str) -> String {
    text.trim().trim_matches('"').trim().to_string()
}

/// `text` split at its commas, not those inside quotes.
fn listed(text: &str) -> Vec<&str> {
    let mut quoted = false;
    text.split(move |c| {
        quoted ^= c == '"';
        c == ',' && !quoted
    })
    .collect()
}

/// `Name [a, b]` as the name and what is in the list.
fn with_list(text: &str) -> Option<(String, Vec<&str>)> {
    // A name in quotes may have a bracket of its own.
    let from = match text
        .trim_start()
        .strip_prefix('"')
        .and_then(|t| t.find('"'))
    {
        Some(end) => end + 2 + (text.len() - text.trim_start().len()),
        None => 0,
    };
    let open = from + text.get(from..)?.find('[')?;
    let list = text[open + 1..].trim_end().strip_suffix(']')?;
    Some((unquoted(&text[..open]), listed(list)))
}

/// `Title 0 --> 10` as the title and the range.
fn with_range(text: &str) -> (String, Option<(f64, f64)>) {
    let Some((before, to)) = text.split_once("-->") else {
        return (unquoted(text), None);
    };
    let before = before.trim_end();
    let at = before.rfind([' ', '"']).map_or(0, |i| i + 1);
    match (number(&before[at..]), number(to)) {
        (Some(a), Some(b)) if a.0 < b.0 => (unquoted(&before[..at]), Some((a.0, b.0))),
        _ => (unquoted(text), None),
    }
}

fn axis(text: &str) -> Option<Axis> {
    if text.trim_end().ends_with(']') {
        let (title, names) = with_list(text)?;
        return Some(Axis {
            title,
            names: names.into_iter().map(unquoted).collect(),
            range: None,
        });
    }
    let (title, range) = with_range(text);
    Some(Axis {
        title,
        range,
        ..Default::default()
    })
}

fn chart(code: &str) -> Result<Chart, Refusal> {
    let mut lines = code.lines().map(str::trim).filter(|l| !l.is_empty());
    let mut chart = Chart {
        sideways: lines.next().is_some_and(|l| l.ends_with("horizontal")),
        ..Default::default()
    };
    for line in lines {
        let (word, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        match word {
            "title" => chart.title = unquoted(rest),
            "x-axis" => chart.x = axis(rest).ok_or(Refusal::Wrong)?,
            "y-axis" => chart.y = axis(rest).ok_or(Refusal::Wrong)?,
            "bar" | "line" => {
                let (name, values) = with_list(rest).ok_or(Refusal::Wrong)?;
                let values: Option<Vec<Value>> = values.into_iter().map(number).collect();
                chart.series.push(Series {
                    bars: word == "bar",
                    name,
                    values: values.ok_or(Refusal::Wrong)?,
                });
            }
            "accTitle:" | "accDescr:" => {}
            _ => return Err(Refusal::Wrong),
        }
    }
    let points = chart.series.iter().map(|s| s.values.len());
    let points = points.max().unwrap_or(0).max(chart.x.names.len());
    if chart.series.iter().all(|s| s.values.is_empty()) {
        return Err(Refusal::Wrong);
    }
    if points > POINTS_MAX || chart.series.len() > SERIES_MAX {
        return Err(Refusal::TooBig);
    }
    Ok(chart)
}

/// `1234567.5` as `1,234,567.5`.
fn grouped(text: &str) -> String {
    let (sign, digits) = match text.strip_prefix('-') {
        Some(rest) => ("\u{2212}", rest),
        None => ("", text),
    };
    let (whole, part) = match digits.split_once('.') {
        Some((whole, part)) => (whole, format!(".{part}")),
        None => (digits, String::new()),
    };
    if !whole.chars().all(|c| c.is_ascii_digit()) {
        return text.to_string();
    }
    let mut out = String::new();
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    format!("{sign}{out}{part}")
}

/// An axis's number: in full below 10,000, else 20K or 1.5M, all on one axis alike.
fn tick(v: f64, largest: f64, step: f64) -> String {
    let (unit, end) = match largest {
        l if l >= 1e12 => (1e12, "T"),
        l if l >= 1e9 => (1e9, "B"),
        l if l >= 1e6 => (1e6, "M"),
        l if l >= 1e4 => (1e3, "K"),
        _ => (1., ""),
    };
    let step = step / unit;
    let places = (0..9).find(|p| (step * 10f64.powi(*p)).fract().abs() < 1e-6);
    let v = v / unit;
    let v = if v.abs() < step / 1e6 { 0. } else { v };
    if v == 0. {
        return "0".into();
    }
    grouped(&format!("{v:.*}", places.unwrap_or(2) as usize)) + end
}

/// Round numbers from below `low` to above `high`, some five of them.
fn ticks(low: f64, high: f64) -> (f64, Vec<f64>) {
    let span = if high > low {
        high - low
    } else {
        low.abs().max(1.)
    };
    let raw = span / 4.;
    let ten = 10f64.powf(raw.log10().floor());
    let step = [1., 2., 2.5, 5., 10.]
        .iter()
        .map(|s| s * ten)
        .find(|s| *s >= raw * 0.999)
        .unwrap_or(ten * 10.);
    let first = (low / step + 1e-9).floor();
    let last = (high / step - 1e-9).ceil().max(first + 1.);
    let n = ((last - first) as usize).min(12);
    (step, (0..=n).map(|i| (first + i as f64) * step).collect())
}

/// What a series is called where it has no name of its own: the word it was written with.
fn names(series: &[Series]) -> Vec<String> {
    let alone = |s: &Series| series.iter().filter(|o| o.bars == s.bars).count() == 1;
    series
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let word = if s.bars { "bar" } else { "line" };
            match (&s.name, alone(s)) {
                (name, _) if !name.is_empty() => name.clone(),
                (_, true) => word.to_string(),
                _ => {
                    let same = series[..=i].iter().filter(|o| o.bars == s.bars).count();
                    format!("{word} {same}")
                }
            }
        })
        .collect()
}

fn colours(look: &Look, n: usize) -> Vec<Rgb> {
    if n == 1 || look.series.is_empty() {
        vec![look.accent; n]
    } else {
        look.series.iter().cycle().take(n).copied().collect()
    }
}

/// The title and the names of the series over the chart; how high they are.
fn head(pen: &mut Pen, title: &str, legend: &[(String, Rgb, bool)], width: f32) -> f32 {
    let (size, small) = (pen.text_size(), pen.small());
    let mut y = 0.;
    for line in pen.wrap(title, size, 600, width).iter().take(3) {
        y += size * 1.4;
        pen.text(
            0.,
            y - size * 0.35,
            line,
            size,
            600,
            pen.look.ink,
            Anchor::Start,
        );
    }
    if !legend.is_empty() {
        y += small * 0.5;
        let (mut x, mut base) = (0., y + small);
        for (name, colour, bars) in legend {
            let name = pen.cut(name, small, width - 20.);
            let wide = 18. + pen.width(&name, small, 400);
            if x > 0. && x + wide > width {
                (x, base) = (0., base + small * 1.6);
            }
            let middle = base - small * 0.36;
            if *bars {
                pen.rect([x, middle - 5., 10., 10.], 2., *colour);
            } else {
                pen.line(
                    &format!("M{:.2} {middle:.2}H{:.2}", x + 1., x + 11.),
                    *colour,
                    LINE,
                );
            }
            let ink = pen.look.muted;
            pen.text(x + 17., base, &name, small, 400, ink, Anchor::Start);
            x += wide + 16.;
        }
        y = base + small * 0.4;
    }
    if y > 0. {
        y + small * 0.9
    } else {
        small * 0.8
    }
}

/// A bar from its base `a` to its end `b`, with its end's corners rounded only.
fn bar(at: f32, thick: f32, a: f32, b: f32, sideways: bool) -> String {
    let r = 4f32.min(thick / 2.).min((b - a).abs());
    let back = if b > a { b - r } else { b + r };
    let (l, m) = (at, at + thick);
    if sideways {
        format!("M{a:.2} {l:.2}H{back:.2}Q{b:.2} {l:.2} {b:.2} {:.2}V{:.2}Q{b:.2} {m:.2} {back:.2} {m:.2}H{a:.2}Z", l + r, m - r)
    } else {
        format!("M{l:.2} {a:.2}V{back:.2}Q{l:.2} {b:.2} {:.2} {b:.2}H{:.2}Q{m:.2} {b:.2} {m:.2} {back:.2}V{a:.2}Z", l + r, m - r)
    }
}

pub(crate) fn xy(
    code: &str,
    look: &Look,
    width: f32,
    fonts: &Arc<Fonts>,
) -> Result<Sketch, Refusal> {
    let chart = chart(code)?;
    let mut pen = Pen::new(look, fonts);
    let small = pen.small();
    let names = names(&chart.series);
    let colours = colours(look, names.len());
    let bars: Vec<usize> = (0..names.len()).filter(|i| chart.series[*i].bars).collect();
    // Lines have no sensible sideways form: with one the chart stands.
    let sideways = chart.sideways && bars.len() == names.len();
    let points = chart.series.iter().map(|s| s.values.len()).max();
    let points = points.unwrap_or(0).max(chart.x.names.len()).max(1);

    let all = || chart.series.iter().flat_map(|s| &s.values).map(|v| v.0);
    let (mut low, mut high) = (
        all().fold(f64::MAX, f64::min),
        all().fold(f64::MIN, f64::max),
    );
    if let Some((a, b)) = chart.y.range {
        // A range that would cut a value off is only a wish.
        (low, high) = (low.min(a), high.max(b));
    }
    if !bars.is_empty() {
        // A bar's length is its value only from zero.
        (low, high) = (low.min(0.), high.max(0.));
    }
    let (step, ticks) = ticks(low, high);
    let (low, high) = (ticks[0], ticks[ticks.len() - 1]);
    let largest = high.abs().max(low.abs());
    let tick_texts: Vec<String> = ticks.iter().map(|t| tick(*t, largest, step)).collect();
    let tick_wide = tick_texts.iter().map(|t| pen.width(t, small, 400));
    let tick_wide = tick_wide.fold(0., f32::max);

    // The names of the lines at their ends, where they fit; then nothing else has to say them.
    let mut ends: Vec<(usize, f64)> = vec![];
    let lines_only = bars.is_empty() && (2..=4).contains(&names.len());
    if lines_only && chart.series.iter().all(|s| !s.name.is_empty()) {
        let last = |(i, s): (usize, &Series)| {
            (s.values.len() == points).then(|| (i, s.values[points - 1].0))
        };
        ends = chart.series.iter().enumerate().filter_map(last).collect();
        ends.sort_by(|a, b| b.1.total_cmp(&a.1));
    }
    let plot_h = (width * 0.42).clamp(150., 260.);
    let apart = f64::from(small * 1.4 / plot_h) * (high - low);
    let end_wide = names.iter().map(|n| pen.width(n, small, 400));
    let end_wide = end_wide.fold(0., f32::max) + 14.;
    let named_ends = ends.len() == names.len()
        && !ends.is_empty()
        && end_wide < width * 0.28
        && ends.windows(2).all(|w| w[0].1 - w[1].1 >= apart);

    let legend: Vec<(String, Rgb, bool)> = if names.len() > 1 && !named_ends {
        let of = |(i, name): (usize, &String)| (name.clone(), colours[i], chart.series[i].bars);
        names.iter().enumerate().map(of).collect()
    } else {
        vec![]
    };
    let mut y = head(&mut pen, &chart.title, &legend, width);
    let x_name = |i: usize| match (chart.x.names.get(i), chart.x.range) {
        (Some(name), _) => name.clone(),
        (None, Some((a, b))) if points > 1 => {
            let v = a + (b - a) * i as f64 / (points - 1) as f64;
            grouped(&format!("{}", (v * 1000.).round() / 1000.))
        }
        _ => (i + 1).to_string(),
    };
    let cats: Vec<String> = (0..points).map(x_name).collect();
    let rows_at = |i: usize| -> Vec<Row> {
        let of = |(n, s): (usize, &Series)| {
            let value = s.values.get(i)?;
            Some(Row {
                colour: (names.len() > 1).then(|| colours[n]),
                value: grouped(&value.1),
                name: if names.len() > 1 || !s.name.is_empty() {
                    names[n].clone()
                } else {
                    chart.y.title.clone()
                },
            })
        };
        chart.series.iter().enumerate().filter_map(of).collect()
    };
    let part = |v: f64| ((v - low) / (high - low)) as f32;
    let zero = 0f64.clamp(low, high);
    let one = (bars.len() == 1 && names.len() == 1).then(|| &chart.series[0].values);

    if sideways {
        let wide = cats.iter().map(|c| pen.width(c, small, 400));
        let left = wide.fold(0., f32::max).min(width * 0.35) + 10.;
        let thick = 18f32.min(BAR_MAX);
        let band = bars.len() as f32 * (thick + GAP) + 10.;
        // Room for the number after the longest bar.
        let after = one.map_or(tick_wide / 2., |v| {
            let wide = v.iter().map(|v| pen.width(&grouped(&v.1), small, 400));
            wide.fold(0., f32::max) + 10.
        });
        let plot_w = (width - left - after).max(40.);
        let at = |v: f64| left + part(v) * plot_w;
        let bottom = y + band * points as f32;
        for (t, text) in ticks.iter().zip(&tick_texts) {
            pen.line(
                &format!("M{:.2} {y:.2}V{bottom:.2}", at(*t)),
                look.line_soft(),
                1.,
            );
            let base = bottom + small * 1.4;
            pen.text(at(*t), base, text, small, 400, look.muted, Anchor::Middle);
        }
        for (i, cat) in cats.iter().enumerate() {
            let from = y + band * i as f32;
            let base = from + band / 2. + small * 0.35;
            let name = pen.cut(cat, small, left - 10.);
            pen.text(left - 10., base, &name, small, 400, look.muted, Anchor::End);
            for (n, s) in bars.iter().enumerate() {
                let Some(v) = chart.series[*s].values.get(i) else {
                    continue;
                };
                let at_y = from + 5. + n as f32 * (thick + GAP);
                pen.shape(&bar(at_y, thick, at(zero), at(v.0), true), colours[*s], 0.);
                if one.is_some() {
                    let x = at(v.0.max(zero)) + 6.;
                    pen.text(x, base, &grouped(&v.1), small, 400, look.ink, Anchor::Start);
                }
            }
            let area = Area::Box([0., from, width, band]);
            pen.spot(area, cat, rows_at(i));
        }
        let mut end = bottom + small * 1.9;
        if !chart.y.title.is_empty() {
            end += small * 1.5;
            let title = pen.cut(&chart.y.title, small, plot_w);
            let x = left + plot_w / 2.;
            pen.text(
                x,
                end - small * 0.4,
                &title,
                small,
                400,
                look.muted,
                Anchor::Middle,
            );
        }
        return Ok(pen.finish(width, end.ceil()));
    }

    if !chart.y.title.is_empty() {
        // Over its axis, not turned on its side: read without tilting the head.
        let title = pen.cut(&chart.y.title, small, width);
        pen.text(
            0.,
            y + small * 0.6,
            &title,
            small,
            400,
            look.muted,
            Anchor::Start,
        );
        y += small * 1.7;
    }
    let left = tick_wide + 10.;
    let plot_w = width - left - if named_ends { end_wide } else { 6. };
    let bottom = y + plot_h;
    let at = |v: f64| bottom - part(v) * plot_h;
    for (t, text) in ticks.iter().zip(&tick_texts) {
        pen.line(
            &format!("M{left:.2} {:.2}H{:.2}", at(*t), left + plot_w),
            look.line_soft(),
            1.,
        );
        let base = at(*t) + small * 0.35;
        pen.text(tick_wide, base, text, small, 400, look.muted, Anchor::End);
    }
    let band = plot_w / points as f32;
    let x_of = |i: usize| left + band * (i as f32 + 0.5);
    // Bars of a group side by side, a small gap between them and more between the groups.
    let n = bars.len().max(1) as f32;
    let thick = ((band * 0.72 - GAP * (n - 1.)) / n).clamp(1., BAR_MAX);
    let gap = if thick < 4. { 0.5 } else { GAP };
    let caps = one.filter(|v| {
        let wide = v.iter().map(|v| pen.width(&grouped(&v.1), small, 400));
        points <= 16 && wide.fold(0., f32::max) + 4. <= band
    });
    for i in 0..points {
        let from = x_of(i) - (n * (thick + gap) - gap) / 2.;
        for (k, s) in bars.iter().enumerate() {
            let Some(v) = chart.series[*s].values.get(i) else {
                continue;
            };
            let x = from + k as f32 * (thick + gap);
            pen.shape(&bar(x, thick, at(zero), at(v.0), false), colours[*s], 0.);
            if caps.is_some() {
                let base = if v.0 < zero {
                    at(v.0) + small * 1.1
                } else {
                    at(v.0) - 5.
                };
                pen.text(
                    x_of(i),
                    base,
                    &grouped(&v.1),
                    small,
                    400,
                    look.ink,
                    Anchor::Middle,
                );
            }
        }
    }
    for (s, series) in chart.series.iter().enumerate().filter(|(_, s)| !s.bars) {
        let mut d = String::new();
        for (i, v) in series.values.iter().enumerate() {
            let _ = write!(
                d,
                "{}{:.2} {:.2}",
                if i == 0 { "M" } else { "L" },
                x_of(i),
                at(v.0)
            );
        }
        if bars.is_empty() {
            pen.line(&d, colours[s], LINE);
        } else {
            // Over bars of another colour it keeps an edge.
            pen.line(&d, look.canvas, LINE + 3.);
            pen.line(&d, colours[s], LINE);
        }
        let marks = if series.values.len() <= 12 {
            0
        } else {
            series.values.len() - 1
        };
        for (i, v) in series.values.iter().enumerate().skip(marks) {
            pen.dot(x_of(i), at(v.0), 3.5, colours[s]);
        }
    }
    if named_ends {
        for (s, v) in &ends {
            let x = x_of(points - 1) + 10.;
            let base = at(*v) + small * 0.35;
            pen.text(x, base, &names[*s], small, 400, look.ink, Anchor::Start);
        }
    }
    // The categories: on two lines when that makes them fit, else only as many as fit.
    let wrapped: Vec<Vec<String>> = cats
        .iter()
        .map(|c| pen.wrap(c, small, 400, band - 6.))
        .collect();
    let whole = |(c, lines): (&String, &Vec<String>)| {
        let words = c.split_whitespace().collect::<Vec<_>>().join(" ");
        lines.len() <= 2 && lines.join(" ") == words
    };
    let mut rows = 1;
    if cats.iter().zip(&wrapped).all(whole) {
        for (i, lines) in wrapped.iter().enumerate() {
            rows = rows.max(lines.len());
            for (l, text) in lines.iter().enumerate() {
                let base = bottom + small * (1.5 + 1.25 * l as f32);
                pen.text(x_of(i), base, text, small, 400, look.muted, Anchor::Middle);
            }
        }
    } else {
        let widest = cats.iter().map(|c| pen.width(c, small, 400));
        let widest = widest.fold(0., f32::max).min(110.);
        let every = ((widest + 10.) / band).ceil().max(1.) as usize;
        for (i, cat) in cats.iter().enumerate().step_by(every) {
            let text = pen.cut(cat, small, band * every as f32 - 6.);
            let half = pen.width(&text, small, 400) / 2.;
            let x = x_of(i).clamp(half, (width - half).max(half));
            let base = bottom + small * 1.5;
            pen.text(x, base, &text, small, 400, look.muted, Anchor::Middle);
        }
    }
    let mut end = bottom + small * (0.9 + 1.25 * rows as f32);
    if !chart.x.title.is_empty() {
        end += small * 1.6;
        let title = pen.cut(&chart.x.title, small, plot_w);
        let x = left + plot_w / 2.;
        pen.text(
            x,
            end - small * 0.3,
            &title,
            small,
            400,
            look.muted,
            Anchor::Middle,
        );
    }
    for (i, cat) in cats.iter().enumerate() {
        let area = Area::Box([x_of(i) - band / 2., y, band, plot_h]);
        pen.spot(area, cat, rows_at(i));
    }
    Ok(pen.finish(width, end.ceil()))
}

/// A `pie` block's title, whether it wants the numbers shown, and its slices.
type Given = (String, bool, Vec<(String, Value)>);

fn slices(code: &str) -> Result<Given, Refusal> {
    let mut lines = code.lines().map(str::trim).filter(|l| !l.is_empty());
    let first = lines.next().unwrap_or("");
    let mut first = first.strip_prefix("pie").unwrap_or("").trim();
    let shown = first.starts_with("showData");
    first = first.strip_prefix("showData").unwrap_or(first).trim();
    let mut title = unquoted(first.strip_prefix("title").unwrap_or(""));
    let (mut slices, mut numbers) = (vec![], shown);
    for line in lines {
        if let Some(rest) = line.strip_prefix("title ") {
            title = unquoted(rest);
        } else if line == "showData" {
            numbers = true;
        } else if !line.starts_with("acc") {
            let (name, value) = line.rsplit_once(':').ok_or(Refusal::Wrong)?;
            let value = number(value).filter(|v| v.0 >= 0.).ok_or(Refusal::Wrong)?;
            slices.push((unquoted(name), value));
        }
    }
    if slices.len() > SLICES_MAX {
        return Err(Refusal::TooBig);
    }
    if slices.iter().map(|s| s.1 .0).sum::<f64>() <= 0. {
        return Err(Refusal::Wrong);
    }
    Ok((title, numbers, slices))
}

pub(crate) fn pie(
    code: &str,
    look: &Look,
    width: f32,
    fonts: &Arc<Fonts>,
) -> Result<Sketch, Refusal> {
    struct Slice {
        name: String,
        value: f64,
        said: String,
        colour: Rgb,
        rows: Vec<Row>,
    }
    let (title, numbers, given) = slices(code)?;
    let whole: f64 = given.iter().map(|s| s.1 .0).sum();
    let share = |v: f64| {
        let p = v / whole * 100.;
        let text = format!("{p:.1}");
        format!("{}%", text.strip_suffix(".0").unwrap_or(&text))
    };
    let row = |name: &str, v: &Value| Row {
        colour: None,
        value: grouped(&v.1),
        name: format!("{name} \u{b7} {}", share(v.0)),
    };
    let palette = colours(look, SERIES_MAX.max(2));
    let mut slices: Vec<Slice> = vec![];
    // More than there are colours: the smallest go together, and are told under the pointer.
    let mut order: Vec<usize> = (0..given.len()).collect();
    order.sort_by(|a, b| given[*b].1 .0.total_cmp(&given[*a].1 .0));
    let (own, rest) = if given.len() > SERIES_MAX {
        order.split_at(SERIES_MAX - 1)
    } else {
        (&order[..], &order[..0])
    };
    for (i, (name, value)) in given.iter().enumerate().filter(|(i, _)| own.contains(i)) {
        slices.push(Slice {
            name: name.clone(),
            value: value.0,
            said: grouped(&value.1),
            colour: palette[slices.len()],
            rows: vec![row(name, &given[i].1)],
        });
    }
    if !rest.is_empty() {
        let value: f64 = rest.iter().map(|i| given[*i].1 .0).sum();
        slices.push(Slice {
            name: format!("+{}", rest.len()),
            value,
            said: grouped(&format!("{}", (value * 1000.).round() / 1000.)),
            colour: look.line,
            rows: rest
                .iter()
                .map(|i| row(&given[*i].0, &given[*i].1))
                .collect(),
        });
    }

    let mut pen = Pen::new(look, fonts);
    let size = pen.text_size();
    let top = head(&mut pen, &title, &[], width);
    let r = (width * 0.2).clamp(64., 92.);
    let (cx, cy) = (r + 2., top + r + 2.);
    let mut from = 0f64;
    let point = |a: f64, r: f32| {
        let a = a as f32 * TAU - PI / 2.;
        (cx + r * a.cos(), cy + r * a.sin())
    };
    // A ring: its length is read, not its area, and nothing in it is covered by words.
    let inner = r * 0.58;
    for s in slices.iter().filter(|s| s.value > 0.) {
        let to = from + s.value / whole;
        // A full turn has no start and end of its own.
        let end = to.min(from + 0.9999);
        let large = u8::from(end - from > 0.5);
        let ((ax, ay), (bx, by)) = (point(from, r), point(end, r));
        let ((dx, dy), (ex, ey)) = (point(end, inner), point(from, inner));
        let d = format!("M{ax:.2} {ay:.2}A{r} {r} 0 {large} 1 {bx:.2} {by:.2}L{dx:.2} {dy:.2}A{inner} {inner} 0 {large} 0 {ex:.2} {ey:.2}Z");
        pen.shape(&d, s.colour, 0.);
        let title = s.name.clone();
        let area = Area::Ring {
            centre: [cx, cy],
            radii: [inner - 6., r + 4.],
            turn: [from as f32, to as f32],
        };
        pen.spot(area, &title, s.rows.clone());
        from = to;
    }
    if slices.iter().filter(|s| s.value > 0.).count() > 1 {
        let mut from = 0f64;
        for s in slices.iter().filter(|s| s.value > 0.) {
            let ((ax, ay), (bx, by)) = (point(from, inner - 1.), point(from, r + 1.));
            let d = format!("M{ax:.2} {ay:.2}L{bx:.2} {by:.2}");
            pen.line(&d, look.canvas, GAP);
            from += s.value / whole;
        }
    }
    // Every slice by its name and share, beside the ring or under it.
    let row_h = size * 1.75;
    let beside = width >= 320.;
    let (x, mut y) = if beside {
        let rows = slices.len() as f32 * row_h;
        (r * 2. + 32., (cy - rows / 2.).max(top))
    } else {
        (0., cy + r + 14.)
    };
    let shares: Vec<String> = slices.iter().map(|s| share(s.value)).collect();
    let share_wide = shares
        .iter()
        .map(|s| pen.width(s, size, 500))
        .fold(0., f32::max);
    let room = width - x - 18. - share_wide - 14.;
    let mut right = 0f32;
    for (s, share) in slices.iter().zip(&shares) {
        let base = y + row_h / 2. + size * 0.35;
        pen.rect([x, y + row_h / 2. - 5., 10., 10.], 2., s.colour);
        pen.text(
            x + 18. + share_wide,
            base,
            share,
            size,
            500,
            look.ink,
            Anchor::End,
        );
        let said = if numbers {
            format!("{} \u{b7} {}", s.name, s.said)
        } else {
            s.name.clone()
        };
        let name = pen.cut(&said, size, room);
        let at = x + 18. + share_wide + 10.;
        pen.text(at, base, &name, size, 400, look.muted, Anchor::Start);
        let wide = at + pen.width(&name, size, 400) - x;
        right = right.max(x + wide);
        let area = Area::Box([x, y, wide, row_h]);
        pen.spot(area, &s.name.clone(), s.rows.clone());
        y += row_h;
    }
    let title_wide = pen.width(&title, size, 600).min(width);
    let width = right.max(r * 2. + 4.).max(title_wide).ceil() + 1.;
    Ok(pen.finish(width, y.max(cy + r + 4.).ceil()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chart_as_mermaid_writes_it() {
        let c = chart("xychart-beta\n title \"Sales, by month\"\n x-axis \"Month\" [jan, \"feb, mar\"]\n y-axis Revenue (k) 0 --> 11.5\n bar \"This [year]\" [5000, 6.5]\n line [+1, -2e2]").unwrap();
        assert_eq!(c.title, "Sales, by month");
        assert_eq!(c.x.names, ["jan", "feb, mar"]);
        assert_eq!(
            (c.y.title.as_str(), c.y.range),
            ("Revenue (k)", Some((0., 11.5)))
        );
        assert_eq!(c.series[0].name, "This [year]");
        assert_eq!(c.series[0].values[1], Value(6.5, "6.5".into()));
        assert_eq!(c.series[1].values[1].0, -200.);
        assert!(!c.sideways && chart("xychart-beta horizontal\nbar [1]").unwrap().sideways);
        assert_eq!(axis("1 --> 10").unwrap().range, Some((1., 10.)));
    }

    #[test]
    fn wrong_or_endless_numbers_are_refused() {
        for bad in [
            "bar [1, x]",
            "bar [1",
            "bar []",
            "bar [inf]",
            "bar [NaN]",
            "bar [1e300]",
            "x-axis [a]",
            "colour red",
            "",
        ] {
            assert_eq!(
                chart(&format!("xychart-beta\n{bad}")),
                Err(Refusal::Wrong),
                "{bad}"
            );
        }
        let many = vec!["1"; POINTS_MAX + 1].join(",");
        assert_eq!(
            chart(&format!("xychart-beta\nbar [{many}]")),
            Err(Refusal::TooBig)
        );
        let many = "line [1]\n".repeat(SERIES_MAX + 1);
        assert_eq!(
            chart(&format!("xychart-beta\n{many}")),
            Err(Refusal::TooBig)
        );
        for bad in [
            "pie",
            "pie\n\"a\" : 0",
            "pie\n\"a\" : -1",
            "pie\n\"a\" 5",
            "pie\n\"a\" : x",
        ] {
            assert_eq!(slices(bad).err(), Some(Refusal::Wrong), "{bad}");
        }
    }

    #[test]
    fn a_pie_as_mermaid_writes_it() {
        let (title, numbers, s) =
            slices("pie showData title Pets\n \"Dogs: big\" : 386\n Cats : 8.5").unwrap();
        assert_eq!((title.as_str(), numbers), ("Pets", true));
        assert_eq!(s[0], ("Dogs: big".into(), Value(386., "386".into())));
        assert_eq!(s[1].0, "Cats");
        assert_eq!(
            slices("pie\n title Two words\n \"a\" : 1").unwrap().0,
            "Two words"
        );
    }

    #[test]
    fn numbers_are_round_on_the_axis_and_exact_under_the_pointer() {
        assert_eq!(grouped("1234567.50"), "1,234,567.50");
        assert_eq!(grouped("-999"), "\u{2212}999");
        assert_eq!(grouped("2e5"), "2e5");
        assert_eq!(ticks(0., 97.), (25., vec![0., 25., 50., 75., 100.]));
        assert_eq!(ticks(0., 0.).1, [0., 0.25]);
        let (step, t) = ticks(-3., 8.);
        assert_eq!((step, t[0], t[t.len() - 1]), (5., -5., 10.));
        assert_eq!(tick(2000., 8000., 2000.), "2,000");
        assert_eq!(tick(15000., 20000., 5000.), "15K");
        assert_eq!(tick(1.5e6, 2e6, 5e5), "1.5M");
        assert_eq!(tick(0., 2e6, 5e5), "0");
        assert_eq!(tick(0.25, 1., 0.25), "0.25");
    }

    #[test]
    fn a_series_without_a_name_has_its_kind_for_one() {
        let of = |code: &str| names(&chart(&format!("xychart-beta\n{code}")).unwrap().series);
        assert_eq!(of("bar [1]\nline [1]"), ["bar", "line"]);
        assert_eq!(of("line [1]\nline \"b\" [1]"), ["line 1", "b"]);
    }
}
