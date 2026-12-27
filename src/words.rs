//! Text layers: operations, and the one drawing of them that the editor, stills and renders share.
//! White letters with a dark edge, centred on a point of the frame.
use crate::media::Image;
use crate::model::{Text, Timeline};
use crate::ops::clean;
use anyhow::{anyhow, bail, Result};
use std::sync::OnceLock;

/// Fraction of the frame's height.
pub const SIZE: f32 = 0.07;
/// Where new text goes: centred, in the lower third.
pub const AT: (f32, f32) = (0.5, 0.8);
const FONTS: &[&str] = &["/System/Library/Fonts/Supplemental/Arial Bold.ttf", "/System/Library/Fonts/Supplemental/Arial.ttf", "/System/Library/Fonts/Geneva.ttf"];

fn font() -> Option<&'static fontdue::Font> {
    static F: OnceLock<Option<fontdue::Font>> = OnceLock::new();
    F.get_or_init(|| FONTS.iter().find_map(|p| fontdue::Font::from_bytes(std::fs::read(p).ok()?, fontdue::FontSettings::default()).ok())).as_ref()
}

/// How wide a line is at this size.
pub fn width(s: &str, px: f32) -> f32 {
    font().map_or(0.0, |f| s.chars().map(|c| f.metrics(c, px).advance_width).sum())
}

/// Write a line into a picture, middled in its height, and return where the pen stops. The picture's own see-through
/// parts stay as they are.
pub fn write(img: &mut Image, s: &str, mut pen: f32, px: f32, c: [u8; 3]) -> f32 {
    let Some(font) = font() else { return pen };
    let base = ((img.h as f32 + px * 0.72) / 2.0).round() as i32;
    for ch in s.chars() {
        let (m, cover) = font.rasterize(ch, px);
        let (gx, gy) = (pen.round() as i32 + m.xmin, base - m.ymin - m.height as i32);
        for (i, a) in cover.iter().enumerate().filter(|(_, a)| **a > 0) {
            let (x, y) = (gx + (i % m.width) as i32, gy + (i / m.width) as i32);
            if x >= 0 && y >= 0 && x < img.w as i32 && y < img.h as i32 {
                let at = ((y as u32 * img.w + x as u32) * 4) as usize;
                for (k, v) in c.iter().enumerate() {
                    let was = img.rgba[at + k] as u32;
                    img.rgba[at + k] = ((*v as u32 * *a as u32 + was * (255 - *a as u32)) / 255) as u8;
                }
            }
        }
        pen += m.advance_width;
    }
    pen
}

/// A change to text; `None` leaves that part alone.
#[derive(Default, Clone)]
pub struct Change {
    pub text: Option<String>,
    pub frame: Option<i64>,
    pub frames: Option<i64>,
    pub x: Option<f32>,
    pub y: Option<f32>,
    pub size: Option<f32>,
}

fn apply(t: &Timeline, w: &mut Text, c: &Change) -> Result<()> {
    let ft = t.frame_ticks();
    if let Some(s) = &c.text {
        w.text = clean(s);
        if w.text.is_empty() {
            bail!("text needs words");
        }
    }
    if let Some(f) = c.frame {
        w.at_ticks = f.clamp(0, (t.frames() - 1).max(0)) * ft;
    }
    if let Some(n) = c.frames {
        w.duration_ticks = n.max(1) * ft;
    }
    w.x = c.x.unwrap_or(w.x).clamp(0.0, 1.0);
    w.y = c.y.unwrap_or(w.y).clamp(0.0, 1.0);
    w.size = c.size.unwrap_or(w.size).clamp(0.02, 0.3);
    Ok(())
}

pub fn add(t: &mut Timeline, c: &Change) -> Result<String> {
    if c.text.as_deref().is_none_or(|s| clean(s).is_empty()) {
        bail!("text needs words");
    }
    let id = (1..).map(|n| format!("t{n}")).find(|id| t.texts.iter().all(|w| &w.id != id)).unwrap();
    let two_seconds = (2.0 * t.fps()).round() as i64;
    let mut w = Text { id: id.clone(), text: String::new(), at_ticks: 0, duration_ticks: two_seconds * t.frame_ticks(), x: AT.0, y: AT.1, size: SIZE, hand: false };
    apply(t, &mut w, c)?;
    let said = format!("added text {id} \"{}\"", w.text);
    t.texts.push(w);
    Ok(said)
}

pub fn set(t: &mut Timeline, id: &str, c: &Change) -> Result<String> {
    let i = t.texts.iter().position(|w| w.id == id).ok_or_else(|| anyhow!("no text {id}"))?;
    let mut w = t.texts[i].clone();
    apply(t, &mut w, c)?;
    let said = format!("changed text {id} \"{}\"", w.text);
    t.texts[i] = w;
    Ok(said)
}

pub fn remove(t: &mut Timeline, id: &str) -> Result<String> {
    let i = t.texts.iter().position(|w| w.id == id).ok_or_else(|| anyhow!("no text {id}"))?;
    let w = t.texts.remove(i);
    Ok(format!("removed text \"{}\"", w.text))
}

/// The texts showing at a frame, bottom one first.
pub fn at(t: &Timeline, frame: i64) -> impl Iterator<Item = &Text> {
    let x = frame * t.frame_ticks();
    t.texts.iter().filter(move |w| x >= w.at_ticks && x < w.at_ticks + w.duration_ticks)
}

/// One text drawn for a frame of `fw` by `fh` pixels: a tight transparent picture.
pub fn draw(w: &Text, fw: u32, fh: u32) -> Option<Image> {
    let font = font()?;
    let px = (w.size * fh as f32).max(6.0);
    let edge = (px / 16.0).round().max(1.0) as i32;
    let width = |s: &str| s.chars().map(|c| font.metrics(c, px).advance_width).sum::<f32>();
    // Wrap on words inside nine tenths of the frame.
    let mut lines: Vec<String> = vec![String::new()];
    for word in w.text.split_whitespace() {
        let last = lines.last_mut().unwrap();
        let joined = if last.is_empty() { word.to_string() } else { format!("{last} {word}") };
        if last.is_empty() || width(&joined) <= fw as f32 * 0.9 {
            *last = joined;
        } else {
            lines.push(word.to_string());
        }
    }
    let lh = (px * 1.2).ceil() as i32;
    let wide = lines.iter().map(|l| width(l)).fold(1.0, f32::max).ceil() as i32 + 2 * edge + 2;
    let (iw, ih) = (wide.min(fw as i32).max(1), (lh * lines.len() as i32 + 2 * edge).min(fh as i32).max(1));
    let mut fill = vec![0u8; (iw * ih) as usize];
    for (n, line) in lines.iter().enumerate() {
        let mut pen = (iw as f32 - width(line)) / 2.0;
        let base = edge + lh * n as i32 + (px * 0.95) as i32;
        for ch in line.chars() {
            let (m, cover) = font.rasterize(ch, px);
            let (gx, gy) = (pen.round() as i32 + m.xmin, base - m.ymin - m.height as i32);
            for y in 0..m.height as i32 {
                for x in 0..m.width as i32 {
                    let (tx, ty) = (gx + x, gy + y);
                    if tx >= 0 && ty >= 0 && tx < iw && ty < ih {
                        let i = (ty * iw + tx) as usize;
                        fill[i] = fill[i].max(cover[(y * m.width as i32 + x) as usize]);
                    }
                }
            }
            pen += m.advance_width;
        }
    }
    // The dark edge is the letters spread by `edge` pixels, first across, then down.
    let spread = |from: &[u8], dx: i32, dy: i32| -> Vec<u8> {
        (0..iw * ih)
            .map(|i| {
                let (x, y) = (i % iw, i / iw);
                (-edge..=edge)
                    .map(|k| {
                        let (a, b) = (x + k * dx, y + k * dy);
                        if a >= 0 && b >= 0 && a < iw && b < ih { from[(b * iw + a) as usize] } else { 0 }
                    })
                    .max()
                    .unwrap_or(0)
            })
            .collect()
    };
    let around = spread(&spread(&fill, 1, 0), 0, 1);
    let rgba = fill.iter().zip(&around).flat_map(|(f, a)| {
        let alpha = (*f).max((*a as u32 * 220 / 255) as u8);
        // Straight alpha: white where there is letter, black where there is only edge.
        let v = if alpha == 0 { 0 } else { (*f as u32 * 255 / alpha as u32).min(255) as u8 };
        [v, v, v, alpha]
    }).collect();
    Some(Image { w: iw as u32, h: ih as u32, rgba })
}

/// Top left corner of a drawn text in the frame, kept inside it.
pub fn corner(w: &Text, img: &Image, fw: u32, fh: u32) -> (u32, u32) {
    let place = |centre: f32, size: u32, frame: u32| ((centre * frame as f32 - size as f32 / 2.0).round().max(0.0) as u32).min(frame.saturating_sub(size));
    (place(w.x, img.w, fw), place(w.y, img.h, fh))
}

/// Lay the frame's texts over a picture of it.
pub fn burn(t: &Timeline, frame: i64, base: &mut Image) {
    for w in at(t, frame) {
        let Some(img) = draw(w, base.w, base.h) else { continue };
        let (x0, y0) = corner(w, &img, base.w, base.h);
        for y in 0..img.h.min(base.h - y0) {
            for x in 0..img.w.min(base.w - x0) {
                let s = ((y * img.w + x) * 4) as usize;
                let d = (((y0 + y) * base.w + x0 + x) * 4) as usize;
                let a = img.rgba[s + 3] as u32;
                for c in 0..3 {
                    base.rgba[d + c] = ((img.rgba[s + c] as u32 * a + base.rgba[d + c] as u32 * (255 - a)) / 255) as u8;
                }
            }
        }
    }
}
