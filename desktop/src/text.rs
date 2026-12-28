//! Text rendering with shaping and right-to-left support (for Persian).
use crate::frame::{blend, Frame};
use cosmic_text::{Attrs, Buffer, Color, FontSystem, Metrics, Shaping, SwashCache};

pub struct Text {
    fonts: FontSystem,
    cache: SwashCache,
}

impl Text {
    pub fn new() -> Self {
        Text { fonts: FontSystem::new(), cache: SwashCache::new() }
    }
    pub fn draw(&mut self, dst: &mut Frame, text: &str, x: i32, y: i32, width: i32, size: f32) {
        let mut buf = Buffer::new(&mut self.fonts, Metrics::new(size, size * 1.3));
        buf.set_size(&mut self.fonts, Some(width.max(1) as f32), None);
        buf.set_text(&mut self.fonts, text, Attrs::new(), Shaping::Advanced);
        buf.shape_until_scroll(&mut self.fonts, false);
        let (w, h) = (dst.w as i32, dst.h as i32);
        buf.draw(&mut self.fonts, &mut self.cache, Color::rgb(255, 255, 255), |px, py, pw, ph, c| {
            for yy in py + y..py + y + ph as i32 {
                for xx in px + x..px + x + pw as i32 {
                    if xx >= 0 && yy >= 0 && xx < w && yy < h {
                        let i = (yy as usize * dst.w + xx as usize) * 4;
                        let d = &mut dst.data[i..i + 4];
                        if d[3] == 255 {
                            blend(d, [c.r(), c.g(), c.b(), c.a()], 255);
                        } else if c.a() > 0 {
                            // Transparent picture: keep the glyph colour and add up the coverage.
                            let a = c.a() as u32 + d[3] as u32 * (255 - c.a() as u32) / 255;
                            d.copy_from_slice(&[c.r(), c.g(), c.b(), a as u8]);
                        }
                    }
                }
            }
        });
    }
}
