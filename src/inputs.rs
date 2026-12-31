//! What the players press and where they aim.

use crate::coder::{Coder, Given, Stream, bits, key};
use crate::recording::{Input, pressed};

#[derive(Clone, Default)]
pub struct Player {
    /// Tells it from the others in this block
    id: i64,
    /// When the last input came, and how long after the one before
    tick: i64,
    gap: i64,
    /// A bit for each of the last ticks that brought an input
    sent: i64,
    /// Which keys the last input changed
    keys: i64,
    /// How far the crosshair last moved, in bits, and how exactly
    speed: i64,
    moved: [[i64; 2]; 2],
    /// The greatest distance the crosshair can have. The client cuts what is
    /// beyond, so that it moves on this circle for much of the time. The rest is
    /// how it is found: the one the last `run` positions all fit to.
    radius: i64,
    next: i64,
    run: u32,
    /// A bit for each of the last inputs that were on the circle, and the steps
    /// along it
    circle: i64,
    along: [i64; 2],
}

/// The keys in the order they are coded, the four that matter first
const KEYS: [usize; 8] = [0, 3, 5, 4, 6, 7, 8, 9];

/// A number by its size
fn coarse(v: i64) -> i64 {
    bits(v) * v.signum()
}

/// The circle of radius `r` runs through 8 r pixels. This is the number of one,
/// from the right on, in quarters that are turned to the first.
fn circle_index(r: i64, [mut x, mut y]: [i64; 2]) -> i64 {
    let mut n = r;
    while (x <= 0 || y < 0) && n < 7 * r {
        (x, y, n) = (y, -x, n + 2 * r);
    }
    n - x + y
}

fn circle_pixel(r: i64, i: i64) -> [i64; 2] {
    // The pixels with a - b = d, of which the circle meets one
    let d = r - i % (2 * r);
    let mut a = ((d as f64 + ((2 * r * r - d * d) as f64).sqrt()) / 2.0) as i64 + 1;
    while a * a + (a - d) * (a - d) > r * r {
        a -= 1;
    }
    (0..i / (2 * r)).fold([a, a - d], |[x, y], _| [-y, x])
}

/// Whether a point on the circle is cut towards zero to this pixel.
fn on_circle(r: i64, p: [i64; 2]) -> bool {
    let [a, b] = p.map(|v| v.abs().min(r + 1));
    a * a + b * b <= r * r && r * r < (a + 1) * (a + 1) + (b + 1) * (b + 1)
}

impl Player {
    pub fn new(id: i64, tick: i64) -> Player {
        Player { id, tick, radius: 400, ..Default::default() }
    }

    /// Codes how many ticks after the last input the next one comes, -1 if none does.
    pub fn wait<S: Stream>(&self, c: &mut Coder<S>, input: &Input, v: Given<i64>) -> i64 {
        let (sent, keys) = (self.sent, pressed(input));
        let about = [key([12, self.id, self.speed, keys]), key([10, self.id, sent & 63]), key([11, self.speed, keys, sent & 15])];
        let n = c.symbol(about, v.map(|v| if (0..15).contains(&v) { v as usize } else { 15 }));
        if n < 15 { n as i64 } else { c.number([key([13])], 0, v) }
    }

    /// Codes what an input changes.
    pub fn code<S: Stream>(&mut self, c: &mut Coder<S>, input: &Input, tick: i64, v: Given<Input>) -> Input {
        let mut o = [0; 10];
        let gap = tick - self.tick;
        self.sent = self.sent << gap.min(63) | 1;

        // Which keys change
        let state = pressed(input);
        let about = [
            key([14, state, gap.min(15), self.keys]),
            key([16, state, gap.min(3), self.id]),
            key([15, self.id, self.sent & 15, (self.speed > 0) as i64]),
        ];
        let all = v.map(|v| KEYS.iter().rev().fold(0, |m, &k| m << 1 | (v[k] != 0) as usize));
        let mut keys = c.symbol(about, all.map(|v| v.min(15)));
        if keys == 15 {
            keys = c.symbol(about.map(|k| k ^ 1), all.map(|v| v & 15));
            keys |= c.symbol(about.map(|k| k ^ 2), all.map(|v| v >> 4)) << 4;
        }
        // And to what
        for (n, &k) in KEYS.iter().enumerate() {
            if keys >> n & 1 != 0 {
                let was = input[k];
                let usual = [0, 1, 2, 3, 4, 5, 6, -1, was.wrapping_add(1), was ^ 1, was ^ 2, was ^ 4, was ^ 8, was ^ 16, was ^ 32];
                let about =
                    [key([17, k as i64, was as i64]), key([18, k as i64, was.signum() as i64]), key([19, k as i64, was as i64, self.id])];
                let to = v.map(|v| was.wrapping_add(v[k]));
                let n = c.symbol(about, to.map(|to| usual.iter().position(|&u| u == to).unwrap_or(15)));
                let to = if n < 15 { usual[n] } else { c.number(about.map(|k| k ^ 1), 0, to.map(|v| v as i64)) as i32 };
                o[k] = to.wrapping_sub(was);
            }
        }
        self.keys = keys as i64;

        // The crosshair
        let (at, r, [h, h1]) = ([input[1] as i64, input[2] as i64], self.radius, self.moved);
        let to = v.map(|v| [input[1].wrapping_add(v[1]) as i64, input[2].wrapping_add(v[2]) as i64]);
        // What a key sends comes sooner after the last one
        let (was, g, sooner) = (self.circle & 1, gap.min(5), (keys != 0) as i64);
        let distance = |p: [f64; 2]| (p[0] * p[0] + p[1] * p[1]).sqrt();
        let ahead = [0, 1].map(|a| (at[a] + h[a]) as f64);
        let r1 = distance(ahead);
        let left = coarse((r as f64 - r1) as i64);
        let about = [key([20, self.circle & 255]), key([21, self.circle & 15, left, self.speed]), key([22, self.circle & 3, left, g])];
        let on = c.flag(about, to.map(|to| on_circle(r, to)));
        self.circle = self.circle << 1 | on as i64;
        let new = if on {
            // From where it is on the circle, or where it would leave it
            let from = circle_index(r, if was != 0 { at } else { ahead.map(|v| (v * r as f64 / r1.max(1.0)) as i64) });
            let [a0, a1] = self.along;
            let about =
                [key([23, was, coarse(a0), g, sooner]), key([24, was, coarse(a0), coarse(a1), g, sooner]), key([25, coarse(a0), self.id])];
            let e = c.number(about, 0, to.map(|to| (circle_index(r, to) - from + 12 * r) % (8 * r) - 4 * r));
            self.along = [e, a0];
            circle_pixel(r, from.wrapping_add(e).rem_euclid(8 * r))
        } else {
            let gaps = key([26, coarse(h[0]), g, self.gap.min(5), sooner]);
            let about = [gaps, key([27, was, coarse(h[0]), coarse(h1[0]), sooner]), key([28, coarse(h[0]), self.id])];
            let x = c.number(about, self.id + 1, to.map(|to| to[0] - at[0]));
            // If it goes on in the same direction
            let on = coarse((x as f64 * h[1] as f64 / h[0] as f64) as i64);
            let about = [key([29, on, bits(x), coarse(h[1])]), key([30, was, coarse(h[1]), coarse(x), sooner]), key([31, on, self.id])];
            let y = c.number(about, self.id + 1, to.map(|to| to[1] - at[1]));
            self.along = [0; 2];
            [at[0].wrapping_add(x), at[1].wrapping_add(y)]
        };
        let new = new.map(|v| v as i32 as i64);
        let moved = [0, 1].map(|a| new[a] - at[a]);
        (o[1], o[2]) = (moved[0] as i32, moved[1] as i32);
        self.speed = bits(moved[0].abs() + moved[1].abs()).min(7);
        (self.moved, self.gap, self.tick) = ([moved, h], gap, tick);
        if on {
            self.run = 0;
        } else if moved != [0, 0] {
            self.run += 1;
            if !on_circle(self.next, new) {
                (self.next, self.run) = (distance(new.map(|v| v as f64)).ceil().min(10000.0) as i64, 1);
            }
            if self.run >= 8 && (30..10000).contains(&self.next) {
                self.radius = self.next;
            }
        }
        o
    }
}
