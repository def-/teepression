//! A block of a recording, chunk by chunk.

use crate::coder::{Coder, Given, Reader, Stream, Writer, key};
use crate::inputs::Player;
use crate::map::{MOST, Map};
use crate::recording::{Chunk, INPUT, INPUT_NEW, MOVE, NEW, OLD, SKIP, TEAM, Walk, read_log, write_skips};
use crate::tees::Tees;

/// Codes the map. None if what is read is damaged.
fn code_map<S: Stream>(c: &mut Coder<S>, map: Given<&Map>) -> Option<Map> {
    let w = c.number([key([50])], 0, map.map(|m| m.w as i64));
    let h = c.number([key([50])], 0, map.map(|m| m.h as i64));
    let n = w.checked_mul(h).filter(|&n| w > 0 && h > 0 && n <= MOST as i64)? as usize;
    // Each tile is the number of its kind, or how many there are, and then a new one
    let (mut kinds, mut seen, w) = (Vec::new(), Vec::new(), w as usize);
    while seen.len() < n {
        let i = seen.len();
        let near = |back: usize| i.checked_sub(back).and_then(|i| seen.get(i)).map_or(-1, |&s: &usize| s as i64);
        // Most are like all around them
        if i % 32 == 0 && (w..=n.saturating_sub(32)).contains(&i) {
            let last = seen[i - 1];
            if seen[i - w..].iter().take(32).all(|&s| s == last)
                && c.flag([key([55])], map.map(|m| m.tiles[i..][..32] == [kinds[last]; 32]))
            {
                seen.extend([last; 32]);
                continue;
            }
        }
        let (a, b, d, e) = (near(1), near(w), near(w + 1), near(w - 1));
        let about = [key([51, a, b, d]), key([52, a, b, d, e, near(2)]), key([53, a, b, d, e, near(2), near(2 * w), near(3)])];
        let kind = c.number(about, 0, map.map(|m| kinds.iter().position(|k| *k == m.tiles[i]).unwrap_or(kinds.len()) as i64)) as usize;
        if kind >= kinds.len() {
            kinds.push([0, 1, 2, 3, 4, 5, 6, 7].map(|a| c.number([key([54, a as i64])], 0, map.map(|m| m.tiles[i][a] as i64)) as u8));
        }
        seen.push(kind.min(kinds.len() - 1));
    }
    Some(Map::new(w as i32, h as i32, seen.into_iter().map(|s| kinds[s]).collect()))
}

/// Codes what the model cannot say: how many of the next bytes are those that came
/// after the last three before, and then one by itself.
fn code_text<S: Stream>(c: &mut Coder<S>, d: Given<&[u8]>, len: usize) -> Vec<u8> {
    let (mut o, mut seen) = (Vec::new(), vec![0; 1 << 18]);
    let last = |o: &[u8], n| o.iter().rev().take(n).fold(0, |s, &b| s << 8 | b as i64);
    // By the byte that came next before, by it and the last one, and by the last two
    let about = |o: &[u8], from: usize| {
        let next = o.get(from).map_or(0, |&b| b as i64);
        [key([1, next]), key([2, next, last(o, 1)]), key([3, last(o, 2)])]
    };
    while o.len() < len {
        let at = &mut seen[(key([last(&o, 3)]) >> 46) as usize];
        let (mut from, mut n) = (*at, 15);
        *at = o.len();
        while from > 0 && n == 15 && o.len() < len {
            let same = d.map(|d| d[o.len()..].iter().zip(&d[from..]).take(15).take_while(|(a, b)| a == b).count());
            n = c.symbol(about(&o, from).map(|k| k ^ 32), same);
            (from..from + n).for_each(|j| o.push(o[j]));
            from += n;
        }
        if o.len() < len {
            let keys = about(&o, from);
            let high = c.symbol(keys, d.map(|d| d[o.len()] as usize >> 4));
            let low = c.symbol(keys.map(|k| k ^ (16 | high as u64)), d.map(|d| d[o.len()] as usize & 15));
            o.push((high << 4 | low) as u8);
        }
    }
    o
}

/// What a writer knows of a block beforehand. If the model ever says something
/// else than this, it is wrong from there on, which `pack` notices.
#[derive(Default)]
struct Plan<'a> {
    d: &'a [u8],
    /// What the walk begins with
    from: Vec<i32>,
    /// Where in it a chunk begins that is in the log
    logged: Vec<bool>,
    /// How long the players wait until their next input, as it is asked for
    waits: Vec<i64>,
}

impl Plan<'_> {
    /// Also returns the log: the chunks the model does not say, as they are. The
    /// ticks between them are skipped, so that this is a recording too, of all but
    /// moves and inputs.
    fn new(mut d: &[u8], mut walk: Walk) -> (Plan<'_>, Vec<u8>) {
        walk.tick = 0;
        let mut o = Plan { d, logged: vec![false; d.len()], from: walk.numbers().map(|v| *v).collect(), ..Default::default() };
        let (mut log, mut logged, mut written) = (Vec::new(), 0, Vec::new());
        // For each client with an input the wait that is still open, and since when
        let mut open = vec![(0, 0); 256];
        for i in (0..256).filter(|&i| walk.slots[i].has_input != 0) {
            open[i] = (o.waits.len(), -1);
            o.waits.push(-1);
        }
        while let Some((k, chunk)) = Chunk::read(&mut d) {
            written.clear();
            k.write(&mut written);
            let regular = walk.regular(&k) && written == chunk;
            let (i, tick) = (k.cid as usize, walk.tick_of(&k));
            if !regular {
                write_skips(&mut log, logged, if k.kind == SKIP { walk.tick } else { tick });
                log.extend(chunk);
                logged = tick;
            }
            if regular && k.kind == INPUT || k.kind == INPUT_NEW && i < 256 {
                if k.kind == INPUT {
                    o.waits[open[i].0] = tick - open[i].1;
                }
                open[i] = (o.waits.len(), tick);
                o.waits.push(-1);
            }
            walk.follow(&k);
            o.logged[o.d.len() - d.len() - chunk.len()] = !regular;
        }
        write_skips(&mut log, logged, walk.tick);
        (o, log)
    }
}

struct Model<'a, S> {
    c: &'a mut Coder<S>,
    map: &'a Map,
    plan: Given<&'a Plan<'a>>,
    /// What was said, and how many waits there were
    o: Vec<u8>,
    asked: usize,
    walk: Walk,
    tees: Tees,
    players: Vec<Player>,
    /// The tick in which the next input of each client comes
    due: Vec<i64>,
}

impl<S: Stream> Model<'_, S> {
    /// Codes when the next input of this player comes, counted from tick `from`.
    fn wait(&mut self, i: usize, from: i64) {
        let given = self.plan.map(|p| p.waits.get(self.asked).copied().unwrap_or(0));
        let n = self.players[i].wait(self.c, &self.walk.slots[i].input, given);
        self.due.resize(self.due.len().max(i + 1), i64::MAX);
        self.due[i] = if n >= 0 { from.saturating_add(n) } else { i64::MAX };
        self.asked += 1;
    }

    /// Codes whose input is the next to come in this tick: the first one, but until
    /// 2021 they came as they arrived.
    fn typist(&mut self, k: Given<Chunk>) -> Option<usize> {
        let mut due = (0..self.due.len()).filter(|&i| self.due[i] == self.walk.tick);
        let mut i = due.next()?;
        for next in due {
            if self.c.flag([key([43])], k.map(|k| k.cid == i as i32)) {
                break;
            }
            i = next;
        }
        Some(i)
    }

    /// Codes whether it is now that the next chunk of the log comes. It can only
    /// if this is its tick.
    fn comes(&mut self, k: &Chunk, tick: i64) -> bool {
        if self.walk.tick_of(k) != tick {
            return false;
        }
        // Tees that are about to move come before most
        let moves = self.tees.first_mover().is_some() as i64;
        let about = key([40, k.kind as i64, self.walk.phase as i64, moves, self.walk.next_tick(k) as i64]);
        self.c.flag([about], self.plan.map(|p| p.logged[self.o.len()]))
    }

    /// Codes a chunk that is not in the log, of which the next one comes in
    /// `ticks` ticks. None if what is read is damaged.
    fn regular(&mut self, ticks: i64) -> Option<Chunk> {
        let k = self.plan.map(|p| Chunk::read(&mut &p.d[self.o.len()..]).unwrap_or_default().0);
        let mut begun = false;
        loop {
            let tick = self.walk.tick;
            if self.walk.phase == 0 {
                let last = self.walk.last_move;
                for n in self.tees.alive.partition_point(|&i| i as i32 <= last)..self.tees.alive.len() {
                    let i = self.tees.alive[n];
                    let to = k.map(|k| if k.kind == MOVE && k.cid == i as i32 { [k.a[0], k.a[1]] } else { [0, 0] });
                    let next = self.plan.map(|p| &p.d[self.o.len()..]);
                    let d = self.tees.code(self.c, self.map, i, &self.walk.slots, to, next);
                    if d != [0, 0] {
                        return Some(Chunk::new(MOVE, i as i32, &d));
                    }
                }
                if begun {
                    // Such a tick has a move, or nothing would tell that it began
                    return None;
                }
                self.walk.phase = 1;
            }
            if let Some(i) = self.typist(k) {
                let a = self.players[i].code(self.c, &self.walk.slots[i].input, tick, k.map(|k| k.a));
                return Some(Chunk::new(INPUT, i as i32, &a));
            }
            self.tees.begin(self.map, &self.walk.slots);
            // Whether the gap to the last tick is written out. It has to be if
            // the first to move comes behind the last one of the tick before.
            let first = self.tees.first_mover().map_or(0, |i| 1 + (i as i32 > self.walk.last_move) as i64);
            let next = self.due.iter().map(|due| due.saturating_sub(tick)).fold(ticks, i64::min);
            let about = [key([60, first, next.min(9)])];
            if self.c.flag(about, k.map(|k| k.kind == SKIP)) {
                let ticks = self.c.number(about.map(|k| k ^ 1), 0, k.map(|k| k.a[0] as i64));
                return Some(Chunk::new(SKIP, -1, &[ticks as i32]));
            }
            self.walk.begin(tick + 1);
            begun = true;
        }
    }

    /// What a chunk changes in the model.
    fn follow(&mut self, k: &Chunk, regular: bool) {
        if k.kind == SKIP && k.a[0] > 0 || !regular && self.walk.next_tick(k) {
            self.tees.begin(self.map, &self.walk.slots);
        }
        self.walk.follow(k);
        let i = k.cid as usize;
        let Some(slot) = self.walk.slots.get(i) else { return };
        match k.kind {
            NEW => self.tees.add(i, slot),
            OLD => self.tees.remove(i),
            INPUT_NEW => self.players[i] = Player::new(self.asked as i64, self.walk.tick),
            _ => {}
        }
        if k.kind == MOVE && !regular || matches!(k.kind, INPUT_NEW | TEAM) || k.kind == INPUT && [k.a[0], k.a[3], k.a[5]] != [0; 3] {
            self.tees.changed(i, slot);
        }
        if k.kind == INPUT_NEW || k.kind == INPUT && regular {
            self.wait(i, self.walk.tick);
        }
    }
}

/// Codes a block of `len` bytes and returns it. None if what is read is damaged.
fn code<S: Stream>(c: &mut Coder<S>, map: &Map, log: &[u8], plan: Given<&Plan>, len: usize) -> Option<Vec<u8>> {
    let mut m = Model {
        c,
        map,
        plan,
        o: Vec::with_capacity(len),
        asked: 0,
        walk: Walk::new(),
        tees: Tees::new(),
        players: vec![Player::default(); 256],
        due: Vec::new(),
    };
    let mut last = 0;
    for (n, v) in m.walk.numbers().enumerate() {
        last = m.c.number([key([70, last])], 0, plan.map(|p| p.from[n] as i64));
        *v = last as i32;
    }
    for i in 0..256 {
        if m.walk.slots[i].on != 0 {
            m.tees.add(i, &m.walk.slots[i]);
        }
        if m.walk.slots[i].has_input != 0 {
            m.players[i] = Player::new(m.asked as i64, 0);
            // It may still come in the tick the block begins in
            m.wait(i, -1);
        }
    }
    m.tees.begin(map, &m.walk.slots);
    let mut log = read_log(log);
    let mut next = log.next();
    while m.o.len() < len {
        if let Some((k, chunk, tick)) = next
            && m.comes(&k, tick)
        {
            m.follow(&k, false);
            m.o.extend(chunk);
            next = log.next();
        } else {
            let k = m.regular(next.map_or(i64::MAX, |n| n.2 - m.walk.tick))?;
            m.follow(&k, true);
            k.write(&mut m.o);
        }
    }
    Some(m.o)
}

// A reader makes the same calls as the writer and gets the same answers, so it
// returns the same. That is why it is enough to look at what the writer returns.

/// Packs whole chunks that come after `walk`, into the log and the rest. No rest if
/// the model cannot say them.
pub fn pack(map: &Map, d: &[u8], walk: Walk) -> (Vec<u8>, Option<Vec<u8>>) {
    let (plan, log) = Plan::new(d, walk);
    let mut c = Coder::new(Writer::default());
    let o = code(&mut c, map, &log, Given::new(&plan), d.len());
    (log, o.filter(|o| o == d).map(|_| c.stream.finish()))
}

pub fn unpack(map: &Map, log: &[u8], d: &[u8], len: usize) -> Option<Vec<u8>> {
    code(&mut Coder::new(Reader::new(d)), map, log, Given::NOTHING, len)
}

pub fn pack_text(d: &[u8]) -> Vec<u8> {
    let mut c = Coder::new(Writer::default());
    assert!(code_text(&mut c, Given::new(d), d.len()) == d, "the model does not know this text");
    c.stream.finish()
}

pub fn unpack_text(d: &[u8], len: usize) -> Vec<u8> {
    code_text(&mut Coder::new(Reader::new(d)), Given::NOTHING, len)
}

pub fn pack_map(map: &Map) -> Vec<u8> {
    let mut c = Coder::new(Writer::default());
    assert!(code_map(&mut c, Given::new(map)).is_some_and(|o| o == *map), "the model does not know this map");
    c.stream.finish()
}

pub fn unpack_map(d: &[u8]) -> Option<Map> {
    code_map(&mut Coder::new(Reader::new(d)), Given::NOTHING)
}
