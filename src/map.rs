//! What a map does to tees and hooks.

pub const SOLID: u8 = 1;
pub const NOHOOK: u8 = 3;
/// These let a hook through a wall, `THROUGH` from the tile before it
pub const CUT: u8 = 5;
pub const THROUGH: u8 = 6;
pub const ALL: u8 = 66;
pub const FREEZE: u8 = 9;
pub const UNFREEZE: u8 = 11;
/// From these on a hook holds a tee without end, or no longer does
pub const ENDLESS: u8 = 17;
pub const LIMITED: u8 = 18;
/// Where one cannot go from a tile, as bits in the order of `SIDES`
const STOP: u8 = 60;
const STOPS: u8 = 61;
const STOPA: u8 = 62;
const SIDES: [[i32; 2]; 4] = [[1, 0], [0, 1], [-1, 0], [0, -1]];

/// What the game and the front layer have there, the force, the greatest speed, the
/// kind and the angle (two bytes) of a speedup, and where it stops tees.
pub type Tile = [u8; 8];

#[derive(PartialEq)]
pub struct Map {
    pub(crate) w: i32,
    pub(crate) h: i32,
    pub(crate) tiles: Vec<Tile>,
    /// How many tiles away the next solid one is, 15 at most, and the next speedup or
    /// stopper
    away: Vec<[u8; 2]>,
}

pub fn round(f: f32) -> i32 {
    if f > 0.0 { (f + 0.5) as i32 } else { (f - 0.5) as i32 }
}

pub fn len(v: [f32; 2]) -> f32 {
    (v[0] * v[0] + v[1] * v[1]).sqrt()
}

/// Whether nothing `away` tiles away can be reached by moving this far.
fn out_of_reach(away: u8, pixels: i32) -> bool {
    pixels < 32 * (away as i32 - 1) || pixels == 0 && away > 0
}

/// How many tiles a map can have. The greatest of DDNet has 13 million.
pub(crate) const MOST: usize = 1 << 25;

/// Nothing is there: what is taken for a map that is not known
impl Default for Map {
    fn default() -> Map {
        Map::new(1, 1, vec![Tile::default()])
    }
}

impl Map {
    pub(crate) fn new(w: i32, h: i32, tiles: Vec<Tile>) -> Map {
        let away = |hit: &dyn Fn(&Tile) -> bool| -> Vec<u8> {
            let w = w as usize;
            let mut d: Vec<u8> = tiles.iter().map(|t| if hit(t) { 0 } else { 15 }).collect();
            // From the neighbours already passed, once down and once up
            for _ in 0..2 {
                for i in 0..d.len() {
                    let (x, y) = (i % w, i / w);
                    let near = |dx: usize, dy: usize| if x + dx >= 1 && x + dx <= w && y >= dy { d[i + dx - 1 - dy * w] } else { 15 };
                    let least = near(0, 0).min(near(0, 1)).min(near(1, 1)).min(near(2, 1));
                    d[i] = d[i].min(least + 1);
                }
                d.reverse();
            }
            d
        };
        let solid = away(&|t| matches!(t[0], SOLID | NOHOOK));
        let special = away(&|t| t[2] | t[7] != 0);
        Map { w, h, away: solid.into_iter().zip(special).map(|(a, b)| [a, b]).collect(), tiles }
    }

    /// The tile there, beyond the border the nearest one.
    fn index(&self, [x, y]: [i32; 2]) -> usize {
        ((y >> 5).min(self.h - 1).max(0) * self.w + (x >> 5).min(self.w - 1).max(0)) as usize
    }

    pub(crate) fn tile(&self, at: [i32; 2]) -> Tile {
        self.tiles[self.index(at)]
    }

    /// Where a tee cannot go, as bits. The tiles beside it stop it, and one that does
    /// so in a single direction also if the tee is on it.
    pub(crate) fn stops(&self, [x, y]: [i32; 2]) -> u8 {
        let here = self.tile([x, y])[7];
        let here = if here.count_ones() == 1 { here } else { 0 };
        (0..4).fold(here, |s, n| s | self.tile([x.wrapping_add(18 * SIDES[n][0]), y.wrapping_add(18 * SIDES[n][1])])[7] & 1 << n)
    }

    pub(crate) fn away(&self, at: [i32; 2]) -> [u8; 2] {
        self.away[self.index(at)]
    }

    fn solid(&self, at: [i32; 2]) -> bool {
        self.away(at)[0] == 0
    }

    pub(crate) fn ground(&self, [x, y]: [i32; 2]) -> bool {
        self.away([x, y])[0] < 2 && [14, -14].iter().any(|&a| self.solid([x.wrapping_add(a), y.wrapping_add(19)]))
    }

    /// CCollision::MoveBox. Its small steps matter even where nothing is in the
    /// way: how their rounding errors add up decides where a tee lands that ends
    /// between two pixels. Returns that and which axes were stopped.
    pub(crate) fn move_box(&self, from: [i32; 2], mut vel: [f32; 2]) -> ([f32; 2], [bool; 2]) {
        let (mut pos, mut stopped) = (from.map(|v| v as f32), [false; 2]);
        let distance = len(vel);
        let max = distance as i32;
        // A speed no tee can reach comes from a damaged file
        if distance <= 0.00001 || max > 6000 {
            return (pos, stopped);
        }
        let fraction = 1.0 / (max + 1) as f32;
        let free = out_of_reach(self.away(from)[0], max + 17);
        let to = [0, 1].map(|a| pos[a] as f64 + vel[a] as f64);
        // More than all rounding errors together
        let slack = (max + 4) as f64 * (to[0].abs().max(to[1].abs()) + max as f64) / 4194304.0;
        let clear = |v: f64| (slack..1.0 - slack).contains(&(v.abs() + 0.5 - (v.abs() + 0.5) as i64 as f64));
        if free && clear(to[0]) && clear(to[1]) {
            return (to.map(|v| v as f32), stopped);
        }
        // Where the tiles under the corners begin, left, right, top and bottom
        let corners = |p: [f32; 2]| [p[0] - 14.0, p[0] + 14.0, p[1] - 14.0, p[1] + 14.0].map(|v| round(v) & !31);
        let hits = |[l, r, t, b]: [i32; 4]| [[l, t], [r, t], [l, b], [r, b]].iter().any(|&at| self.solid(at));
        // From where to where they stay under the same free ones
        let mut room = if free { [[f32::MIN, f32::MAX]; 2] } else { [[0.0; 2]; 2] };
        for _ in 0..=max {
            let mut to = [0, 1].map(|a| pos[a] + vel[a] * fraction);
            if to == pos {
                break;
            }
            if (0..2).all(|a| room[a][0] <= to[a] && to[a] < room[a][1]) {
                pos = to;
                continue;
            }
            let c = corners(to);
            if hits(c) {
                let from = corners(pos);
                let hit = [hits([c[0], c[1], from[2], from[3]]), hits([from[0], from[1], c[2], c[3]])];
                for a in 0..2 {
                    if hit[a] || hit == [false; 2] {
                        (to[a], vel[a], stopped[a]) = (pos[a], 0.0, true);
                    }
                }
            } else {
                let [l, r, t, b] = c.map(|v| v as f32);
                room = [[l, r], [t, b]].map(|[l, r]| [(l + 13.5).max(r - 14.5), (l + 45.5).min(r + 17.5)]);
            }
            pos = to;
        }
        (pos, stopped)
    }

    /// Where the hook stops on its way, and at which tile.
    pub(crate) fn line(&self, from: [f32; 2], to: [f32; 2]) -> ([f32; 2], u8) {
        let d = [to[0] - from[0], to[1] - from[1]];
        let end = (len(d) + 1.0) as i32;
        if end < 1000 && !out_of_reach(self.away(from.map(round))[0], end + 1) {
            let side = |v: f32| if v > 0.0 { -32 } else { 32 };
            let before = if d[0].abs() > d[1].abs() { [side(d[0]), 0] } else { [0, side(d[1])] };
            for i in 0..=end {
                let p = [0, 1].map(|a| from[a] + d[a] * (i as f32 / end as f32));
                let [x, y] = p.map(round);
                let [game, front, ..] = self.tile([x, y]);
                if matches!(game, SOLID | NOHOOK)
                    && !matches!(front, CUT | ALL)
                    && !self.tile([x.wrapping_add(before[0]), y.wrapping_add(before[1])])[..2].contains(&THROUGH)
                {
                    return (p, game);
                }
            }
        }
        (to, 0)
    }

    /// Reads the layers that matter of a DDNet map file.
    pub fn from_file(d: &[u8]) -> Option<Map> {
        d.strip_prefix(b"DATA")?;
        let int = |at: usize| Some(u32::from_le_bytes(*d.get(at..)?.first_chunk()?) as usize);
        let (version, types, items, datas, item_size) = (int(4)?, int(16)?, int(20)?, int(24)?, int(28)?);
        let item_offsets = 36 + 12 * types;
        let data_offsets = item_offsets + 4 * items;
        let item_start = data_offsets + if version == 4 { 8 } else { 4 } * datas;
        let data = |i: usize| {
            let from = item_start + item_size + int(data_offsets + 4 * i)?;
            miniz_oxide::inflate::decompress_to_vec_zlib(d.get(from..)?).ok()
        };
        let (mut w, mut h, mut tiles) = (0, 0, Vec::new());
        for i in 0..items {
            let at = item_start + int(item_offsets + 4 * i)?;
            let field = |n: usize| int(at + 8 + 4 * n);
            // Only layers of tiles
            if int(at)? >> 16 != 5 || field(1)? != 2 {
                continue;
            }
            let (tiles_version, n, flags) = (field(3)?, field(4)?.checked_mul(field(5)?).filter(|&n| n <= MOST)?, field(6)?);
            // Before version 3 of the layer there was no name in it
            let front = if tiles_version <= 2 { 17 } else { 20 };
            let raw = match flags {
                1 => data(field(14)?)?,
                4 => data(field(front - 1)?)?,
                8 => data(field(front)?)?,
                _ => continue,
            };
            tiles.resize(tiles.len().max(n), Tile::default());
            if flags == 4 {
                for (o, t) in tiles.iter_mut().zip(raw.as_chunks::<6>().0).filter(|(_, t)| t[0] > 0) {
                    o[2..7].copy_from_slice(&[t[0], t[1], t[2], t[4], t[5]]);
                }
                continue;
            }
            // In version 4 a tile says how often it comes again
            let again = |t: &[u8]| if tiles_version >= 4 && raw.len() < 4 * n { t[2] as usize + 1 } else { 1 };
            for (o, t) in tiles.iter_mut().zip(raw.as_chunks::<4>().0.iter().flat_map(|t| std::iter::repeat_n(t, again(t)))) {
                // Down, or left if it is turned, and the other way if it is mirrored
                let (side, other) = if t[1] & 8 != 0 { (4, 1) } else { (2, 8) };
                match t[0] {
                    SOLID | NOHOOK | CUT | THROUGH | ALL | FREEZE | UNFREEZE | ENDLESS | LIMITED => o[flags / 8] = t[0],
                    STOP => o[7] |= if t[1] & 2 != 0 { other } else { side },
                    STOPS => o[7] |= side | other,
                    STOPA => o[7] = 15,
                    _ => {}
                }
            }
            if flags == 1 {
                (w, h) = (field(4)?, field(5)?);
            }
        }
        tiles.truncate(w * h);
        (!tiles.is_empty()).then(|| Map::new(w as i32, h as i32, tiles))
    }
}
