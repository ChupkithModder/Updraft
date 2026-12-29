//! Where a note goes: right beside what it is about, over whatever is emptiest there.
use crate::util::Rect;
use std::sync::Mutex;

/// The notes on screen now and where they are. Claude's own pictures of the screen leave them out.
pub static SHOWN: Mutex<Vec<(String, Rect)>> = Mutex::new(vec![]);

const CELL: usize = 16;

/// Where on the screen there is something to read. Text is full of hard edges; photos and plain surfaces are not.
#[derive(Clone, Default)]
pub struct Ink {
    w: usize,
    h: usize,
    /// Cells with text in them, added up from the top left.
    sum: Vec<u32>,
}

impl Ink {
    pub fn of(bgra: &[u8], w: usize, h: usize) -> Self {
        let (cw, ch) = (w / CELL, h / CELL);
        if bgra.len() < w * h * 4 {
            return Self::default();
        }
        Self::from(cw, ch, |cx, cy| {
            let mut hard = 0;
            for y in (cy * CELL..(cy + 1) * CELL).step_by(3) {
                let row = &bgra[(y * w + cx * CELL) * 4..][..CELL * 4];
                hard += row.chunks_exact(4).zip(row.chunks_exact(4).skip(1)).filter(|(a, b)| a[1].abs_diff(b[1]) > 40).count();
            }
            hard >= 6
        })
    }

    fn from(w: usize, h: usize, text: impl Fn(usize, usize) -> bool) -> Self {
        let mut sum = vec![0u32; (w + 1) * (h + 1)];
        for y in 0..h {
            let mut row = 0;
            for x in 0..w {
                row += text(x, y) as u32;
                sum[(y + 1) * (w + 1) + x + 1] = sum[y * (w + 1) + x + 1] + row;
            }
        }
        Self { w, h, sum }
    }

    /// How much of this area is text, from 0 to 1.
    pub fn under(&self, r: &Rect) -> f32 {
        if self.sum.is_empty() {
            return 0.0;
        }
        let at = |v: f32, most: usize| ((v / CELL as f32).max(0.0) as usize).min(most);
        let (x0, y0) = (at(r.x, self.w), at(r.y, self.h));
        let (x1, y1) = (at(r.right() + CELL as f32 - 1.0, self.w), at(r.bottom() + CELL as f32 - 1.0, self.h));
        if x1 <= x0 || y1 <= y0 {
            return 0.0;
        }
        let s = |x: usize, y: usize| self.sum[y * (self.w + 1) + x];
        (s(x1, y1) + s(x0, y0) - s(x0, y1) - s(x1, y0)) as f32 / ((x1 - x0) * (y1 - y0)) as f32
    }
}

/// What a note has to fit in with. All in pixels; `s` is how much larger than normal things are drawn.
pub struct Room<'a> {
    pub screen: (f32, f32),
    pub s: f32,
    /// Where a bubble below the logo starts.
    pub under: f32,
    pub hud: Rect,
    /// The notes that are there already.
    pub taken: &'a [Rect],
    pub ink: &'a Ink,
}

/// The top left corner for a card of this size. `side` is 0 for beside `near`, 2 for below the logo, and -1 or 1 for
/// the left or right edge of the window `near`.
pub fn place((cw, ch): (f32, f32), near: Rect, side: i32, win: Rect, room: &Room) -> (f32, f32) {
    let (s, (sw, sh)) = (room.s, room.screen);
    let gap = 13.0 * s;
    let bottom = sh - 60.0 * s;
    let clampx = |x: f32| x.clamp(14.0 * s, (sw - cw - 14.0 * s).max(14.0 * s));
    let clampy = |y: f32| y.clamp(14.0 * s, (bottom - ch).max(14.0 * s));
    if side == 0 {
        if let Some(at) = beside((cw, ch), near, win, room) {
            return at;
        }
    }
    let first = match side {
        2 => (sw / 2.0 - cw / 2.0, room.under),
        0 => (near.right() + gap, near.cy() - ch / 2.0),
        _ => {
            let out = if side > 0 { near.right() + gap } else { near.x - gap - cw };
            let x = if out >= 8.0 && out + cw <= sw - 8.0 {
                out
            } else if side > 0 {
                near.right().min(sw) - cw - 26.0 * s
            } else {
                near.x.max(0.0) + 26.0 * s
            };
            (x, near.y.max(0.0) + 34.0 * s)
        }
    };
    let (x, mut y) = (clampx(first.0), clampy(first.1));
    for _ in 0..40 {
        let r = Rect::new(x - 4.0, y - gap * 0.9, cw + 8.0, ch + gap * 1.8);
        let hit = room.taken.iter().find(|t| t.overlaps(&r)).copied().or((side != 2 && room.hud.overlaps(&r)).then_some(room.hud));
        match hit {
            None => return (x, y),
            Some(t) => y = t.bottom() + gap,
        }
        if y + ch > bottom {
            break;
        }
    }
    (clampx(first.0), clampy(first.1))
}

/// Right next to the thing, on the side where the least is covered. Every step away from it has to be worth it.
fn beside((cw, ch): (f32, f32), near: Rect, win: Rect, room: &Room) -> Option<(f32, f32)> {
    let (s, (sw, sh)) = (room.s, room.screen);
    let gap = 13.0 * s;
    let bottom = sh - 60.0 * s;
    let mid = near.cy() - ch / 2.0;
    let mut spots: Vec<(f32, f32, f32)> = vec![];
    for step in 0..=30 {
        let far = step as f32 * 18.0 * s;
        for lift in [0.0, -0.3, 0.3, -0.6, 0.6] {
            let y = mid + lift * ch;
            let cost = far + (lift * ch).abs() * 0.8;
            spots.push((near.right() + gap + far, y, cost));
            spots.push((near.x - gap - cw - far, y, cost + 4.0 * s));
        }
        if step < 12 {
            for x in [near.x, near.cx() - cw / 2.0, near.right() - cw] {
                let x = x.clamp(14.0 * s, (sw - cw - 14.0 * s).max(14.0 * s));
                spots.push((x, near.bottom() + gap + far, far + 60.0 * s));
                spots.push((x, near.y - gap - ch - far, far + 70.0 * s));
            }
        }
    }
    let fits = |x: f32, y: f32| {
        let card = Rect::new(x, y, cw, ch);
        let r = Rect::new(x - 4.0, y - gap * 0.5, cw + 8.0, ch + gap);
        x >= 8.0 && x + cw <= sw - 8.0 && y >= 8.0 && y + ch <= bottom && !room.hud.overlaps(&r) && !near.overlaps(&card) && !room.taken.iter().any(|t| t.overlaps(&r))
    };
    // Outside the window nothing of it gets covered, which is worth a little distance.
    let out = |x: f32| win.w > 0.0 && (x >= win.right() || x + cw <= win.x);
    spots
        .into_iter()
        .map(|(x, y, c)| (x, y.max(14.0 * s).min((bottom - ch).max(14.0 * s)), c))
        .filter(|(x, y, _)| fits(*x, *y))
        .map(|(x, y, c)| (x, y, c / s + room.ink.under(&Rect::new(x, y, cw, ch)) * 900.0 - if out(x) { 40.0 } else { 0.0 }))
        .min_by(|a, b| a.2.total_cmp(&b.2))
        .map(|(x, y, _)| (x, y))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room<'a>(ink: &'a Ink, taken: &'a [Rect]) -> Room<'a> {
        Room { screen: (2560.0, 1440.0), s: 1.0, under: 108.0, hud: Rect::new(1110.0, 0.0, 340.0, 104.0), taken, ink }
    }

    /// Text in these areas, nothing anywhere else.
    fn page(text: &[Rect]) -> Ink {
        let hit = |x: usize, y: usize| text.iter().any(|t| t.has((x * CELL) as f32 + 8.0, (y * CELL) as f32 + 8.0));
        Ink::from(2560 / CELL, 1440 / CELL, hit)
    }

    #[test]
    fn notes_sit_next_to_the_comment_they_are_about() {
        // A column of comments at the right edge of a full-screen window, with a video to the left of it.
        let rows: Vec<Rect> = (0..5).map(|i| Rect::new(2090.0, 220.0 + i as f32 * 190.0, 420.0, 110.0)).collect();
        let (ink, win) = (page(&rows), Rect::new(0.0, 0.0, 2560.0, 1400.0));
        let mut taken: Vec<Rect> = vec![];
        for row in &rows {
            // Claude points at the beginning of the text.
            let near = Rect::new(row.x + 9.0, row.y + 19.0, 2.0, 2.0);
            let (x, y) = place((300.0, 88.0), near, 0, win, &room(&ink, &taken));
            let card = Rect::new(x, y, 300.0, 88.0);
            assert!(rows.iter().all(|r| !r.overlaps(&card)), "covers a comment at {x},{y}");
            assert!((card.cy() - near.cy()).abs() < 70.0 && near.x - card.right() < 60.0, "too far away at {x},{y}");
            taken.push(card);
        }
    }

    #[test]
    fn a_small_window_keeps_its_notes_close() {
        // The thing is at the left of a wide window: the free space on the right of the screen is too far off.
        let win = Rect::new(100.0, 100.0, 1900.0, 1200.0);
        let near = Rect::new(300.0, 600.0, 200.0, 40.0);
        let ink = page(&[near]);
        let (x, _) = place((300.0, 88.0), near, 0, win, &room(&ink, &[]));
        assert!(x < 600.0, "{x}");
        // And at the edge it goes outside.
        let near = Rect::new(1700.0, 600.0, 280.0, 40.0);
        let ink = page(&[near]);
        let (x, _) = place((300.0, 88.0), near, 0, win, &room(&ink, &[]));
        assert!(x >= 1980.0 && x < 2050.0, "{x}");
    }

    #[test]
    fn there_is_always_a_place() {
        let full = page(&[Rect::new(0.0, 0.0, 2560.0, 1440.0)]);
        let mut taken: Vec<Rect> = vec![];
        for i in 0..14 {
            let near = Rect::new(1200.0, 700.0, 100.0, 30.0);
            let (x, y) = place((440.0, 300.0), near, if i % 3 == 0 { 1 } else { 0 }, Rect::new(0.0, 0.0, 2560.0, 1440.0), &room(&full, &taken));
            assert!(x >= 0.0 && y >= 0.0 && x + 440.0 <= 2560.0 && y + 300.0 <= 1440.0);
            taken.push(Rect::new(x, y, 440.0, 300.0));
        }
    }
}
