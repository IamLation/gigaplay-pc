use eframe::egui::{Color32, ColorImage};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Glyph {
    Alert,
    Car,
    Check,
    Clock,
    Close,
    Copy,
    Gauge,
    NoSignal,
    Pc,
    Refresh,
    Wrench,
}

enum Part {
    Fill(&'static str),
    Stroke(&'static str, f32),
}

fn parts(glyph: Glyph) -> &'static [Part] {
    use Part::{Fill, Stroke};
    match glyph {
        Glyph::Alert => &[Fill(
            "M10.1 5.69a2.2 2.2 0 0 1 3.8 0l7.06 12.21a2 2 0 0 1-1.73 3H4.77a2 2 0 0 1-1.73-3ZM10.9 9.6a1.1 1.1 0 0 1 2.2 0v4.2a1.1 1.1 0 0 1-2.2 0Zm1.1 6.5a1.35 1.35 0 1 0 0 2.7 1.35 1.35 0 0 0 0-2.7Z",
        )],
        Glyph::Car => &[Fill(
            "M7.2 4.5h9.6c.8 0 1.5.5 1.8 1.2l1.7 4.3c1 .3 1.7 1.2 1.7 2.3v4.9c0 .7-.6 1.3-1.3 1.3h-.9v1.3c0 .8-.6 1.4-1.4 1.4h-1.2c-.8 0-1.4-.6-1.4-1.4v-1.3H8.2v1.3c0 .8-.6 1.4-1.4 1.4H5.6c-.8 0-1.4-.6-1.4-1.4v-1.3h-.9c-.7 0-1.3-.6-1.3-1.3v-4.9c0-1.1.7-2 1.7-2.3l1.7-4.3c.3-.7 1-1.2 1.8-1.2Zm.3 2.3L6.2 10h11.6l-1.3-3.2zM6.3 12.6a1.6 1.6 0 1 0 0 3.2 1.6 1.6 0 0 0 0-3.2Zm11.4 0a1.6 1.6 0 1 0 0 3.2 1.6 1.6 0 0 0 0-3.2Z",
        )],
        Glyph::Check => &[Stroke("m4.5 12.5 4.8 4.8L19.5 7", 3.0)],
        Glyph::Clock => &[Fill("M12 2.5a9.5 9.5 0 1 1 0 19 9.5 9.5 0 0 1 0-19Zm-1.2 4.3v6.4l4.6 2.9 1.2-1.9-3.6-2.2V6.8z")],
        Glyph::Close => &[Stroke("m6 6 12 12M18 6 6 18", 2.6)],
        Glyph::Copy => &[
            Fill("M5 2.5h7.5A2.5 2.5 0 0 1 15 5v1.5H6.5V15H5a2.5 2.5 0 0 1-2.5-2.5V5A2.5 2.5 0 0 1 5 2.5Z"),
            Fill("M10.5 8h8.5a2.5 2.5 0 0 1 2.5 2.5v8.5a2.5 2.5 0 0 1-2.5 2.5h-8.5a2.5 2.5 0 0 1-2.5-2.5v-8.5a2.5 2.5 0 0 1 2.5-2.5Z"),
        ],
        Glyph::Gauge => {
            &[Fill("M12 3.5a9.5 9.5 0 0 1 8.2 14.3c-.3.5-.8.7-1.3.7H5.1c-.5 0-1-.2-1.3-.7A9.5 9.5 0 0 1 12 3.5Zm4.6 5.2-5.3 3.9a1.6 1.6 0 1 0 2 2.2z")]
        }
        Glyph::NoSignal => &[
            Stroke("M2.5 9a14 14 0 0 1 19 0M5.8 12.5a9.3 9.3 0 0 1 12.4 0M9.1 16a4.6 4.6 0 0 1 5.8 0M3.5 3.5l17 17", 2.4),
            Fill("M10.4 19.3a1.6 1.6 0 1 0 3.2 0 1.6 1.6 0 1 0-3.2 0Z"),
        ],
        Glyph::Pc => &[Fill(
            "M3.8 3.5h16.4c1 0 1.8.8 1.8 1.8v10.4c0 1-.8 1.8-1.8 1.8H3.8c-1 0-1.8-.8-1.8-1.8V5.3c0-1 .8-1.8 1.8-1.8Zm.9 2.6v8.8h14.6V6.1zM8.5 19h7v2.5h-7z",
        )],
        Glyph::Refresh => &[Stroke("M19.5 12a7.5 7.5 0 1 1-2.2-5.3", 2.6), Fill("M20.5 3.2v6.3h-6.3z")],
        Glyph::Wrench => &[Fill("m20.4 6.4-3.3 3.3-2.6-.2-.2-2.6 3.3-3.3a5.4 5.4 0 0 0-6.9 6.8l-7.1 7.1a2 2 0 0 0 2.8 2.8l7.1-7.1a5.4 5.4 0 0 0 6.9-6.8Z")],
    }
}

type Point = (f32, f32);

fn flatten(d: &str) -> Vec<(Vec<Point>, bool)> {
    let mut tokens = Tokens { s: d.as_bytes(), i: 0 };
    let mut out: Vec<(Vec<Point>, bool)> = Vec::new();
    let mut line: Vec<Point> = Vec::new();
    let (mut cur, mut start): (Point, Point) = ((0.0, 0.0), (0.0, 0.0));
    let mut cmd = b'M';
    let end = |line: &mut Vec<Point>, out: &mut Vec<(Vec<Point>, bool)>, closed: bool| {
        if line.len() > 1 {
            out.push((std::mem::take(line), closed));
        } else {
            line.clear();
        }
    };
    while let Some(next) = tokens.command_or_number() {
        if let Some(c) = next {
            cmd = c;
            if c == b'Z' || c == b'z' {
                end(&mut line, &mut out, true);
                cur = start;
                continue;
            }
        }
        let rel = cmd.is_ascii_lowercase();
        let base = if rel { cur } else { (0.0, 0.0) };
        let pt = |t: &mut Tokens| -> Point {
            let x = t.number();
            let y = t.number();
            (base.0 + x, base.1 + y)
        };
        match cmd.to_ascii_uppercase() {
            b'M' => {
                end(&mut line, &mut out, false);
                cur = pt(&mut tokens);
                start = cur;
                line.push(cur);
                // Pairs after a move are lines.
                cmd = if rel { b'l' } else { b'L' };
            }
            b'L' => {
                cur = pt(&mut tokens);
                line.push(cur);
            }
            b'H' => {
                let x = tokens.number();
                cur = (if rel { cur.0 + x } else { x }, cur.1);
                line.push(cur);
            }
            b'V' => {
                let y = tokens.number();
                cur = (cur.0, if rel { cur.1 + y } else { y });
                line.push(cur);
            }
            b'C' => {
                let (c1, c2, to) = (pt(&mut tokens), pt(&mut tokens), pt(&mut tokens));
                cubic(&mut line, cur, c1, c2, to);
                cur = to;
            }
            b'A' => {
                let (rx, ry, rot) = (tokens.number(), tokens.number(), tokens.number());
                let (large, sweep) = (tokens.flag(), tokens.flag());
                let to = pt(&mut tokens);
                arc(&mut line, cur, rx, ry, rot, large, sweep, to);
                cur = to;
            }
            _ => break,
        }
    }
    end(&mut line, &mut out, false);
    out
}

struct Tokens<'a> {
    s: &'a [u8],
    i: usize,
}

impl Tokens<'_> {
    fn skip(&mut self) {
        while self.i < self.s.len() && matches!(self.s[self.i], b' ' | b',' | b'\n' | b'\t' | b'\r') {
            self.i += 1;
        }
    }

    /// A command; Some(None) when a number follows (the last command repeats); None at the end.
    fn command_or_number(&mut self) -> Option<Option<u8>> {
        self.skip();
        let c = *self.s.get(self.i)?;
        if c.is_ascii_alphabetic() && c != b'e' && c != b'E' {
            self.i += 1;
            Some(Some(c))
        } else {
            Some(None)
        }
    }

    fn number(&mut self) -> f32 {
        self.skip();
        let start = self.i;
        let mut seen_dot = false;
        let mut seen_e = false;
        while self.i < self.s.len() {
            let c = self.s[self.i];
            let at_start = self.i == start;
            let after_e = self.i > start && matches!(self.s[self.i - 1], b'e' | b'E');
            match c {
                b'0'..=b'9' => {}
                b'-' | b'+' if at_start || after_e => {}
                b'.' if !seen_dot && !seen_e => seen_dot = true,
                b'e' | b'E' if !seen_e && !at_start => seen_e = true,
                _ => break,
            }
            self.i += 1;
        }
        std::str::from_utf8(&self.s[start..self.i]).ok().and_then(|n| n.parse().ok()).unwrap_or(0.0)
    }

    /// An arc's flag: one character, which may be packed against what follows.
    fn flag(&mut self) -> bool {
        self.skip();
        let one = self.s.get(self.i) == Some(&b'1');
        self.i += 1;
        one
    }
}

fn cubic(line: &mut Vec<Point>, p0: Point, c1: Point, c2: Point, p3: Point) {
    const N: usize = 16;
    for i in 1..=N {
        let t = i as f32 / N as f32;
        let u = 1.0 - t;
        let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
        line.push((a * p0.0 + b * c1.0 + c * c2.0 + d * p3.0, a * p0.1 + b * c1.1 + c * c2.1 + d * p3.1));
    }
}

/// SVG's endpoint arc, through its centre (SVG 1.1, appendix F.6).
#[allow(clippy::too_many_arguments)]
fn arc(line: &mut Vec<Point>, from: Point, rx: f32, ry: f32, rotation: f32, large: bool, sweep: bool, to: Point) {
    let (mut rx, mut ry) = (rx.abs(), ry.abs());
    if rx == 0.0 || ry == 0.0 || from == to {
        line.push(to);
        return;
    }
    let phi = rotation.to_radians();
    let (sin, cos) = phi.sin_cos();
    let (dx, dy) = ((from.0 - to.0) / 2.0, (from.1 - to.1) / 2.0);
    let (x1, y1) = (cos * dx + sin * dy, -sin * dx + cos * dy);
    let lambda = (x1 * x1) / (rx * rx) + (y1 * y1) / (ry * ry);
    if lambda > 1.0 {
        rx *= lambda.sqrt();
        ry *= lambda.sqrt();
    }
    let num = rx * rx * ry * ry - rx * rx * y1 * y1 - ry * ry * x1 * x1;
    let den = rx * rx * y1 * y1 + ry * ry * x1 * x1;
    let mut k = (num / den).max(0.0).sqrt();
    if large == sweep {
        k = -k;
    }
    let (cx1, cy1) = (k * rx * y1 / ry, -k * ry * x1 / rx);
    let (cx, cy) = (cos * cx1 - sin * cy1 + (from.0 + to.0) / 2.0, sin * cx1 + cos * cy1 + (from.1 + to.1) / 2.0);
    let angle = |ux: f32, uy: f32, vx: f32, vy: f32| (ux * vy - uy * vx).atan2(ux * vx + uy * vy);
    let theta = angle(1.0, 0.0, (x1 - cx1) / rx, (y1 - cy1) / ry);
    let mut delta = angle((x1 - cx1) / rx, (y1 - cy1) / ry, (-x1 - cx1) / rx, (-y1 - cy1) / ry);
    if !sweep && delta > 0.0 {
        delta -= std::f32::consts::TAU;
    } else if sweep && delta < 0.0 {
        delta += std::f32::consts::TAU;
    }
    let n = ((delta.abs() / std::f32::consts::TAU) * 72.0).ceil().max(2.0) as usize;
    for i in 1..=n {
        let a = theta + delta * i as f32 / n as f32;
        let (x, y) = (rx * a.cos(), ry * a.sin());
        line.push((cos * x - sin * y + cx, sin * x + cos * y + cy));
    }
}

enum Shape {
    Fill(Vec<(Point, Point)>),
    Stroke(Vec<(Point, Point)>, f32),
}

impl Shape {
    fn of(part: &Part) -> Shape {
        let segments = |d: &str, close: bool| {
            let mut segs = Vec::new();
            for (points, closed) in flatten(d) {
                for pair in points.windows(2) {
                    segs.push((pair[0], pair[1]));
                }
                if (close || closed)
                    && let (Some(&first), Some(&last)) = (points.first(), points.last())
                    && first != last
                {
                    segs.push((last, first));
                }
            }
            segs
        };
        match part {
            Part::Fill(d) => Shape::Fill(segments(d, true)),
            Part::Stroke(d, w) => Shape::Stroke(segments(d, false), w / 2.0),
        }
    }

    fn covers(&self, (x, y): Point) -> bool {
        match self {
            Shape::Fill(edges) => {
                let mut inside = false;
                for &((x0, y0), (x1, y1)) in edges {
                    if (y0 > y) != (y1 > y) && x < x0 + (y - y0) / (y1 - y0) * (x1 - x0) {
                        inside = !inside;
                    }
                }
                inside
            }
            Shape::Stroke(segments, half) => segments.iter().any(|&((x0, y0), (x1, y1))| {
                let (dx, dy) = (x1 - x0, y1 - y0);
                let len = dx * dx + dy * dy;
                let t = if len == 0.0 { 0.0 } else { (((x - x0) * dx + (y - y0) * dy) / len).clamp(0.0, 1.0) };
                let (px, py) = (x0 + t * dx - x, y0 + t * dy - y);
                px * px + py * py <= half * half
            }),
        }
    }
}

/// egui fills only convex shapes, so a glyph is drawn here into a white mask `px` square:
/// even-odd within a path, separate paths adding up.
pub fn mask(glyph: Glyph, px: usize) -> ColorImage {
    const SAMPLES: usize = 5;
    let shapes: Vec<Shape> = parts(glyph).iter().map(Shape::of).collect();
    let scale = 24.0 / px as f32;
    let mut pixels = Vec::with_capacity(px * px);
    for row in 0..px {
        for col in 0..px {
            let mut hits = 0;
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    let at = ((col as f32 + (sx as f32 + 0.5) / SAMPLES as f32) * scale, (row as f32 + (sy as f32 + 0.5) / SAMPLES as f32) * scale);
                    if shapes.iter().any(|s| s.covers(at)) {
                        hits += 1;
                    }
                }
            }
            let alpha = (hits * 255 / (SAMPLES * SAMPLES)) as u8;
            pixels.push(Color32::from_white_alpha(alpha));
        }
    }
    ColorImage { size: [px, px], pixels }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(image: &ColorImage, x: f32, y: f32) -> u8 {
        let px = image.size[0];
        let (col, row) = ((x / 24.0 * px as f32) as usize, (y / 24.0 * px as f32) as usize);
        image.pixels[row * px + col].a()
    }

    #[test]
    fn cut_outs_are_holes_and_strokes_have_their_width() {
        let pc = mask(Glyph::Pc, 48);
        assert_eq!(at(&pc, 3.0, 10.0), 255, "the frame");
        assert_eq!(at(&pc, 12.0, 10.0), 0, "the screen");
        assert_eq!(at(&pc, 12.0, 20.2), 255, "the stand");
        let close = mask(Glyph::Close, 48);
        assert_eq!(at(&close, 12.0, 12.0), 255);
        assert_eq!(at(&close, 2.0, 12.0), 0);
        let clock = mask(Glyph::Clock, 48);
        assert_eq!(at(&clock, 11.5, 9.0), 0);
        assert_eq!(at(&clock, 6.0, 12.0), 255);
    }

    #[test]
    fn arcs_close_round() {
        let alert = mask(Glyph::Alert, 96);
        assert_eq!(at(&alert, 12.0, 17.4), 0, "the dot is a hole");
        assert_eq!(at(&alert, 12.0, 11.0), 0, "the bar is a hole");
        assert_eq!(at(&alert, 7.0, 18.5), 255, "the triangle");
        let copy = mask(Glyph::Copy, 96);
        assert_eq!(at(&copy, 7.2, 12.0), 0);
        assert_eq!(at(&copy, 14.0, 14.0), 255);
    }
}
