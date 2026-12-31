//! A block sorted into columns that zstd packs, for speed instead of size.
//! What `sort` takes has to be what `merge` returns: only `--paranoid` looks at what comes out.

use crate::MOST;
use crate::recording::{Chunk, INPUT, MOVE, SKIP, Walk, write_skips};
use std::mem::take;
use zstd::bulk::{Compressor, Decompressor};
use zstd::zstd_safe::{CParameter::*, ParamSwitch::*};

// A row is who moved, by client, and then who typed, with the chunks of the log in
// between. The columns:
/// How many type, and whether there is anything in the next three
const ROWS: usize = 0;
/// The number of the skip before the row and one more, or 0
pub const SKIPS: usize = 1;
/// How many begin or stop to move, and who
const TURNS: usize = 2;
const TURNED: usize = 3;
/// Who types
const TYPIST: usize = 4;
/// How many chunks there are before the next one of the log
const LOGGED: usize = 5;
/// The keys of an input by their place in the table, and those that are new
const KEYS: usize = 6;
const NEW_KEYS: usize = 7;
/// Moves in four bytes that are too large for their column
const LARGE: usize = 8;
/// The second bytes of the aims that have one. Behind any of them comes a first one.
const SECONDS: usize = 9;
/// How much further a tee moved than the last time
const MOVES: usize = 10;
/// The first bytes of both halves of an aim as they are in a recording
const AIMS: usize = 11;
pub const COLUMNS: usize = 12;

/// Instead of a number that is in `LARGE`, or of keys that are in `NEW_KEYS`
const ESCAPE: u8 = 255;
/// In `ROWS`, above the number of those who type
const MORE: u8 = 128;
/// As many clients as a server has
const CLIENTS: usize = 128;
/// No row is longer: a skip, moves, inputs, and the end of the last word written
const ROW: usize = 6 + 6 * CLIENTS + 16 * MORE as usize + 8;

/// A move as one number, so that one addition adds both
const fn both(x: i32, y: i32) -> i32 {
    x + (y << 16)
}

/// In `FURTHER`: the move is in `LARGE`
const IN_LARGE: u64 = 1;
/// 64 more in each half of a move: then seven bits each are a move of three bytes
const NEAR: u32 = both(64, 64) as u32;
/// A tee that did not move in the row before, as `merge` keeps it
const AT_REST: u64 = (NEAR as u64) << 32;

/// What a byte of `MOVES` says, in the upper half: how much further the tee moved than
/// the last time
static FURTHER: [u64; 256] = {
    let mut o = [IN_LARGE; 256];
    let mut i = 0;
    while i < 253 {
        o[i as usize] = (both(i / 23 - 5, i % 23 - 11) as u32 as u64) << 32;
        i += 1;
    }
    o
};

/// What the first byte of a number says
static FIRST: [i32; 256] = {
    let mut o = [0; 256];
    let mut b = 0;
    while b < 256 {
        o[b] = (b as i32 & 63) ^ -(b as i32 >> 6 & 1);
        b += 1;
    }
    o
};

/// A number as it is in a recording. Only for those of up to two bytes, by their last
/// 14 bits.
static INT: [u16; 1 << 14] = {
    let mut o = [0; 1 << 14];
    let mut i = 0;
    while i < 1 << 14 {
        o[i] = int(((i as i32) << 18) >> 18);
        i += 1;
    }
    o
};

const fn int(v: i32) -> u16 {
    let a = (v ^ v >> 31) as u16;
    a & 63 | ((v < 0) as u16) << 6 | ((a > 63) as u16) << 7 | (a >> 6) << 8
}

/// How many bytes a number of `INT` has
fn long(int: u16) -> usize {
    1 + (int as usize >> 7 & 1)
}

/// The direction and all that comes behind the aim as they are in an input, and how
/// many bytes the latter are
type Keys = (u8, u64, u8);

/// The last keys there were that are not the same. New ones take the place of the oldest.
struct Table([Keys; ESCAPE as usize], usize);

impl Table {
    fn new() -> Self {
        Table([(0, 0, 0); ESCAPE as usize], 0)
    }

    fn add(&mut self, k: Keys) -> u8 {
        let n = self.1;
        self.0[n] = k;
        self.1 = (n + 1) % self.0.len();
        n as u8
    }
}

/// What an input begins with
const KIND: u64 = (INPUT - 1) as u64 | 64;
const ENDS: u64 = 0x8080_8080_8080_8080;

pub struct Columns(pub [Vec<u8>; COLUMNS]);

impl Default for Columns {
    fn default() -> Self {
        Columns([const { Vec::new() }; COLUMNS])
    }
}

/// The log and the columns
pub type Sorted = (Vec<u8>, Columns);

/// The columns grow each time so much of the recording is sorted
const PIECE: usize = 1 << 14;
/// None grows by more than twice that. Columns as far apart as this share the cache better.
const ROOM: usize = 2 * PIECE + 192;

struct Sorter {
    o: Columns,
    /// What the columns grow by next, and where each of them ends in it
    new: Box<[u8; COLUMNS * ROOM]>,
    at: [usize; 16],
    /// The last move of each tee, or none if it did not move in the row before
    movers: [i32; CLIENTS],
    table: Table,
    /// Where in the table keys were the last time
    found: [u8; 1024],
    /// How many chunks there were behind the last one of the log
    since: u32,
    skip: u32,
    /// Who moved in the row before, who in this one, the last of them, and how many typed
    before: [u64; 2],
    now: [u64; 2],
    last: usize,
    typed: u8,
}

impl Sorter {
    #[inline(always)]
    fn push(&mut self, column: usize, b: u8) {
        let at = &mut self.at[column & 15];
        self.new[*at] = b;
        *at += 1;
    }

    fn int(&mut self, column: usize, mut v: u32) {
        while v > 127 {
            self.push(column, v as u8 | 128);
            v >>= 7;
        }
        self.push(column, v as u8);
    }

    #[inline(always)]
    fn large(&mut self, column: usize, v: i32) {
        self.push(column, v as u8);
        self.push(column, (v >> 8) as u8);
    }

    fn grow(&mut self) {
        for (i, c) in self.o.0.iter_mut().enumerate() {
            c.extend_from_slice(&self.new[i * ROOM..self.at[i]]);
            self.at[i] = i * ROOM;
        }
    }

    /// Ends a row. The next one begins with this skip.
    #[inline(always)]
    fn end_row(&mut self, skip: u32) {
        if self.before[0] ^ self.now[0] | self.before[1] ^ self.now[1] | self.skip as u64 == 0 {
            self.push(ROWS, self.typed);
        } else {
            self.turn();
        }
        (self.now, self.last, self.typed, self.skip) = ([0; 2], 0, 0, skip);
    }

    /// The same for a row with more
    #[inline(never)]
    fn turn(&mut self) {
        self.push(ROWS, self.typed | MORE);
        self.int(SKIPS, self.skip);
        let from = self.at[TURNED];
        for half in [0, 1] {
            let mut bits = self.before[half] ^ self.now[half];
            while bits != 0 {
                let i = half * 64 + bits.trailing_zeros() as usize;
                bits &= bits - 1;
                self.push(TURNED, i as u8);
                if self.now[half] >> (i % 64) & 1 == 0 {
                    self.movers[i] = 0;
                }
            }
        }
        self.push(TURNS, (self.at[TURNED] - from) as u8);
        self.before = self.now;
    }

    #[inline(always)]
    fn moved(&mut self, i: usize, by: i32) {
        let more = by.wrapping_sub(self.movers[i]).wrapping_add(both(5, 11));
        self.movers[i] = by;
        // Whether x is from 0 to 10 and y to 22. If not, one of the two bits is set.
        if (more | more.wrapping_add(both(0x8000 - 11, 0x8000 - 23))) as u32 & 0x8000_8000 == 0 {
            self.push(MOVES, (more.wrapping_mul(both(1, 23)) >> 16) as u8);
        } else {
            self.push(MOVES, ESCAPE);
            self.large(LARGE, by);
            self.large(LARGE, by >> 16);
        }
    }

    #[inline(always)]
    fn keys(&mut self, keys: Keys) {
        let hash = ((keys.1 ^ (keys.0 as u64) << 56).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 54) as usize;
        let at = self.found[hash];
        if self.table.0[at as usize] == keys { self.push(KEYS, at) } else { self.search(hash, keys) }
    }

    #[inline(never)]
    fn search(&mut self, hash: usize, keys: Keys) {
        if let Some(n) = self.table.0.iter().position(|k| *k == keys) {
            self.found[hash] = n as u8;
            return self.push(KEYS, n as u8);
        }
        self.found[hash] = self.table.add(keys);
        self.push(KEYS, ESCAPE);
        [keys.0, keys.2].into_iter().chain(keys.1.to_le_bytes()).for_each(|b| self.push(NEW_KEYS, b));
    }

    /// Takes off `d` what nearly all is: moves with a byte for each number, and then inputs.
    /// `W` is 1 for clients above 63, who take two.
    #[inline(always)]
    fn run<'a, const W: usize>(&mut self, mut d: &'a [u8], walk: &mut Walk) -> &'a [u8] {
        // What comes next, if these bits of it are as they have to be
        let next = |d: &'a [u8], bits: [u32; 2], are: [u32; 2]| {
            let c = d.first_chunk::<16>()?;
            (u32::from_le_bytes(*c.first_chunk().unwrap()) & bits[W] == are[W]).then_some(c)
        };
        let next_move = |d| next(d, [0x80_80c0, 0x8080_ffc0], [0, 0x180]);
        let who = |b: u8| 64 * W + (b & 63) as usize;
        if let Some(c) = next_move(d) {
            if who(c[0]) < self.last {
                self.end_row(0);
            }
            walk.tick += (who(c[0]) as i32 <= walk.last_move) as i64;
            let (from, mut last, mut now) = (d.len(), self.last, self.now[W]);
            while let Some(c) = next_move(d) {
                let i = who(c[0]);
                if i < last {
                    self.now[W] = now;
                    self.end_row(0);
                    walk.tick += 1;
                    now = 0;
                }
                self.moved(i, FIRST[c[1 + W] as usize] + (FIRST[c[2 + W] as usize] << 16));
                now |= 1 << (i % 64);
                // One more than the last of them
                last = i + 1;
                d = &d[3 + W..];
            }
            (self.last, self.now[W], walk.last_move) = (last, now, last as i32 - 1);
            self.since += ((from - d.len()) / (3 + W)) as u32;
        }
        while let Some(c) = next(d, [0x80_c0ff, 0x80ff_c0ff], [KIND as u32, KIND as u32 | 0x1_8000]) {
            // Where each half of the aim begins, in one byte or two
            let (x, y) = (3 + W, 4 + W + (c[3 + W] >> 7) as usize);
            let at = y + 1 + (c[y] >> 7) as usize;
            let behind = u64::from_le_bytes(*c[at..].first_chunk().unwrap());
            // Seven numbers in seven or eight bytes
            let long = behind & ENDS >> 8;
            let (behind, len) = match long {
                0 => (behind << 8 >> 8, 7),
                _ if behind >> 63 == 0 && long & (long - 1) == 0 => (behind, 8),
                _ => break,
            };
            // A third byte
            if (c[x] & c[x + 1] | c[y] & c[y + 1]) > 127 {
                break;
            }
            if self.typed == MORE - 1 {
                self.end_row(0);
            }
            let i = who(c[1]);
            (self.typed, self.last, self.since) = (self.typed + 1, CLIENTS, self.since + 1);
            // The first bytes of the aim, and the second ones if those say that there are
            // any. Where a column ends is read once: twice in a row is slow.
            let (aim, second, long) = (self.at[AIMS], self.at[SECONDS], (c[x] >> 7) as usize);
            (self.new[aim], self.new[aim + 1]) = (c[x], c[y]);
            (self.new[second], self.new[second + long]) = (c[x + 1], c[y + 1]);
            (self.at[AIMS], self.at[SECONDS]) = (aim + 2, second + long + (c[y] >> 7) as usize);
            self.push(TYPIST, i as u8);
            self.keys((c[2 + W], behind, len));
            d = &d[at + len as usize..];
        }
        d
    }
}

/// Takes all whole chunks off `d`, and sorts them into the log and the columns, which
/// take the memory of the last ones.
pub fn sort(d: &mut &[u8], walk: &mut Walk, (mut log, mut o): Sorted) -> Sorted {
    o.0.iter_mut().chain([&mut log]).for_each(Vec::clear);
    let mut logged = 0;
    let mut s = Sorter {
        o,
        new: vec![0; COLUMNS * ROOM].try_into().unwrap(),
        at: std::array::from_fn(|i| i * ROOM),
        movers: [0; CLIENTS],
        table: Table::new(),
        found: [0; 1024],
        since: 0,
        skip: 0,
        before: [0; 2],
        now: [0; 2],
        last: 0,
        typed: 0,
    };
    walk.tick = 0;
    let (all, mut end, mut piece) = (*d, 0, &d[..0]);
    loop {
        let from = piece.len();
        piece = s.run::<0>(piece, walk);
        if piece.len() == from {
            piece = s.run::<1>(piece, walk);
        }
        if piece.len() < from {
            continue;
        }
        let mut at = end - from;
        // Too little for `run`
        if from < 16 && end < all.len() {
            s.grow();
            end = all.len().min(at + PIECE);
            piece = &all[at..end];
            continue;
        }
        *d = &all[at..];
        let Some((k, chunk)) = Chunk::read(d) else { break };
        at += chunk.len();
        end = end.max(at);
        piece = &all[at..end];
        let (i, x, y) = (k.cid as usize, k.a[0], k.a[1]);
        // How many bytes a number of one or two has
        let len = |v: i32| 1 + ((v ^ v >> 31) > 63) as usize;
        s.since += 1;
        match k.kind {
            SKIP if x >= 0 && (chunk.len() == 2 || k.writes(chunk)) => s.end_row(x as u32 + 1),
            MOVE if i < CLIENTS && (x ^ x >> 31 | y ^ y >> 31) < 1 << 13 && chunk.len() == len(k.cid) + len(x) + len(y) => {
                if i < s.last {
                    s.end_row(0);
                }
                s.moved(i, both(x, y));
                s.now[i / 64] |= 1 << (i % 64);
                s.last = i + 1;
            }
            _ => {
                write_skips(&mut log, logged, if k.kind == SKIP { walk.tick } else { walk.tick_of(&k) });
                log.extend(chunk);
                logged = walk.tick_of(&k);
                s.int(LOGGED, s.since - 1);
                s.since = 0;
            }
        }
        walk.follow(&k);
    }
    s.end_row(0);
    s.grow();
    write_skips(&mut log, logged, walk.tick);
    (log, s.o)
}

/// The columns one behind the other, and where each goes on. Behind the end of one comes
/// the next, and nothing behind all.
struct Left<'a> {
    d: &'a [u8],
    at: [usize; 16],
    ends: [usize; COLUMNS],
}

impl<'a> Left<'a> {
    #[inline(always)]
    fn bytes<const N: usize>(&mut self, column: usize) -> Option<[u8; N]> {
        let at = &mut self.at[column & 15];
        *at += N;
        self.d.get(*at - N..)?.first_chunk().copied()
    }

    #[inline(always)]
    fn int(&mut self, column: usize) -> Option<u32> {
        let (mut v, mut shift) = (0, 0);
        loop {
            let [b] = self.bytes(column)?;
            v |= (b as u32 & 127) << shift;
            shift += 7;
            if b < 128 || shift > 28 {
                return Some(v);
            }
        }
    }

    /// How many chunks come before the next one of the log
    fn until(&mut self) -> Option<u32> {
        if self.at[LOGGED] < self.ends[LOGGED] { self.int(LOGGED) } else { Some(u32::MAX) }
    }

    /// Writes what of the log comes here, if no chunk is `left` before it. Returns the room
    /// behind it, and how many chunks are left then.
    #[cold]
    fn logged<'o>(&mut self, log: &mut &[u8], mut o: &'o mut [u8], mut left: u32) -> Option<(&'o mut [u8], u32)> {
        while left == 0 {
            // A skip as `write_skips` writes it is not of the recording. Most are two bytes.
            while let [0x41, 0..64, rest @ ..] = *log {
                *log = rest;
            }
            let (k, chunk) = Chunk::read(log)?;
            if k.kind == SKIP && k.a[0] >= 0 && k.writes(chunk) {
                continue;
            }
            let room;
            (room, o) = o.split_at_mut_checked(chunk.len())?;
            room.copy_from_slice(chunk);
            left = self.until().filter(|_| o.len() >= ROW)?;
        }
        Some((o, left))
    }

    /// As many bytes of a column
    fn many(&mut self, column: usize, n: usize) -> Option<&'a [u8]> {
        self.at[column] += n;
        self.d.get(self.at[column] - n..self.at[column])
    }

    /// Writes a move that is in `LARGE` or is not three bytes.
    #[cold]
    fn far<'o>(&mut self, m: &mut u64, i: usize, o: &'o mut [u8]) -> Option<&'o mut [u8]> {
        if *m & IN_LARGE != 0 {
            *m = (u32::from_le_bytes(self.bytes(LARGE)?).wrapping_add(NEAR) as u64) << 32;
        }
        let by = ((*m >> 32) as u32).wrapping_sub(NEAR) as i32;
        let (i, x, y) = (INT[i], INT[by as usize % INT.len()], INT[(by.wrapping_add(1 << 15) >> 16) as usize % INT.len()]);
        *o.first_chunk_mut()? = (i as u64 | (x as u64) << (8 * long(i)) | (y as u64) << (8 * (long(i) + long(x)))).to_le_bytes();
        o.get_mut(long(i) + long(x) + long(y)..)
    }
}

/// As many inputs are put together ahead of their rows. No row has more.
const AHEAD: usize = MORE as usize;

/// Those inputs: their bytes one behind the other, and where each ends
struct Typed {
    table: Table,
    bytes: [u8; 16 * AHEAD + 64],
    ends: [u16; AHEAD + 1],
}

impl Typed {
    /// Puts together the `n` inputs of a row, and those of as many of the next `rows` as
    /// have room. Returns how many they are.
    #[inline(never)]
    fn fill(&mut self, c: &mut Left, rows: &[u8], mut n: usize) -> Option<usize> {
        for r in rows {
            if n + (r % MORE) as usize > AHEAD {
                break;
            }
            n += (r % MORE) as usize;
        }
        let (d, mut second) = (c.d, c.at[SECONDS]);
        let (who, keys, aims) = (c.many(TYPIST, n)?, c.many(KEYS, n)?, c.many(AIMS, 2 * n)?);
        let mut at = 0;
        for (((&i, &k), aim), end) in who.iter().zip(keys).zip(aims.as_chunks::<2>().0).zip(&mut self.ends[1..]) {
            let mut k = k;
            if k == ESCAPE {
                let [before, n, behind @ ..] = c.bytes::<10>(NEW_KEYS)?;
                k = self.table.add((before, u64::from_le_bytes(behind), n.min(8)));
            }
            let (before, behind, n) = self.table.0[k as usize];
            let (i, mut len) = (INT[i as usize], 2 + long(INT[i as usize]));
            // Each as a whole word, and the next one over what is too much of it
            let w: &mut [u8; 16] = self.bytes.get_mut(at..)?.first_chunk_mut()?;
            w[..8].copy_from_slice(&(KIND | (i as u64) << 8 | (before as u64) << (8 * len - 8)).to_le_bytes());
            for first in *aim {
                w[len..][..2].copy_from_slice(&[first, *d.get(second)?]);
                (len, second) = (len + 1 + (first >> 7) as usize, second + (first >> 7) as usize);
            }
            w[len..][..8].copy_from_slice(&behind.to_le_bytes());
            at += len + n as usize;
            *end = at as u16;
        }
        c.at[SECONDS] = second;
        Some(n)
    }
}

/// Puts `len` bytes together again, in the memory of `out`. None if what is read is damaged.
pub fn merge(mut log: &[u8], d: &[u8], ends: [usize; COLUMNS], len: usize, mut out: Vec<u8>) -> Option<Vec<u8>> {
    let mut c = Left { d, at: [0; 16], ends };
    c.at[1..COLUMNS].copy_from_slice(&ends[..COLUMNS - 1]);
    out.resize(len + ROW, 0);
    let mut skip = Vec::new();
    let (mut movers, mut moving, mut moves) = ([AT_REST; CLIENTS], [0u64; 2], d.get(c.at[MOVES]..)?.iter());
    let mut t = Typed { table: Table::new(), bytes: [0; 16 * AHEAD + 64], ends: [0; AHEAD + 1] };
    // A number of seven bits as it is in a recording, by 64 more than it is
    let short: [u8; 256] = std::array::from_fn(|i| INT[(INT.len() + i - 64) % INT.len()] as u8);
    // Where the inputs that are ahead begin and end
    let (mut typed, mut rows) = (&[0][..], d.get(..ends[ROWS])?.iter());
    // The room that is left, with that for the end of a row, and how many chunks come
    // before the next one of the log
    let left = c.until()?;
    let (mut o, mut left) = c.logged(&mut log, &mut out, left)?;
    macro_rules! log {
        () => {
            left -= 1;
            if left == 0 {
                (o, left) = c.logged(&mut log, o, left)?;
            }
        };
    }
    while o.len() > ROW
        && let Some(&row) = rows.next()
    {
        if row & MORE != 0 {
            let ticks = c.int(SKIPS)?;
            if ticks > 0 {
                skip.clear();
                Chunk::new(SKIP, -1, &[(ticks - 1) as i32]).write(&mut skip);
                o[..skip.len()].copy_from_slice(&skip);
                o = &mut o[skip.len()..];
                log!();
            }
            let [turns] = c.bytes(TURNS)?;
            for _ in 0..turns {
                let [i] = c.bytes(TURNED)?;
                let i = i as usize % CLIENTS;
                moving[i / 64] ^= 1 << (i % 64);
                movers[i] = AT_REST;
            }
        }
        // Once for each half of the clients, whose numbers are one byte and two
        macro_rules! moves {
            ($half:expr) => {
                let mut bits = moving[$half];
                while bits != 0 {
                    let i = $half * 64 + bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    let m = &mut movers[i];
                    *m = m.wrapping_add(FURTHER[*moves.next()? as usize]);
                    // Nearly all are three bytes
                    if *m & ((!0x7f_007f_u32 as u64) << 32 | IN_LARGE) == 0 {
                        let xy = (short[(*m >> 32) as u8 as usize], short[(*m >> 48) as u8 as usize]);
                        let w: &mut [u8; 4] = o.first_chunk_mut()?;
                        (w[0], w[1]) = ((i % 64 + 128 * $half) as u8, 1);
                        (w[1 + $half], w[2 + $half]) = xy;
                        o = &mut o[3 + $half..];
                    } else {
                        o = c.far(m, i, o)?;
                    }
                    log!();
                }
            };
        }
        moves!(0);
        moves!(1);
        let n = (row % MORE) as usize;
        if typed.len() <= n {
            let ready = t.fill(&mut c, rows.as_slice(), n)?;
            typed = &t.ends[..=ready];
        }
        if (n as u32) < left {
            let (from, to) = (typed[0] as usize, *typed.get(n)? as usize);
            o.get_mut(..64)?.copy_from_slice(t.bytes.get(from..from + 64)?);
            if to - from > 64 {
                o.get_mut(..to - from)?.copy_from_slice(t.bytes.get(from..to)?);
            }
            (o, typed, left) = (o.get_mut(to - from..)?, &typed[n..], left - n as u32);
        } else {
            for _ in 0..n {
                let (from, to) = (typed[0] as usize, *typed.get(1)? as usize);
                o.get_mut(..16)?.copy_from_slice(t.bytes.get(from..from + 16)?);
                (o, typed) = (o.get_mut(to - from..)?, &typed[1..]);
                log!();
            }
        }
    }
    let rest = o.len();
    out.truncate(len);
    (rest == ROW).then_some(out)
}

/// For zstd. Level 3 is slower and the columns become no smaller.
const LEVEL: i32 = 1;

/// zstd in three ways. For most columns nothing is looked for, and each byte is packed by
/// how often it is there. For `SKIPS` a small table without short matches finds more. And of
/// text only what was there before is packed.
pub fn packers() -> [Compressor<'static>; 3] {
    let (short, small, nothing) = (MinMatch(7), HashLog(11), TargetLength(1 << 17));
    [&[short, small, nothing, LiteralCompressionMode(Enable)][..], &[short, small], &[LiteralCompressionMode(Disable)]].map(|how| {
        let mut o = Compressor::new(LEVEL).expect("zstd has this level");
        how.iter().for_each(|p| o.set_parameter(*p).expect("zstd knows this"));
        o
    })
}

/// What a block is packed and unpacked in. The next one takes it too: new memory is slow.
#[derive(Default)]
pub struct Space {
    zstd: Decompressor<'static>,
    packers: Option<[Compressor<'static>; 3]>,
    columns: Vec<u8>,
    pub block: Vec<u8>,
}

/// Packs the columns, behind where each of them ends.
pub fn pack(Columns(columns): &Columns, space: &mut Space) -> Vec<u8> {
    let (mut o, mut end, packers) = (Vec::new(), 0, space.packers.get_or_insert_with(packers));
    for c in columns {
        end += c.len();
        o.extend((end as u32).to_le_bytes());
    }
    for (i, c) in columns.iter().enumerate() {
        o.extend(packers[(i == SKIPS) as usize].compress(c).expect("zstd packs anything"));
    }
    o
}

pub fn unpack(log: &[u8], d: &[u8], len: usize, space: &mut Space) -> Option<Vec<u8>> {
    let (ends, d) = d.split_at_checked(4 * COLUMNS)?;
    let ends: [usize; COLUMNS] = std::array::from_fn(|i| u32::from_le_bytes(ends.as_chunks().0[i]) as usize);
    space.columns.clear();
    space.columns.reserve(Some(ends[COLUMNS - 1]).filter(|&len| len <= MOST)?);
    space.zstd.decompress_to_buffer(d, &mut space.columns).ok()?;
    merge(log, &space.columns, ends, len, take(&mut space.block))
}

pub fn pack_text(d: &[u8], space: &mut Space) -> Vec<u8> {
    space.packers.get_or_insert_with(packers)[2].compress(d).expect("zstd packs anything")
}

pub fn unpack_text(d: &[u8], len: usize, space: &mut Space) -> Option<Vec<u8>> {
    space.zstd.decompress(d, Some(len).filter(|&len| len <= MOST)?).ok()
}
