//! Keys, buttons and mouse movements that overlap in time, the way a game is played.
use crate::input::{hold_hands, nudge, set_button, set_key, warp, Btn};
use std::time::{Duration, Instant};

/// How to press buttons and keys. Desktop programs are told about every click; games only look at the mouse and
/// keyboard once per picture, so there a press has to last, and the pointer has to be there well before it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Feel {
    Desk,
    Game,
}

/// One thing in a timed performance: from one moment to another, in milliseconds.
#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    pub what: What,
    pub from: u64,
    pub to: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum What {
    Key(String),
    Button(Btn),
    /// Move the pointer to this spot.
    To(f32, f32),
    /// Push the mouse this far, the way a camera is turned.
    Turn(f32, f32),
}

/// Play keys, buttons and mouse movements that overlap in time. Everything is let go at the end, whatever happens.
/// `cut` ends it early. Says how far it came, in milliseconds.
pub fn perform(notes: &[Note], mut cut: impl FnMut() -> bool) -> Result<u64, String> {
    let mut state = vec![0u8; notes.len()];
    let mut turned = vec![(0f32, 0f32); notes.len()];
    let end = notes.iter().map(|n| n.to).max().unwrap_or(0);
    let press = |w: &What, down: bool| -> Result<(), String> {
        match w {
            What::Key(k) => set_key(k, down),
            What::Button(b) => set_button(*b, down),
            _ => Ok(()),
        }
    };
    hold_hands(true);
    std::thread::sleep(Duration::from_millis(6));
    let t = Instant::now();
    let mut out = Ok(());
    let mut now = 0;
    while now < end && out.is_ok() && !cut() {
        std::thread::sleep(Duration::from_millis(2));
        now = t.elapsed().as_millis() as u64;
        for (i, n) in notes.iter().enumerate() {
            if let (What::Turn(x, y), true) = (&n.what, now >= n.from && state[i] < 2) {
                let k = ((now - n.from) as f32 / (n.to - n.from).max(1) as f32).min(1.0);
                let (dx, dy) = ((x * k - turned[i].0).round(), (y * k - turned[i].1).round());
                if dx != 0.0 || dy != 0.0 {
                    turned[i] = (turned[i].0 + dx, turned[i].1 + dy);
                    nudge(dx as i32, dy as i32);
                }
            }
            if state[i] == 0 && now >= n.from {
                state[i] = 1;
                if let What::To(x, y) = n.what {
                    warp(x, y);
                }
                out = press(&n.what, true);
            }
            if state[i] == 1 && now >= n.to {
                state[i] = 2;
                out = out.and(press(&n.what, false));
            }
            if out.is_err() {
                break;
            }
        }
    }
    for (n, _) in notes.iter().zip(&state).filter(|(_, s)| **s == 1) {
        out = out.and(press(&n.what, false));
    }
    hold_hands(false);
    out.map(|_| now.min(end))
}
