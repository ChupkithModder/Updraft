//! Putting pictures together: the film strip under a screenshot.
use crate::capture::Frame;

impl Frame {
    /// Scaled down to fit into a box of this size, with black around it.
    pub fn fit(&self, w: u32, h: u32) -> Frame {
        let k = (w as f32 / self.w as f32).min(h as f32 / self.h as f32);
        let s = self.resized(((self.w as f32 * k) as u32).clamp(1, w), ((self.h as f32 * k) as u32).clamp(1, h));
        let mut out = Frame { w, h, bgra: vec![0; (w * h * 4) as usize] };
        out.put(&s, (w - s.w) / 2, (h - s.h) / 2);
        out
    }

    fn put(&mut self, f: &Frame, x: u32, y: u32) {
        let n = f.w.min(self.w.saturating_sub(x)) as usize * 4;
        for r in 0..f.h.min(self.h.saturating_sub(y)) {
            let (a, b) = (((r + y) * self.w + x) as usize * 4, (r * f.w) as usize * 4);
            self.bgra[a..a + n].copy_from_slice(&f.bgra[b..b + n]);
        }
    }

    /// This picture with small ones in rows of four below it.
    pub fn above(&self, small: &[&Frame]) -> Frame {
        let (w, h) = small.first().map(|f| (f.w, f.h)).unwrap_or((1, 1));
        let gap = 4;
        let rows = small.len().div_ceil(4) as u32;
        let mut out = Frame { w: self.w, h: self.h + rows * (h + gap), bgra: vec![0; (self.w * (self.h + rows * (h + gap)) * 4) as usize] };
        out.put(self, 0, 0);
        for (i, f) in small.iter().enumerate() {
            out.put(f, i as u32 % 4 * w, self.h + gap + i as u32 / 4 * (h + gap));
        }
        out
    }
}
