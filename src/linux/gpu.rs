//! On Linux there is no GPU device to share: the overlay is drawn by Cairo. This only knows the screen.
use crate::util::*;
use crate::x::x;

pub struct Gpu {
    pub w: u32,
    pub h: u32,
}

impl Gpu {
    pub fn new() -> Res<Self> {
        let x = x();
        Ok(Self { w: x.w as u32, h: x.h as u32 })
    }
}
