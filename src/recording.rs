//! A recording as a row of chunks, and the state they leave behind.

// The kinds of chunks that matter here. The others are 1 the end, 7 a message, 8 a
// join and 10 a command.
pub const MOVE: i32 = 0;
pub const SKIP: i32 = 2;
pub const NEW: i32 = 3;
pub const OLD: i32 = 4;
pub const INPUT: i32 = 5;
pub const INPUT_NEW: i32 = 6;
pub const DROP: i32 = 9;
/// An extension. Of these only the one that sets a team is read.
pub const TEAM: i32 = 11;
/// teehistorian-player-team@ddnet.tw
const PLAYER_TEAM: [u8; 16] = 0xa111c04e_1ea8_38e0_90b1_d7f993ca0da9_u128.to_be_bytes();

/// Direction, aim (x and y), jump, fire, hook, flags, and the wanted, next and
/// previous weapon
pub type Input = [i32; 10];

/// Direction, jump, hook and fire as one number
pub fn pressed(input: &Input) -> i64 {
    [input[0].signum() + 1, input[3] & 1, input[5] & 1, input[4] & 1].iter().fold(0, |s, &k| s << 2 | k as i64)
}

fn read_int(d: &mut &[u8]) -> Option<i32> {
    let mut next = || d.split_off_first().map(|&b| b as u32);
    let first = next()?;
    let (mut r, mut b) = (first & 63, first);
    for (mask, shift) in [(127, 6), (127, 13), (127, 20), (15, 27)] {
        if b & 128 == 0 {
            break;
        }
        b = next()?;
        r |= (b & mask) << shift;
    }
    Some(r as i32 ^ -((first >> 6 & 1) as i32))
}

fn write_int(o: &mut Vec<u8>, v: i32) {
    let mut a = (v ^ v >> 31) as u32;
    let mut b = ((v < 0) as u32) << 6 | a & 63;
    a >>= 6;
    while a != 0 {
        o.push(b as u8 | 128);
        b = a & 127;
        a >>= 7;
    }
    o.push(b as u8);
}

/// Takes a text off `d`, which ends in a zero.
fn read_text<'a>(d: &mut &'a [u8]) -> Option<&'a [u8]> {
    let end = d.iter().position(|&b| b == 0)?;
    d.split_off(..=end)
}

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Chunk {
    pub kind: i32,
    pub cid: i32,
    pub a: Input,
}

impl Chunk {
    fn args(kind: i32) -> usize {
        match kind {
            MOVE | NEW => 2,
            SKIP => 1,
            INPUT | INPUT_NEW => 10,
            _ => 0,
        }
    }

    pub fn new(kind: i32, cid: i32, args: &[i32]) -> Chunk {
        let mut a = [0; 10];
        a[..args.len()].copy_from_slice(args);
        Chunk { kind, cid, a }
    }

    /// How many ticks it skips. No server skips back.
    fn skipped(&self) -> i64 {
        if self.kind == SKIP { self.a[0].max(0) as i64 } else { 0 }
    }

    /// Only for the kinds the model says.
    pub fn write(&self, o: &mut Vec<u8>) {
        if self.kind != MOVE {
            write_int(o, -self.kind);
        }
        if self.kind != SKIP {
            write_int(o, self.cid);
        }
        self.a[..Self::args(self.kind)].iter().for_each(|&v| write_int(o, v));
    }

    /// Whether `write` writes exactly this. Any number could also be longer.
    pub fn writes(&self, chunk: &[u8]) -> bool {
        let mut o = Vec::new();
        self.write(&mut o);
        o == chunk
    }

    /// Takes the first chunk off `d`, if it is whole and of a known kind, and
    /// returns it with its bytes. No chunk is the beginning of another one.
    pub fn read<'a>(d: &mut &'a [u8]) -> Option<(Chunk, &'a [u8])> {
        let mut rest = *d;
        let first = read_int(&mut rest)?;
        let kind = if first < 0 { first.checked_neg()? } else { MOVE };
        let mut cid = match kind {
            MOVE => first,
            NEW..=10 => read_int(&mut rest)?,
            1 | SKIP | TEAM => -1,
            _ => return None,
        };
        let mut a = [0; 10];
        for v in &mut a[..Self::args(kind)] {
            *v = read_int(&mut rest)?;
        }
        match kind {
            7 | TEAM => {
                // An extension first says which one
                let name = rest.split_off(..if kind == TEAM { 16 } else { 0 })?;
                let len = read_int(&mut rest)?;
                let mut data = rest.split_off(..len.try_into().ok()?)?;
                if name == PLAYER_TEAM
                    && let (Some(i), Some(team)) = (read_int(&mut data), read_int(&mut data))
                {
                    (cid, a[0]) = (i, team);
                }
            }
            DROP => _ = read_text(&mut rest)?,
            10 => {
                // Flags, its name and the number of its arguments
                read_int(&mut rest)?;
                read_text(&mut rest)?;
                for _ in 0..read_int(&mut rest)? {
                    read_text(&mut rest)?;
                }
            }
            _ => {}
        }
        d.split_off(..d.len() - rest.len()).map(|chunk| (Chunk { kind, cid, a }, chunk))
    }
}

/// What is known of a client from the chunks.
#[derive(Clone, Copy, Default)]
pub struct Slot {
    pub on: i32,
    pub has_input: i32,
    pub team: i32,
    pub pos: [i32; 2],
    pub input: Input,
}

/// Where in a tick the recording is. A tick first lists who moved, by client, then
/// the inputs, since 2021 by client too.
#[derive(Clone)]
pub struct Walk {
    /// Counted from where the block begins
    pub tick: i64,
    pub slots: Vec<Slot>,
    /// 0 among the moves, 1 among the inputs
    pub phase: i32,
    pub last_move: i32,
}

impl Walk {
    pub fn new() -> Walk {
        Walk { tick: 0, slots: vec![Slot::default(); 256], phase: 0, last_move: -1 }
    }

    /// All of it but the tick, to code it at the start of a block.
    pub fn numbers(&mut self) -> impl Iterator<Item = &mut i32> {
        let slots = self
            .slots
            .iter_mut()
            .flat_map(|s| [&mut s.on, &mut s.has_input, &mut s.team].into_iter().chain(&mut s.pos).chain(&mut s.input));
        [&mut self.phase, &mut self.last_move].into_iter().chain(slots)
    }

    /// Whether the model can say this chunk from here.
    pub fn regular(&self, k: &Chunk) -> bool {
        let slot = self.slots.get(k.cid as usize).copied().unwrap_or_default();
        match k.kind {
            MOVE => slot.on != 0 && k.a[..2] != [0, 0] && (k.cid <= self.last_move || self.phase == 0),
            INPUT => slot.has_input != 0,
            SKIP => k.a[0] >= 0,
            _ => false,
        }
    }

    /// Whether this chunk opens the next tick.
    pub fn next_tick(&self, k: &Chunk) -> bool {
        k.kind == SKIP || matches!(k.kind, MOVE | NEW | OLD) && k.cid <= self.last_move
    }

    /// The tick this chunk would come in.
    pub fn tick_of(&self, k: &Chunk) -> i64 {
        self.tick + self.next_tick(k) as i64 + k.skipped()
    }

    pub fn begin(&mut self, tick: i64) {
        (self.tick, self.phase, self.last_move) = (tick, 0, -1);
    }

    pub fn follow(&mut self, k: &Chunk) {
        if self.next_tick(k) {
            self.begin(self.tick_of(k));
        }
        let Some(s) = self.slots.get_mut(k.cid as usize) else { return };
        match k.kind {
            MOVE => s.pos = [s.pos[0].wrapping_add(k.a[0]), s.pos[1].wrapping_add(k.a[1])],
            NEW => (s.on, s.pos) = (1, [k.a[0], k.a[1]]),
            OLD => s.on = 0,
            INPUT => {
                (0..10).for_each(|i| s.input[i] = s.input[i].wrapping_add(k.a[i]));
                self.phase = 1;
            }
            INPUT_NEW => (s.has_input, s.input) = (1, k.a),
            TEAM => s.team = k.a[0],
            _ => {}
        }
        if matches!(k.kind, MOVE | NEW | OLD) {
            self.last_move = k.cid;
        }
    }
}

/// Skips from one tick to another.
pub fn write_skips(o: &mut Vec<u8>, mut from: i64, to: i64) {
    while from < to {
        let ticks = (to - from - 1).min(i32::MAX as i64);
        Chunk::new(SKIP, -1, &[ticks as i32]).write(o);
        from += 1 + ticks;
    }
}

/// The chunks of a log, and the tick of each.
pub fn read_log(mut d: &[u8]) -> impl Iterator<Item = (Chunk, &[u8], i64)> {
    let mut tick = 0;
    let all = std::iter::from_fn(move || {
        let (k, chunk) = Chunk::read(&mut d)?;
        tick += (k.kind == SKIP) as i64 + k.skipped();
        Some((k, chunk, tick))
    });
    // Any skip that `write_skips` would not write is one the model does not say
    all.filter(|(k, chunk, _)| k.kind != SKIP || k.a[0] < 0 || !k.writes(chunk))
}
