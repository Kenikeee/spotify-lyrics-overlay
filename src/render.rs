//! Draws the lyrics panel: header, previous line, current line (big, wraps to
//! two rows) and next line, right-aligned on a translucent rounded panel.

use std::collections::{HashMap, HashSet};

use fontdue::{Font, FontSettings, Metrics};
use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Transform};

const PAD: f32 = 12.0;
const MAX_W: f32 = 460.0;
const LINE_GAP: f32 = 1.35;
const PURPLE: (u8, u8, u8) = (0xb8, 0x7c, 0xff); // song · artist
const DIM: (u8, u8, u8) = (0x7d, 0x72, 0x94); // previous / next line
const CYAN: (u8, u8, u8) = (0x22, 0xe8, 0xff); // glow around the current line
const CYAN_CORE: (u8, u8, u8) = (0xc6, 0xfb, 0xff); // current line text

pub struct Row {
    text: String,
    px: f32,
    bold: bool,
    color: (u8, u8, u8),
    glow: bool,
}

pub struct Renderer {
    regular: Font,
    bold: Font,
    /// Fonts for characters the two above lack (CJK, ♪, ...), loaded only when
    /// a song needs them: fontdue unpacks every glyph up front, so a CJK font
    /// costs ~100 MB of RAM and loading them all at startup cost ~250 MB.
    extra: Vec<Font>,
    extra_files: Vec<(String, u32)>,
    looked_up: HashSet<char>,
    glyphs: HashMap<(char, u32, bool), (Metrics, Vec<u8>)>,
}

/// Font file and collection index fontconfig picks for a pattern.
fn resolve(pattern: &str) -> Option<(String, u32)> {
    let out = std::process::Command::new("fc-match").args(["-f", "%{file}\n%{index}", pattern]).output().ok()?;
    let out = String::from_utf8(out.stdout).ok()?;
    let (file, index) = out.split_once('\n')?;
    Some((file.to_owned(), index.trim().parse().unwrap_or(0)))
}

fn load_file(file: &str, index: u32) -> Option<Font> {
    let data = std::fs::read(file).ok()?;
    Font::from_bytes(data, FontSettings { collection_index: index, ..Default::default() }).ok()
}

fn load(pattern: &str) -> Option<Font> {
    let (file, index) = resolve(pattern)?;
    load_file(&file, index)
}

impl Renderer {
    pub fn new() -> Self {
        let (Some(regular), Some(bold)) = (load("sans-serif"), load("sans-serif:bold")) else {
            eprintln!("no fonts found via fc-match");
            std::process::exit(1);
        };
        Renderer { regular, bold, extra: vec![], extra_files: vec![], looked_up: HashSet::new(), glyphs: HashMap::new() }
    }

    fn covered(&self, c: char) -> bool {
        self.regular.lookup_glyph_index(c) != 0
            && self.bold.lookup_glyph_index(c) != 0
            || self.extra.iter().any(|f| f.lookup_glyph_index(c) != 0)
    }

    /// Load fonts for any characters in `text` the main fonts can't draw.
    /// Call with a song's text before drawing it.
    pub fn prepare(&mut self, text: &str) {
        for c in text.chars() {
            if c.is_whitespace() || c.is_control() || self.covered(c) || !self.looked_up.insert(c) {
                continue;
            }
            let Some((file, index)) = resolve(&format!("sans-serif:charset={:x}", c as u32)) else { continue };
            if self.extra_files.iter().any(|(f, i)| *f == file && *i == index) {
                continue;
            }
            if let Some(font) = load_file(&file, index).filter(|f| f.lookup_glyph_index(c) != 0) {
                eprintln!("font: loaded {file} for {c:?}");
                self.extra.push(font);
                self.extra_files.push((file, index));
            }
        }
    }

    fn font_for(&self, c: char, bold: bool) -> &Font {
        let main = if bold { &self.bold } else { &self.regular };
        if main.lookup_glyph_index(c) != 0 {
            return main;
        }
        self.extra.iter().find(|f| f.lookup_glyph_index(c) != 0).unwrap_or(main)
    }

    fn width(&self, s: &str, px: f32, bold: bool) -> f32 {
        s.chars().map(|c| self.font_for(c, bold).metrics(c, px).advance_width).sum()
    }

    fn ellipsize(&self, s: &str, px: f32, bold: bool) -> String {
        if self.width(s, px, bold) <= MAX_W {
            return s.to_owned();
        }
        let budget = MAX_W - self.width("…", px, bold);
        let (mut w, mut out) = (0.0, String::new());
        for c in s.chars() {
            w += self.font_for(c, bold).metrics(c, px).advance_width;
            if w > budget {
                break;
            }
            out.push(c);
        }
        out.trim_end().to_owned() + "…"
    }

    /// Word-wrap into at most `max_rows` rows; the last one is ellipsized.
    fn wrap(&self, s: &str, px: f32, bold: bool, max_rows: usize) -> Vec<String> {
        let mut rows: Vec<String> = vec![];
        let mut cur = String::new();
        for word in s.split_whitespace() {
            let cand = if cur.is_empty() { word.to_owned() } else { format!("{cur} {word}") };
            if self.width(&cand, px, bold) <= MAX_W || cur.is_empty() {
                cur = cand;
            } else {
                rows.push(std::mem::take(&mut cur));
                cur = word.to_owned();
            }
        }
        if !cur.is_empty() {
            rows.push(cur);
        }
        if rows.len() > max_rows {
            let rest = rows[max_rows - 1..].join(" ");
            rows.truncate(max_rows - 1);
            rows.push(rest);
        }
        rows.into_iter().map(|r| self.ellipsize(&r, px, bold)).collect()
    }

    pub fn rows(&self, header: &str, prev: Option<&str>, cur: &str, next: Option<&str>) -> Vec<Row> {
        let note = |s: &str| if s.trim().is_empty() { "♪".to_owned() } else { s.to_owned() };
        let mut v = vec![self.header(header)];
        if let Some(p) = prev {
            v.push(Row { text: self.ellipsize(&note(p), 15.0, false), px: 15.0, bold: false, color: DIM, glow: false });
        }
        for r in self.wrap(&note(cur), 20.0, true, 2) {
            v.push(Row { text: r, px: 20.0, bold: true, color: CYAN_CORE, glow: true });
        }
        if let Some(n) = next {
            v.push(Row { text: self.ellipsize(&note(n), 15.0, false), px: 15.0, bold: false, color: DIM, glow: false });
        }
        v
    }

    fn header(&self, header: &str) -> Row {
        Row { text: self.ellipsize(header, 12.0, true), px: 12.0, bold: true, color: PURPLE, glow: false }
    }

    /// Header plus a short dim message (e.g. no lyrics found).
    pub fn notice(&self, header: &str, text: &str) -> Vec<Row> {
        vec![
            self.header(header),
            Row { text: self.ellipsize(text, 15.0, false), px: 15.0, bold: false, color: DIM, glow: false },
        ]
    }

    pub fn measure(&self, rows: &[Row]) -> (u32, u32) {
        let w = rows.iter().map(|r| self.width(&r.text, r.px, r.bold)).fold(120.0, f32::max);
        let h: f32 = rows.iter().map(|r| r.px * LINE_GAP).sum();
        ((w + 2.0 * PAD).ceil() as u32, (h + 2.0 * PAD - 4.0).ceil() as u32)
    }

    pub fn draw(&mut self, pm: &mut Pixmap, rows: &[Row], s: f32) {
        pm.fill(Color::TRANSPARENT);
        let (w, h) = (pm.width() as f32 / s, pm.height() as f32 / s);
        let mut p = Paint::default();
        p.set_color(Color::from_rgba8(0x11, 0x10, 0x16, 190));
        p.anti_alias = true;
        pm.fill_path(&rrect(0.0, 0.0, w, h, 10.0), &p, FillRule::Winding, Transform::from_scale(s, s), None);

        // Lay out every row, collecting the glowing ones into one coverage mask.
        let (pw, ph) = (pm.width() as usize, pm.height() as usize);
        let mut glow = vec![0f32; pw * ph];
        let mut placed = vec![];
        let mut y = PAD - 2.0;
        for r in rows {
            let lm = self.regular.horizontal_line_metrics(r.px).unwrap();
            let lh = r.px * LINE_GAP;
            let baseline = y + (lh - (lm.ascent - lm.descent)) / 2.0 + lm.ascent;
            let x = w - PAD - self.width(&r.text, r.px, r.bold);
            let mut cov = vec![0f32; pw * ph];
            self.coverage(&mut cov, pw, ph, &r.text, x * s, baseline * s, r.px * s, r.bold);
            if r.glow {
                glow.iter_mut().zip(&cov).for_each(|(g, c)| *g = g.max(*c));
            }
            placed.push((cov, r.color));
            y += lh;
        }
        // Soft cyan halo under the current line, then the text itself on top.
        blur(&mut glow, pw, ph, (4.0 * s) as usize);
        glow.iter_mut().for_each(|g| *g = (*g * 2.2).min(1.0) * 0.75);
        blend(pm, &glow, CYAN);
        for (cov, color) in &placed {
            blend(pm, cov, *color);
        }
    }

    /// Rasterize a text run into a coverage mask (0..1 per pixel).
    fn coverage(&mut self, out: &mut [f32], w: usize, h: usize, s: &str, x: f32, baseline: f32, px: f32, bold: bool) {
        let mut pen = x;
        for c in s.chars() {
            let key = (c, px.to_bits(), bold);
            if !self.glyphs.contains_key(&key) {
                let g = self.font_for(c, bold).rasterize(c, px);
                self.glyphs.insert(key, g);
            }
            let (m, cov) = &self.glyphs[&key];
            let gx = (pen + m.xmin as f32).round() as i32;
            let gy = (baseline - m.height as f32 - m.ymin as f32).round() as i32;
            for row in 0..m.height as i32 {
                for col in 0..m.width as i32 {
                    let (dx, dy) = (gx + col, gy + row);
                    if dx < 0 || dy < 0 || dx >= w as i32 || dy >= h as i32 {
                        continue;
                    }
                    let a = cov[(row * m.width as i32 + col) as usize] as f32 / 255.0;
                    let o = &mut out[dy as usize * w + dx as usize];
                    *o = o.max(a);
                }
            }
            pen += m.advance_width;
        }
    }
}

/// Paint `color` through a coverage mask onto the premultiplied pixmap.
fn blend(pm: &mut Pixmap, mask: &[f32], color: (u8, u8, u8)) {
    let src = [color.0 as f32, color.1 as f32, color.2 as f32, 255.0];
    for (px, &a) in pm.data_mut().chunks_exact_mut(4).zip(mask) {
        if a <= 0.0 {
            continue;
        }
        for ch in 0..4 {
            px[ch] = (src[ch] * a + px[ch] as f32 * (1.0 - a)).round() as u8;
        }
    }
}

/// Three box-blur passes each way: a cheap near-Gaussian blur.
fn blur(buf: &mut [f32], w: usize, h: usize, r: usize) {
    if r == 0 {
        return;
    }
    let mut tmp = vec![0f32; buf.len()];
    for _ in 0..3 {
        for (horizontal, len, stride, lines, step) in [(true, w, 1, h, w), (false, h, w, w, 1)] {
            let (a, b): (&[f32], &mut [f32]) = if horizontal { (&*buf, &mut tmp) } else { (&tmp, &mut *buf) };
            for l in 0..lines {
                let base = l * step;
                let mut acc = 0.0;
                let get = |i: isize| if i < 0 || i >= len as isize { 0.0 } else { a[base + i as usize * stride] };
                for i in -(r as isize)..=(r as isize) {
                    acc += get(i);
                }
                for i in 0..len {
                    b[base + i * stride] = acc / (2 * r + 1) as f32;
                    acc += get(i as isize + r as isize + 1) - get(i as isize - r as isize);
                }
            }
        }
    }
}

fn rrect(x: f32, y: f32, w: f32, h: f32, r: f32) -> tiny_skia::Path {
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.quad_to(x + w, y, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.quad_to(x + w, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.quad_to(x, y + h, x, y + h - r);
    pb.line_to(x, y + r);
    pb.quad_to(x, y, x + r, y);
    pb.close();
    pb.finish().unwrap()
}
