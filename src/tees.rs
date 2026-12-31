//! Where the tees go next, by the physics of the server (CCharacter and
//! CCharacterCore) as far as the recording tells what it needs. A wrong guess costs
//! a few bits, never the recording: what is stored is where the tees really went.
//! The numbers are the game's (tuning.h), in pixels and ticks.

use crate::coder::{Coder, Given, Stream, key};
use crate::map::{ENDLESS, FREEZE, LIMITED, Map, NOHOOK, Tile, UNFREEZE, len, round};
use crate::recording::{Chunk, INPUT, Input, MOVE, NEW, OLD, SKIP, Slot, pressed};

fn minus(a: [i32; 2], b: [i32; 2]) -> [i32; 2] {
    [a[0].wrapping_sub(b[0]), a[1].wrapping_sub(b[1])]
}

fn plus(a: [i32; 2], b: [i32; 2]) -> [i32; 2] {
    [a[0].wrapping_add(b[0]), a[1].wrapping_add(b[1])]
}

fn distance(a: [i32; 2], b: [i32; 2]) -> u32 {
    a[0].abs_diff(b[0]).max(a[1].abs_diff(b[1]))
}

/// The direction from b to a, and how far that is
fn apart(a: [i32; 2], b: [i32; 2]) -> ([f32; 2], f32) {
    let e = minus(a, b).map(|v| v as f32);
    let l = len(e);
    (if l > 0.0 { e.map(|e| e / l) } else { e }, l)
}

/// Where someone aims, as far away as `l`
fn aim(input: &Input, l: f32) -> [f32; 2] {
    let aim = [input[1] as f32, input[2] as f32];
    aim.map(|v| v / len(aim).max(1e-6) * l)
}

/// The server rounds a speed to 1/256 after every tick.
fn quantize(v: f32) -> f32 {
    round(v * 256.0) as f32 / 256.0
}

/// SaturatedAdd: up to `max`, but what is faster already stays as fast.
fn push(max: f32, v: f32, by: f32) -> f32 {
    if by < 0.0 { (v + by).max(-max).min(v) } else { (v + by).min(max).max(v) }
}

// These every machine rounds the same way, unlike those of its library.

/// e^x
fn exp(x: f64) -> f64 {
    let y = x / 4096.0;
    (0..12).fold(1.0 + y * (1.0 + y * (0.5 + y / 6.0)), |e, _| e * e)
}

/// The cosine and the sine
fn direction(x: f32) -> [f32; 2] {
    let y = x as f64 / 4096.0;
    (0..12).fold([1.0 - y * y / 2.0, y - y * y * y / 6.0], |[c, s], _| [c * c - s * s, 2.0 * c * s]).map(|v| v as f32)
}

/// The least, the likely and the greatest speed: a move only shows the speed up
/// to half a pixel.
type Speed = [f32; 3];

fn each(v: &mut [Speed; 2], f: impl Fn(f32, usize) -> f32) {
    for a in 0..2 {
        v[a] = v[a].map(|v| f(v, a));
    }
}

/// What a tile does to the speed: HandleSkippableTiles of CCharacter
fn speedup(v: &mut [Speed; 2], [_, _, force, max, kind, low, high, _]: Tile) {
    let dir = direction(i16::from_le_bytes([low, high]) as f32 * (std::f32::consts::PI / 180.0));
    let (old, force) = (kind == 28, force as f32);
    if old && force == 255.0 && max > 0 {
        *v = dir.map(|d| [d * (max / 5) as f32; 3]);
        return;
    }
    // The old kind mirrors what goes to the left
    let up = if old && (dir[0] < 0.0) != (v[0][1] < 0.0) { -dir[1] } else { dir[1] };
    // 0 is as fast as a tee can go, or for the old kind no matter how fast
    let fast = if max == 0 { 118.8 } else { max.max(old as u8 * 5) as f32 / 5.0 };
    let left = fast - (dir[0] * v[0][1] + up * v[1][1]);
    let by = match (old, max) {
        (true, 0) => force,
        (true, _) if left.abs() >= force + 1.0 => force * left.signum(),
        (true, _) => left,
        _ => left.min(force),
    };
    each(v, |v, a| v + dir[a] * by);
}

// The states of a hook. 0 is none, and -1 is back while the key is still held.
const FLYING: i32 = 1;
const GRABBED: i32 = 2;

#[derive(Clone, Copy, Default)]
struct Hook {
    state: i32,
    at: [f32; 2],
    dir: [f32; 2],
    /// The tee it holds, and for how many ticks
    tee: Option<usize>,
    ticks: i32,
}

/// What a tick may or may not have been like for a tee.
#[derive(Clone, Copy, Default)]
struct Way {
    frozen: bool,
    ground: bool,
    /// 1 from the ground, 2 in the air
    jump: i32,
    /// Other tees touch and hook it
    others: bool,
    /// The hammer of another
    hit: bool,
    /// Who hooks it ticks before it and not after it, or the other way round
    swapped: bool,
}

/// Where such a tick leads: the move, the speed after it, which walls or tees stop
/// it, and how much of the speed counts.
#[derive(Clone, Copy, Default)]
struct Step {
    d: [i32; 2],
    v: [Speed; 2],
    stopped: [bool; 2],
    /// By another tee, which leaves the speed as it is
    halted: bool,
    ramp: [f32; 2],
    /// How near the next pixel is, 4 at most, below 0 if that is to the left or up,
    /// and 0 if it is out of reach
    near: [i32; 2],
}

#[derive(Clone, Default)]
struct Tee {
    /// Only those of one team touch
    team: i32,
    /// Where it was when the tick began, that is what the others see of it
    from: [i32; 2],
    v: [Speed; 2],
    jump_held: bool,
    air_jumped: bool,
    freeze: i32,
    /// It is not as the tiles say
    wrong: bool,
    endless: bool,
    hook: Hook,
    /// What the hooks of others do to it, and whose
    pulls: Vec<([f32; 2], usize)>,
    /// The last fire input, and whether it is a new shot
    fire: i32,
    fires: bool,
    /// What the hammer of another would do to it, and how much speaks for one
    hit: [f32; 2],
    hits: i64,
    /// The server lets those tick first that spawned last
    born: i64,
    /// Which way the last ticks took, four bits each, and where the last one led
    taken: u32,
    last: [i32; 2],
    /// How far the next tee is
    nearest: u32,
    /// Nothing about it changed since the last tick, in which it stood
    idle: bool,
    /// Whether it is coded where it goes in this tick, and what is most likely
    done: bool,
    way: Way,
    step: Step,
}

impl Tee {
    fn frozen(&self) -> bool {
        (self.freeze > 0) != self.wrong
    }

    /// `Way::jump` for such a tick
    fn jump(&self, input: &Input, frozen: bool, ground: bool) -> i32 {
        if frozen || input[3] == 0 || self.jump_held || !ground && self.air_jumped { 0 } else { 2 - ground as i32 }
    }

    /// The tile it came to in the last tick, which counts from the next one on
    fn thaw(&mut self, map: &Map) {
        self.wrong &= self.freeze != 1;
        self.freeze = (self.freeze - 1).max(0);
        let before = self.freeze;
        for t in &map.tile(self.from)[..2] {
            match *t {
                // Only once a second
                FREEZE if self.freeze < 99 => self.freeze = 149,
                UNFREEZE => self.freeze = 0,
                ENDLESS => self.endless = true,
                LIMITED => self.endless = false,
                _ => {}
            }
        }
        self.wrong &= before == self.freeze;
    }

    /// Takes over what the tick did to the tee. `known` if it went the way it has.
    fn settle(&mut self, map: &Map, input: &Input, d: [i32; 2], known: bool) {
        let (way, s, before) = (self.way, self.step, self.v);
        self.v = s.v;
        for (a, &d) in d.iter().enumerate() {
            let least = ((d as f32 - 0.5) / s.ramp[a] * 256.0).ceil() / 256.0;
            let most = ((d as f32 + 0.5) / s.ramp[a] * 256.0).floor() / 256.0;
            if known && s.halted {
                self.v[a] = s.v[a].map(quantize);
            } else if known && !s.stopped[a] {
                // Of the speeds that were possible those that lead there
                let [lo, mid, hi] = s.v[a].map(quantize);
                let (lo, hi) = (lo.max(least), hi.min(most));
                self.v[a] = [lo, mid.max(lo).min(hi), hi];
            } else if !known && d != s.d[a] {
                self.v[a] = [least, d as f32 / s.ramp[a], most];
            }
        }
        if way.jump != 0 {
            self.jump_held = true;
            self.air_jumped |= way.jump == 2;
        }
        self.jump_held &= input[3] != 0 && !way.frozen;
        self.air_jumped &= !way.ground;
        self.done = true;
        // Then the next tick will be the same, unless an input or another tee comes,
        // or a freeze ends
        self.idle = known && d == [0, 0] && [input[0], input[3], input[5]] == [0; 3] && self.v == before && way.ground;
        self.idle &= self.hook.state <= 0 && (self.freeze == 0 || self.freeze >= 98 && map.tile(self.from)[..2].contains(&FREEZE));
    }
}

#[derive(Default)]
pub struct Tees {
    tees: Vec<Tee>,
    pub alive: Vec<usize>,
    /// The same, in the order in which the server lets them tick
    order: Vec<usize>,
    births: i64,
    /// The last places tees suddenly were at
    places: Vec<[i32; 2]>,
    /// Whether one of those that stood still moves in this tick
    stirs: Option<bool>,
}

impl Tees {
    pub fn new() -> Tees {
        Tees { tees: vec![Tee::default(); 256], ..Default::default() }
    }

    pub fn add(&mut self, i: usize, slot: &Slot) {
        self.remove(i);
        self.alive.push(i);
        self.alive.sort();
        self.order.insert(0, i);
        self.births += 1;
        self.tees[i] = Tee { team: slot.team, from: slot.pos, born: self.births, done: true, ..Default::default() };
    }

    pub fn remove(&mut self, i: usize) {
        self.alive.retain(|&j| j != i);
        self.order.retain(|&j| j != i);
    }

    /// The input or the team changed, or the tee is somewhere else for a reason not
    /// known.
    pub fn changed(&mut self, i: usize, slot: &Slot) {
        let t = &mut self.tees[i];
        (t.idle, t.team) = (false, slot.team);
        t.done |= t.from != slot.pos;
    }

    /// The first tee that is about to move.
    pub fn first_mover(&self) -> Option<usize> {
        self.alive.iter().copied().find(|&i| !self.tees[i].done && self.tees[i].step.d != [0, 0])
    }

    /// Where the tee goes if the tick is like this.
    fn step(&self, map: &Map, i: usize, input: &Input, way: Way) -> Step {
        self.go(map, i, self.tees[i].from, self.speed(map, i, input, way), way.others)
    }

    /// The speed after CCharacterCore::Tick and what the tiles do then
    fn speed(&self, map: &Map, i: usize, input: &Input, way: Way) -> [Speed; 2] {
        let q = &self.tees[i];
        let dir = if way.frozen { 0 } else { input[0].signum() };
        let (max, accel, friction) = if way.ground { (10.0, 2.0, 0.5) } else { (5.0, 1.5, 0.95) };
        let mut v = q.v;
        if way.hit {
            each(&mut v, |v, a| v + q.hit[a]);
        }
        let pull = |v: &mut [Speed; 2], before: bool| {
            for (p, j) in &q.pulls {
                if way.others && (self.tees[*j].born > q.born) == before {
                    each(v, |v, a| push(15.0, v, p[a]));
                }
            }
        };
        pull(&mut v, !way.swapped);
        v[1] = match way.jump {
            1 => [-13.2; 3],
            2 => [-12.0; 3],
            _ => v[1].map(|v| v + 0.5),
        };
        v[0] = v[0].map(|v| if dir == 0 { v * friction } else { push(max, v, accel * dir as f32) });
        if q.hook.state == GRABBED && q.hook.tee.is_none() {
            let e = [0, 1].map(|a| q.hook.at[a] - q.from[a] as f32);
            let l = len(e);
            if l > 46.0 {
                let mut h = e.map(|e| e / l * 3.0);
                h[1] *= if h[1] > 0.0 { 0.3 } else { 1.0 };
                h[0] *= if h[0] * dir as f32 > 0.0 { 0.95 } else { 0.75 };
                let new = len([v[0][1] + h[0], v[1][1] + h[1]]);
                if new < 15.0 || new < len([v[0][1], v[1][1]]) {
                    each(&mut v, |v, a| v + h[a]);
                }
            }
        }
        let others: &[usize] = match way.others {
            false => &[],
            true if q.nearest < 35 => &self.alive[..],
            true => q.hook.tee.as_slice(),
        };
        for &j in others {
            let (n, l) = apart(q.from, self.tees[j].from);
            if j != i && q.team == self.tees[j].team && l > 0.0 && l < 35.0 {
                let speed = len([v[0][1], v[1][1]]);
                let towards = if speed > 0.0001 { 1.0 - ((v[0][1] * n[0] + v[1][1] * n[1]) / speed + 1.0) / 2.0 } else { 0.5 };
                let f = (40.6 - l) * towards * 0.75;
                each(&mut v, |v, a| (v + n[a] * f) * 0.85);
            }
            if q.hook.tee == Some(j) && l > 42.0 {
                each(&mut v, |v, a| push(15.0, v, -3.0 * (l / 380.0) * 0.25 * n[a]));
            }
        }
        let (tile, stops) = if map.away(q.from)[1] < 2 { (map.tile(q.from), map.stops(q.from)) } else { Default::default() };
        if tile[2] > 0 {
            speedup(&mut v, tile);
        }
        pull(&mut v, way.swapped);
        each(&mut v, |v, a| if v > 0.0 && stops >> a & 1 != 0 || v < 0.0 && stops >> a & 4 != 0 { 0.0 } else { v });
        v
    }

    /// Where that speed leads: CCharacterCore::Move
    fn go(&self, map: &Map, i: usize, from: [i32; 2], v: [Speed; 2], others: bool) -> Step {
        // Above 11 pixels a tick only a part of the speed counts sideways:
        // 1.4^-((speed * 50 - 550) / 2000)
        let speed = len([v[0][1], v[1][1]]) * 50.0;
        let ramp = if speed < 550.0 { 1.0 } else { exp((550.0 - speed.min(1e4) as f64) * 0.000_168_236_118_310_606_4) as f32 };
        let (mut pos, stopped) = map.move_box(from, [v[0][1] * ramp, v[1][1]]);
        let halted = others && self.halt(i, &mut pos);
        let mut s = Step { v, stopped, halted, ramp: [ramp, 1.0], ..Default::default() };
        s.d = minus(pos.map(round), from);
        for (a, stopped) in stopped.into_iter().enumerate() {
            if stopped {
                s.v[a] = [0.0; 3];
            }
            if stopped || halted {
                continue;
            }
            let [lo, _, hi] = s.v[a].map(|v| v * s.ramp[a]);
            let (below, above) = (s.d[a] as f32 - 0.5 - lo, hi - s.d[a] as f32 - 0.5);
            if round(lo) < s.d[a] || round(hi) > s.d[a] {
                let near = 1 + ((above.max(below) / (hi - lo + 1e-6) * 8.0) as i32).clamp(0, 3);
                s.near[a] = if above > below { near } else { -near };
            }
        }
        s
    }

    /// The way ends where another tee is in it.
    fn halt(&self, i: usize, to: &mut [f32; 2]) -> bool {
        let q = &self.tees[i];
        let from = q.from.map(|v| v as f32);
        let far = len([to[0] - from[0], to[1] - from[1]]);
        if far == 0.0 || q.nearest as f32 > 100.0 + far || far > 200.0 {
            return false;
        }
        let on = |n: i32| [0, 1].map(|a| from[a] + (to[a] - from[a]) * (n as f32 / far));
        let all = (far + 1.0) as i32;
        let mut end = all;
        for &j in self.alive.iter().filter(|&&j| j != i && self.tees[j].team == q.team) {
            let t = &self.tees[j];
            // Who spawned later has already moved
            let p = if t.born < q.born { t.from } else { plus(t.from, t.step.d) }.map(|v| v as f32);
            let near = |at: [f32; 2]| len([at[0] - p[0], at[1] - p[1]]);
            let l = near(from);
            if l < 28.0 {
                // They only get apart
                let apart = near(*to) > l;
                *to = if apart { *to } else { from };
                return !apart;
            }
            if l < 28.0 + far {
                end = (1..end).find(|&n| near(on(n)) < 28.0).unwrap_or(end);
            }
        }
        if end < all {
            *to = on(end - 1);
        }
        end < all
    }

    /// The next tick begins: who has not moved in the last one stood still.
    pub fn begin(&mut self, map: &Map, slots: &[Slot]) {
        self.stirs = None;
        for &i in &self.alive {
            let (t, input) = (&mut self.tees[i], &slots[i].input);
            if !t.done {
                t.settle(map, input, [0, 0], t.step.d == [0, 0]);
            }
            (t.from, t.done) = (slots[i].pos, false);
            (t.fires, t.fire) = (input[4] & 1 != 0 && input[4] != t.fire, input[4]);
            t.pulls.clear();
        }
        for n in 0..self.alive.len() {
            let i = self.alive[n];
            if !self.tees[i].idle {
                self.look(i, slots);
                self.hook(map, i, &slots[i].input);
            }
        }
        for &i in &self.alive {
            // A tee that moves may push one that stands
            if self.tees[i].nearest < 35 && !self.tees[i].idle {
                for &j in &self.alive {
                    if self.tees[j].idle && distance(self.tees[i].from, self.tees[j].from) < 35 {
                        (self.tees[j].idle, self.tees[j].nearest) = (false, 0);
                    }
                }
            }
        }
        for &i in &self.order {
            let q = &mut self.tees[i];
            q.idle &= q.pulls.is_empty();
            if !q.idle {
                let (frozen, ground) = (q.frozen(), map.ground(q.from));
                q.way = Way { frozen, ground, jump: q.jump(&slots[i].input, frozen, ground), others: true, ..Default::default() };
                q.thaw(map);
                self.tees[i].step = self.step(map, i, &slots[i].input, self.tees[i].way);
            }
        }
    }

    /// How near the others are to a tee, and what a hammer of theirs would do.
    fn look(&mut self, i: usize, slots: &[Slot]) {
        let q = &self.tees[i];
        let (mut nearest, mut hits, mut hit) = (u32::MAX, 0, [0.0; 2]);
        for &j in self.alive.iter().filter(|&&j| j != i) {
            let t = &self.tees[j];
            let far = distance(q.from, t.from);
            nearest = nearest.min(far);
            if far < 63 && q.team == t.team {
                let (n, l) = apart(q.from, t.from);
                let aim = aim(&slots[j].input, 21.0);
                let near = len([n[0] * l - aim[0], n[1] * l - aim[1]]) < 42.0;
                let speaks = if l < 63.0 { 1 + near as i64 + (near && t.fires) as i64 } else { 0 };
                if speaks > hits {
                    let dir = if l > 0.0 { [n[0], n[1] - 1.1] } else { [0.0, -1.0] };
                    (hits, hit) = (speaks, [dir[0] / len(dir) * 10.0, dir[1] / len(dir) * 10.0 - 1.0]);
                }
            }
        }
        let q = &mut self.tees[i];
        (q.nearest, q.hits, q.hit) = (nearest, hits, hit);
    }

    /// The hook in a tick, as in CCharacterCore::Tick.
    fn hook(&mut self, map: &Map, i: usize, input: &Input) {
        let q = &self.tees[i];
        // If the tiles do not say it is frozen, it may have been something else
        if input[5] == 0 || q.frozen() && !q.wrong {
            self.tees[i].hook = Hook::default();
            return;
        }
        let (mut hook, from) = (q.hook, q.from.map(|v| v as f32));
        // The server rounds these only after the tick
        (hook.at, hook.dir) = (hook.at.map(|v| round(v) as f32), hook.dir.map(quantize));
        if hook.state == 0 {
            let dir = aim(input, 1.0);
            hook = Hook { state: FLYING, at: [0, 1].map(|a| from[a] + dir[a] * 42.0), dir, ..Default::default() };
        }
        if hook.state == FLYING {
            let mut to = [0, 1].map(|a| hook.at[a] + hook.dir[a] * 80.0);
            let far = [to[0] - from[0], to[1] - from[1]];
            if len(far) > 380.0 {
                hook.state = -1;
                to = [0, 1].map(|a| from[a] + far[a] / len(far) * 380.0);
            }
            let (to, tile) = map.line(hook.at, to);
            let way = [to[0] - hook.at[0], to[1] - hook.at[1]];
            let square = way[0] * way[0] + way[1] * way[1];
            let mut best = f32::MAX;
            for &j in &self.alive {
                let t = &self.tees[j];
                if j == i || q.team != t.team || distance(q.from, t.from) > 500 {
                    continue;
                }
                let e = [0, 1].map(|a| t.from[a] as f32 - hook.at[a]);
                let u = if square > 0.0 { ((e[0] * way[0] + e[1] * way[1]) / square).clamp(0.0, 1.0) } else { 0.0 };
                if len([way[0] * u - e[0], way[1] * u - e[1]]) < 30.0 && len(e) < best {
                    (hook.tee, best) = (Some(j), len(e));
                }
            }
            hook.state = match (hook.tee, tile) {
                // In its last tick it holds no wall
                (None, _) if hook.state == -1 => -1,
                (None, 0) => FLYING,
                (None, NOHOOK) => -1,
                _ => GRABBED,
            };
            hook.at = to;
        }
        if let Some(j) = hook.tee {
            let p = self.tees[j].from;
            let (n, l) = apart(q.from, p);
            (hook.at, hook.ticks) = (p.map(|v| v as f32), hook.ticks + 1);
            if hook.ticks > 60 && !self.tees[i].endless || !self.alive.contains(&j) {
                (hook.state, hook.tee) = (-1, None);
            } else if l > 42.0 {
                self.tees[j].pulls.push((n.map(|n| 3.0 * (l / 380.0) * 1.5 * n), i));
            }
        }
        self.tees[i].hook = hook;
    }

    /// Codes where the tee goes in this tick.
    pub fn code<S: Stream>(
        &mut self, c: &mut Coder<S>, map: &Map, i: usize, slots: &[Slot], d: Given<[i32; 2]>, next: Given<&[u8]>,
    ) -> [i32; 2] {
        if self.tees[i].idle {
            // Once for all that stand still
            let stirs = *self.stirs.get_or_insert_with(|| {
                let any = next.map(|mut d| {
                    let mut last = i as i32 - 1;
                    while let Some((k, _)) = Chunk::read(&mut d) {
                        match k.kind {
                            MOVE | NEW | OLD if k.cid > last => last = k.cid,
                            MOVE | NEW | OLD | SKIP | INPUT => break,
                            _ => {}
                        }
                        if k.kind == MOVE && self.tees.get(last as usize).is_some_and(|t| t.idle) {
                            return true;
                        }
                    }
                    false
                });
                c.flag([key([1])], any)
            });
            if !stirs || c.flag([key([2])], d.map(|d| d == [0, 0])) {
                self.tees[i].done = true;
                return [0, 0];
            }
            self.look(i, slots);
        }
        let (q, input) = (&self.tees[i], &slots[i].input);
        let (way, s, before) = (q.way, q.step, q.taken as i64);
        let touched = !q.pulls.is_empty() || q.nearest < 36 || q.hook.tee.is_some();
        let edge = |s: &Step| (s.near[0].abs() * 8 + s.near[1].abs()) as i64;
        let state = [way.frozen, way.ground, way.jump == 1, way.jump == 2, s.d == [0, 0], touched, s.stopped[0], s.stopped[1]];
        let state = state.iter().fold((q.hook.state as i64 + 1) << 2 | q.hits, |s, &b| s << 1 | b as i64);
        // The ways it can have gone, the likely one first. 7 if none leads there.
        let nth = |n: usize| {
            let way = match n {
                1 => Way { others: !way.others, ..way },
                2 => Way { frozen: !way.frozen, jump: q.jump(input, !way.frozen, way.ground), ..way },
                3 => Way { jump: if way.jump != 0 { 0 } else { 2 - way.ground as i32 }, ..way },
                4 => Way { hit: true, frozen: false, jump: q.jump(input, false, way.ground), ..way },
                5 => Way { swapped: true, ..way },
                _ => way,
            };
            let step = match n {
                0 | 7 => s,
                // As before, for all that the physics here does not know
                6 => Step { d: q.last, near: [0; 2], ..s },
                _ => self.step(map, i, input, way),
            };
            (way, step)
        };
        // Its speed may round to the next pixel
        let pixels = |s: &Step| [0, 1, 2, 3].map(|n| [0, 1].map(|a| s.d[a].wrapping_add(s.near[a].signum() * (n >> a & 1))));
        let found = d.map(|d| (0..7).find_map(|n| Some((n, pixels(&nth(n).1).iter().position(|&p| p == d)?))).unwrap_or((7, 0)));
        let about = [key([4, before & 0xfff, edge(&s)]), key([5, state, pressed(input), before & 15])];
        let taken = c.symbol(about, found.map(|f| f.0)) & 7;
        let (known, (way, mut step), mut off) = (taken < 7, nth(taken), 0);
        if known && step.near != [0; 2] {
            let about = [key([6, edge(&step), before & 255]), key([9, edge(&step), taken as i64])];
            off = c.symbol(about, found.map(|f| f.1)) & 3;
            step.d = pixels(&step)[off];
        }
        let (to, there) = if known { (step.d, None) } else { self.leap(c, map, i, input, state, d) };
        if way.swapped {
            // From now on they tick in this order
            for (_, j) in self.tees[i].pulls.clone() {
                (self.tees[i].born, self.tees[j].born) = (self.tees[j].born, self.tees[i].born);
            }
            self.order.sort_by_key(|&i| -self.tees[i].born);
        }
        let q = &mut self.tees[i];
        q.wrong ^= way.frozen != q.way.frozen;
        (q.way, q.step, q.last) = (way, step, to);
        q.taken = q.taken << 4 | (taken << 1 | (off != 0) as usize) as u32;
        q.settle(map, input, to, known);
        if let Some(v) = there {
            q.hook = Hook { state: -1, ..Default::default() };
            if let Some(v) = v {
                q.v = v;
            } else {
                (q.v, q.freeze, q.wrong, q.air_jumped, q.hook.state) = (Default::default(), 0, false, false, 0);
            }
        }
        to
    }

    /// Codes a move that no way leads to, by a few pixels or to another place, and
    /// then also returns the speed there if it kept it.
    fn leap<S: Stream>(
        &mut self, c: &mut Coder<S>, map: &Map, i: usize, input: &Input, state: i64, d: Given<[i32; 2]>,
    ) -> ([i32; 2], Option<Option<[Speed; 2]>>) {
        let (q, v) = (&self.tees[i], self.speed(map, i, input, self.tees[i].way));
        // Who dies or takes a teleporter goes where others went before, and the latter
        // goes on from there
        let at = |p: [i32; 2]| minus(p, q.from);
        let land = |p: [i32; 2]| self.go(map, i, p, v, false);
        let then = |p: [i32; 2]| plus(at(p), land(p).d);
        let about = [key([7])];
        let place = c.symbol(about, d.map(|d| self.places.iter().position(|&p| at(p) == d || then(p) == d).unwrap_or(15)));
        if let Some(&p) = self.places.get(place) {
            let on = c.flag(about.map(|k| k ^ 1), d.map(|d| at(p) != d));
            return if on { (then(p), Some(Some(land(p).v))) } else { (at(p), Some(None)) };
        }
        let (s, before) = (q.step, q.taken as i64);
        let (mut to, mut off) = (s.d, 0);
        for a in 0..2 {
            let n = a as i64;
            let about = [key([8, n, state, off]), key([8, n, before & 0xffff])];
            off = c.number(about, 0, d.map(|d| d[a].wrapping_sub(s.d[a]) as i64));
            to[a] = s.d[a].wrapping_add(off as i32);
        }
        if distance(to, [0, 0]) < 60 {
            return (to, None);
        }
        // The middle of the tile it went on from, if that fits
        let pos = plus(q.from, to);
        let tile = minus(pos, v.map(|v| v[1] as i32)).map(|v| v & !31 | 16);
        let on = tile != pos && then(tile) == to;
        let v = on.then(|| land(tile).v);
        self.places.insert(0, if on { tile } else { pos });
        self.places.truncate(15);
        (to, Some(v))
    }
}
