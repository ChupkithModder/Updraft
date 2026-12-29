//! The overlay's visuals: overlay.hlsl worked out on the processor, pixel by pixel.
//! Colours are premultiplied; an additive glow is colour with little or no alpha.

type V3 = [f32; 3];
type V4 = [f32; 4];

fn len(x: f32, y: f32) -> f32 {
    (x * x + y * y).sqrt()
}
fn sat(x: f32) -> f32 {
    x.clamp(0.0, 1.0)
}
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}
fn mix(a: V3, b: V3, t: f32) -> V3 {
    [lerp(a[0], b[0], t), lerp(a[1], b[1], t), lerp(a[2], b[2], t)]
}
fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let t = sat((x - a) / (b - a));
    t * t * (3.0 - 2.0 * t)
}
fn rr(px: f32, py: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let (qx, qy) = (px.abs() - hx + r, py.abs() - hy + r);
    len(qx.max(0.0), qy.max(0.0)) + qx.max(qy).min(0.0) - r
}
fn over(o: &mut V4, s: V4) {
    let k = 1.0 - s[3];
    (0..4).for_each(|i| o[i] = s[i] + o[i] * k);
}
fn pm(c: V3, a: f32) -> V4 {
    [c[0] * a, c[1] * a, c[2] * a, a]
}
fn cov(d: f32) -> f32 {
    sat(0.5 - d)
}
fn smin(x: f32, y: f32, k: f32) -> f32 {
    let h = sat(0.5 + 0.5 * (y - x) / k);
    lerp(y, x, h) - k * h * (1.0 - h)
}
fn hash(x: f32, y: f32) -> f32 {
    let v = (x * 12.9898 + y * 78.233).sin() * 43758.547;
    v - v.floor()
}

/// Fill a premultiplied BGRA buffer from a function of pixel centres.
fn shade(buf: &mut [u8], w: usize, h: usize, stride: usize, f: impl Fn(f32, f32) -> V4) {
    for y in 0..h {
        for (x, out) in buf[y * stride..y * stride + w * 4].chunks_exact_mut(4).enumerate() {
            let c = f(x as f32 + 0.5, y as f32 + 0.5);
            let a = sat(c[3]);
            // Cairo cannot hold more colour than alpha, so a pure glow gets the alpha it needs.
            let b = |v: f32| (sat(v) * 255.0 + 0.5) as u8;
            let (r, g, bl) = (b(c[0]), b(c[1]), b(c[2]));
            out.copy_from_slice(&[bl, g, r, b(a).max(r).max(g).max(bl)]);
        }
    }
}

const LOGO: &[u8] = include_bytes!("../../assets/logo.r16");

fn logo(ux: f32, uy: f32) -> f32 {
    // The stored field ends at 2 units. Past that, keep counting distance.
    let (kx, ky) = (ux.clamp(-1.95, 1.95), uy.clamp(-1.95, 1.95));
    let at = |x: i32, y: i32| {
        let i = (y.clamp(0, 511) * 512 + x.clamp(0, 511)) as usize * 2;
        u16::from_le_bytes([LOGO[i], LOGO[i + 1]]) as f32 / 65535.0
    };
    let (tx, ty) = ((kx * 0.25 + 0.5) * 512.0 - 0.5, (ky * 0.25 + 0.5) * 512.0 - 0.5);
    let (x, y) = (tx.floor() as i32, ty.floor() as i32);
    let (fx, fy) = (tx - x as f32, ty - y as f32);
    let v = lerp(lerp(at(x, y), at(x + 1, y), fx), lerp(at(x, y + 1), at(x + 1, y + 1), fx), fy);
    v * 4.0 - 2.0 + len(ux - kx, uy - ky)
}

pub struct HudIn {
    pub s: f32,
    pub time: f32,
    /// centre and half size of the pill
    pub pill: [f32; 4],
    /// centre, radius and rotation of the spark
    pub spark: [f32; 4],
    pub alpha: f32,
    pub glow: f32,
    pub activity: f32,
    pub level: f32,
    /// How much of a typing bar the pill is.
    pub bar: f32,
    pub radius: f32,
}

pub fn hud(buf: &mut [u8], w: usize, h: usize, stride: usize, c: &HudIn) {
    let s = c.s;
    let [ax, ay, aw, ah] = c.pill;
    let [bx, by, br, rot] = c.spark;
    let (ca, sa) = (rot.cos(), rot.sin());
    shade(buf, w, h, stride, |px, py| {
        let mut o = [0.0f32; 4];
        let (qx, qy) = (px - bx, py - by);
        let near_pill = (px - ax).abs() < aw + 34.0 * s && (py - ay).abs() < ah + 38.0 * s;
        let near_spark = qx.abs() < br * 2.3 && qy.abs() < br * 2.3;
        if !near_pill && !near_spark {
            return o;
        }
        let near = (-(qx * qx + qy * qy) / (br * br * 2.3)).exp();
        if near_pill {
            let dist = |x: f32, y: f32| rr(x - ax, y - ay, aw, ah, c.radius);
            let dp = dist(px, py);
            let ds = dist(px, py - 4.0 * s);
            let shadow = 0.20 * (-(ds.max(0.0) / (11.0 * s)).powf(1.2)).exp() + 0.12 * (-ds.max(0.0) / (2.5 * s)).exp();
            over(&mut o, pm(mix([0.22, 0.08, 0.03], [0.04, 0.03, 0.03], c.bar), shadow * lerp(1.0, 0.55, c.bar) * (1.0 - cov(dp))));
            if dp < 1.0 {
                let ny = dist(px, py + 0.5) - dist(px, py - 0.5);
                let nx = dist(px + 0.5, py) - dist(px - 0.5, py);
                let ny = ny / len(nx, ny).max(1e-5);
                let mut body = mix([1.0, 0.965, 0.935], [1.0, 0.993, 0.986], c.bar);
                body = mix(body, [1.0, 0.70, 0.48], near * lerp(0.62, 0.12, c.bar));
                let (up, down) = (sat(-ny), sat(ny));
                let rim = (-(dp + 0.9 * s).abs() / (0.75 * s)).exp();
                body.iter_mut().for_each(|v| *v = sat(*v + rim * (0.42 * up + 0.16 * down + 0.10)));
                over(&mut o, pm(body, cov(dp) * lerp(0.94, 0.98, c.bar)));
            }
        }
        if near_spark {
            let lvl = c.level;
            let (ux, uy) = ((ca * qx + sa * qy) / br, (-sa * qx + ca * qy) / br);
            let l = logo(ux, uy);
            let wave = 0.5 + 0.5 * (uy.atan2(ux) * 2.0 - c.time * 5.0).sin();
            let puff = 0.165 + 0.03 * lvl + 0.012 * c.activity * wave;
            let d = smin(l - puff, len(ux, uy) - 0.70 - 0.05 * lvl, 0.20);
            let outside = d.max(0.0);
            let mut halo = 0.62 * (-outside * 7.5).exp() + 0.36 * (-outside * 2.7).exp();
            halo *= smoothstep(1.55, 0.2, outside) * smoothstep(2.25, 1.25, len(ux, uy)) * c.glow;
            let k = 1.0 - cov(d * br);
            let g = [halo * k, 0.40 * halo * k, 0.13 * halo * k, halo * 0.55 * k];
            let ga = g[3];
            (0..4).for_each(|i| o[i] = o[i] * (1.0 - ga) + g[i]);
            let (ox, oy) = (ux - sa * 0.10, uy - ca * 0.10);
            let dsh = smin(logo(ux - sa * 0.10, uy - ca * 0.10) - puff, len(ox, oy) - 0.70, 0.20);
            over(&mut o, pm([0.35, 0.10, 0.02], 0.26 * (-dsh.max(0.0) * 9.0).exp() * k));
            if d * br < 1.0 {
                // pale glass shell, saturated ember inside
                let v = sat(qy / br * 0.5 + 0.5);
                let (kx, ky) = (qx / br, qy / br);
                let shell = mix([1.0, 0.925, 0.855], [1.0, 0.80, 0.665], v);
                let mut ember = mix([1.0, 0.600, 0.245], [0.925, 0.285, 0.055], smoothstep(0.08, 0.90, v));
                ember = mix(ember, [1.0, 0.735, 0.36], 0.75 * (-((kx + 0.16).powi(2) + (ky + 0.34).powi(2)) * 5.5).exp());
                let bleed = (-l.max(0.0) * 10.5).exp();
                let mut col = mix(shell, ember, sat(bleed * 0.86));
                let shine = 0.20 * (-(kx * kx + ky * ky) * 7.0).exp();
                let tone = [1.0, 0.72, 0.38];
                let tint = [1.0, 0.85, 0.6];
                let mark: V3 = std::array::from_fn(|i| ember[i] * lerp(1.0, 0.90, v) + c.activity * 0.16 * wave * tone[i] + lvl * 0.12 + shine * tint[i]);
                col = mix(col, mark, cov(l * br));
                let hair = (-(d * br + 0.85 * s).abs() / (0.6 * s)).exp();
                col = mix(col, [1.0, 0.985, 0.965], hair * lerp(0.95, 0.45, v));
                col.iter_mut().for_each(|x| *x = sat(*x));
                over(&mut o, pm(col, cov(d * br) * lerp(0.94, 1.0, bleed)));
            }
        }
        let n = (hash(px, py) - 0.5) / 255.0 * o[3];
        std::array::from_fn(|i| sat(o[i] + n) * c.alpha)
    });
}

fn arrow(px: f32, py: f32) -> f32 {
    const V: [(f32, f32); 4] = [(0.0, 0.0), (2.11, 0.74), (1.11, 1.18), (0.68, 2.22)];
    let mut dist = (px - V[0].0).powi(2) + (py - V[0].1).powi(2);
    let mut sg = 1.0;
    let mut j = 3;
    for k in 0..4 {
        let (ex, ey) = (V[j].0 - V[k].0, V[j].1 - V[k].1);
        let (wx, wy) = (px - V[k].0, py - V[k].1);
        let t = sat((wx * ex + wy * ey) / (ex * ex + ey * ey));
        dist = dist.min((wx - ex * t).powi(2) + (wy - ey * t).powi(2));
        let c = [py >= V[k].1, py < V[j].1, ex * wy > ey * wx];
        if c.iter().all(|x| *x) || c.iter().all(|x| !*x) {
            sg = -sg;
        }
        j = k;
    }
    sg * dist.sqrt()
}

pub struct CursorIn {
    pub s: f32,
    pub tip: (f32, f32),
    pub unit: f32,
    pub lean: f32,
    pub glow: f32,
    pub press: f32,
    pub ring: f32,
    pub alpha: f32,
    pub body: V3,
    pub halo: f32,
    pub edge: V3,
    pub width: f32,
}

pub fn cursor(buf: &mut [u8], w: usize, h: usize, stride: usize, c: &CursorIn) {
    let s = c.s;
    let unit = c.unit * (1.0 - 0.10 * c.press);
    let (cl, sl) = (c.lean.cos(), c.lean.sin());
    let rim = c.width * s;
    shade(buf, w, h, stride, |px, py| {
        let mut o = [0.0f32; 4];
        let (wx, wy) = (px - c.tip.0, py - c.tip.1);
        if wx.abs() > 26.0 * s || wy.abs() > 26.0 * s {
            return o;
        }
        let d_at = |x: f32, y: f32| (arrow((cl * x + sl * y) / unit - 0.44, (-sl * x + cl * y) / unit - 0.44) - 0.62) * unit;
        let d = d_at(wx, wy);
        let od = (d - rim).max(0.0);
        let halo = c.halo * (-od * od / (2.0 * (4.4 * s).powi(2))).exp() * c.glow;
        over(&mut o, [halo, 0.45 * halo, 0.17 * halo, halo * 0.7]);
        if c.ring > 0.0 && c.ring < 1.0 {
            let r = lerp(2.0, 9.5, 1.0 - (1.0 - c.ring).powi(3)) * s;
            let dr = (len(wx, wy) - r).abs() - 0.75 * s;
            over(&mut o, pm([1.0, 0.96, 0.92], cov(dr) * (1.0 - c.ring).powf(1.3)));
        }
        let sh = d_at(wx, wy - 1.1 * s) - rim;
        over(&mut o, pm([0.10, 0.04, 0.02], 0.26 * (-sh.max(0.0) / (1.7 * s)).exp() * (1.0 - cov(d - rim))));
        over(&mut o, pm(c.edge, cov(d - rim)));
        over(&mut o, pm(c.body, cov(d)));
        std::array::from_fn(|i| sat(o[i]) * c.alpha)
    });
}

/// `card` is centre and half size; `close` is how visible the X is and where it sits.
pub fn note(buf: &mut [u8], w: usize, h: usize, stride: usize, s: f32, card: [f32; 4], alpha: f32, close: (f32, f32, f32), tint: V3, radius: f32) {
    let [ax, ay, aw, ah] = card;
    shade(buf, w, h, stride, |px, py| {
        let dist = |dy: f32| rr(px - ax, py - ay - dy, aw, ah, radius);
        let d = dist(0.0);
        let (d1, d2) = (dist(5.0 * s).max(0.0), dist(s).max(0.0));
        let sh = 0.17 * (-(d1 / (13.0 * s)).powf(1.35)).exp() + 0.13 * (-d2 / (2.0 * s)).exp();
        let mut o = pm([0.05, 0.03, 0.02], sh * (1.0 - cov(d)));
        let lift = 0.02 * (-(d + s).abs() / s).exp();
        over(&mut o, pm(std::array::from_fn(|i| sat(tint[i] + lift)), cov(d) * 0.965));
        let (x, cx, cy) = close;
        if x > 0.001 {
            let (qx, qy) = (px - cx, py - cy);
            let dc = len(qx, qy) - 8.5 * s;
            over(&mut o, pm([0.0; 3], 0.20 * (-dc.max(0.0) / (2.5 * s)).exp() * (1.0 - cov(dc)) * x));
            over(&mut o, pm([0.985, 0.98, 0.975], cov(dc) * x));
            let (kx, ky) = (((qx + qy) * 0.7071).abs(), ((qx - qy) * 0.7071).abs());
            let cross = (kx - 3.6 * s).max(ky - 0.75 * s).min((ky - 3.6 * s).max(kx - 0.75 * s));
            over(&mut o, pm([0.22, 0.19, 0.18], cov(cross) * x));
        }
        std::array::from_fn(|i| o[i] * alpha)
    });
}

/// A marker loop drawn around something. `e` is centre and radii.
pub fn ring(buf: &mut [u8], w: usize, h: usize, stride: usize, s: f32, e: [f32; 4], drawn: f32, alpha: f32, seed: f32) {
    let [ax, ay, rx, ry] = e;
    shade(buf, w, h, stride, |px, py| {
        let (x, y) = (px - ax, py - ay);
        // Most of the surface is nowhere near the stroke.
        let off = (len(x / rx, y / ry) - 1.0).abs() * rx.min(ry);
        if off > 40.0 * s {
            return [0.0; 4];
        }
        let (start, turn) = (-2.2f32, std::f32::consts::TAU * 1.09);
        let th = ((y / ry).atan2(x / rx) - start).rem_euclid(std::f32::consts::TAU);
        let mut best = 1e5f32;
        for k in 0..2 {
            let t = th + k as f32 * std::f32::consts::TAU;
            let f = t / turn;
            if f > drawn {
                continue;
            }
            let wob = 1.0 + 0.030 * (t + seed).sin() + 0.018 * (t * 2.0 + seed * 2.3).sin() - 0.055 * (f - 0.5);
            let (qx, qy) = (x / (rx * wob), y / (ry * wob));
            let l = len(qx, qy);
            let gr = len(qx / l.max(1e-4) / (rx * wob), qy / l.max(1e-4) / (ry * wob));
            let dist = (l - 1.0).abs() / gr.max(1e-5);
            let thick = (1.75 + 0.55 * (t * 1.3 + seed).sin()) * s * smoothstep(0.0, 0.03, f) * lerp(0.55, 1.0, smoothstep(1.0, 0.86, f));
            best = best.min(dist - thick);
        }
        let halo = (-best.max(0.0) / (5.5 * s)).exp() * 0.50;
        let mut o = [halo, 0.42 * halo, 0.14 * halo, halo * 0.45];
        over(&mut o, pm([1.0, 0.97, 0.94], cov(best - 1.1 * s) * 0.92));
        over(&mut o, pm([0.925, 0.36, 0.13], cov(best)));
        std::array::from_fn(|i| sat(o[i]) * alpha)
    });
}
