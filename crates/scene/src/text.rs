use std::cell::OnceCell;

use ab_glyph::{Font, FontArc, GlyphId, PxScale, ScaleFont, point};
use glam::Vec2;

use crate::Error;
use crate::document::{Horizontal, TextObject};

const PIXELS_PER_POINT: f32 = 300.0 / 72.0;
const SYMBOLS: u32 = 0xF000;
const TAB: &str = "    ";
const MAX_LETTERS: usize = 20_000;
const ELLIPSIS: char = '…';

pub type Spare = Box<dyn Fn() -> Vec<Vec<u8>>>;

pub struct Fonts {
    main: FontArc,
    others: OnceCell<Vec<FontArc>>,
    spare: Spare,
}

pub struct Written {
    pub size: Vec2,
    pub width: u32,
    pub height: u32,
    pub coverage: Vec<u8>,
}

#[derive(Debug, Clone, Copy)]
struct Letter {
    font: usize,
    glyph: GlyphId,
    x: f32,
}

#[derive(Debug, Clone, Default)]
struct Line {
    letters: Vec<Letter>,
    width: f32,
}

pub fn em(points: f32) -> f32 {
    return points * PIXELS_PER_POINT;
}

impl Fonts {
    pub fn new(main: Vec<u8>, spare: Spare) -> Result<Self, Error> {
        let main = FontArc::try_from_vec(main).map_err(|_| Error::Format("unreadable font"))?;
        return Ok(Self { main, others: OnceCell::new(), spare });
    }

    fn others(&self) -> &[FontArc] {
        return self.others.get_or_init(|| {
            return (self.spare)().into_iter().filter_map(|bytes| FontArc::try_from_vec(bytes).ok()).collect();
        });
    }

    fn font(&self, index: usize) -> &FontArc {
        return index.checked_sub(1).and_then(|index| self.others().get(index)).unwrap_or(&self.main);
    }

    fn scale(&self, font: usize, em: f32) -> PxScale {
        let font = self.font(font);
        return PxScale::from(em * font.height_unscaled() / font.units_per_em().unwrap_or(1000.0));
    }

    fn find(&self, letter: char) -> Option<(usize, GlyphId)> {
        let known = |font: &FontArc| {
            let symbol = char::from_u32(SYMBOLS + letter as u32).filter(|_| (letter as u32) < 256);
            return [Some(letter), symbol]
                .into_iter()
                .flatten()
                .map(|letter| font.glyph_id(letter))
                .find(|id| id.0 != 0);
        };
        if letter.is_whitespace() || letter.is_control() {
            return known(&self.main).map(|glyph| (0, glyph));
        }
        let others = || self.others().iter().zip(1..).find_map(|(font, index)| Some((index, known(font)?)));
        return known(&self.main).map(|glyph| (0, glyph)).or_else(others);
    }

    fn line(&self, text: &str, em: f32, spacing: f32) -> Line {
        let mut line = Line::default();
        let mut last: Option<(usize, GlyphId)> = None;
        for letter in text.chars() {
            let Some((index, glyph)) = self.find(letter) else {
                line.width += em / 3.0;
                last = None;
                continue;
            };
            let font = self.font(index).as_scaled(self.scale(index, em));
            if let Some((_, before)) = last.filter(|(font, _)| *font == index) {
                line.width += font.kern(before, glyph);
            }
            line.letters.push(Letter { font: index, glyph, x: line.width });
            line.width += font.h_advance(glyph) + spacing;
            last = Some((index, glyph));
        }
        return line;
    }

    fn wrap(&self, text: &str, em: f32, spacing: f32, limit: f32) -> Vec<String> {
        let fits = |text: &str| self.line(text.trim_end(), em, spacing).width <= limit;
        if fits(text) {
            return vec![text.to_string()];
        }
        let mut lines = Vec::new();
        let mut current = String::new();
        for word in text.split_inclusive(' ') {
            if !current.is_empty() && !fits(&format!("{current}{word}")) {
                lines.push(std::mem::take(&mut current));
            }
            if fits(word) {
                current.push_str(word);
                continue;
            }
            for letter in word.chars() {
                if !current.is_empty() && !fits(&format!("{current}{letter}")) {
                    lines.push(std::mem::take(&mut current));
                }
                current.push(letter);
            }
        }
        lines.push(current);
        return lines;
    }

    fn lines(&self, text: &TextObject, em: f32) -> Vec<Line> {
        let plain: String = text.text.chars().filter(|letter| *letter != '\r').take(MAX_LETTERS).collect();
        let plain = plain.replace('\t', TAB);
        let spacing = text.spacing.x;
        let mut rows: Vec<String> = Vec::new();
        for paragraph in plain.split('\n') {
            match text.max_width.filter(|limit| *limit > 0.0) {
                Some(limit) => rows.extend(self.wrap(paragraph, em, spacing, limit)),
                None => rows.push(paragraph.to_string()),
            }
        }
        if let Some(most) = text.max_rows.filter(|most| *most < rows.len()) {
            rows.truncate(most);
            if let Some(last) = rows.last_mut().filter(|_| text.ellipsis) {
                let limit = text.max_width.unwrap_or(f32::INFINITY);
                while !last.is_empty() && self.line(&format!("{last}{ELLIPSIS}"), em, spacing).width > limit {
                    last.pop();
                }
                last.push(ELLIPSIS);
            }
        }
        return rows.iter().map(|row| self.line(row.trim_end(), em, spacing)).collect();
    }

    fn row_height(&self, em: f32) -> (f32, f32) {
        let font = self.main.as_scaled(self.scale(0, em));
        return (font.height() + font.line_gap(), font.ascent());
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_precision_loss)]
    pub fn write(&self, text: &TextObject, largest: f32) -> Written {
        let em = em(text.point_size);
        let lines = self.lines(text, em);
        let (row, ascent) = self.row_height(em);
        let row = (row + text.spacing.y).max(1.0);
        let inner = Vec2::new(lines.iter().map(|line| line.width).fold(0.0, f32::max), row * lines.len() as f32);
        let size = (inner + 2.0 * text.padding).max(Vec2::ONE);
        let density = (largest / size.max_element()).min(1.0);
        let (width, height) = ((size.x * density).ceil() as u32, (size.y * density).ceil() as u32);
        let mut coverage = vec![0_u8; width as usize * height as usize];
        for (index, line) in lines.iter().enumerate() {
            let left = match text.horizontal {
                Horizontal::Left => 0.0,
                Horizontal::Center => (inner.x - line.width) / 2.0,
                Horizontal::Right => inner.x - line.width,
            };
            let base = text.padding + row * index as f32 + ascent;
            for letter in &line.letters {
                let place = point((text.padding + left + letter.x) * density, base * density);
                let glyph = letter.glyph.with_scale_and_position(self.scale(letter.font, em * density), place);
                let Some(outline) = self.font(letter.font).outline_glyph(glyph) else { continue };
                let corner = outline.px_bounds().min;
                outline.draw(|x, y, part| {
                    let (x, y) = (corner.x as i64 + i64::from(x), corner.y as i64 + i64::from(y));
                    if (0..i64::from(width)).contains(&x) && (0..i64::from(height)).contains(&y) {
                        let slot = &mut coverage[y as usize * width as usize + x as usize];
                        *slot = slot.saturating_add((part * 255.0).round() as u8);
                    }
                });
            }
        }
        return Written { size, width, height, coverage };
    }
}
