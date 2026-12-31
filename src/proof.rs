//! What the README says about losing nothing, checked. The first part goes
//! through all cases there are, or lets Kani do so (`cargo kani -Z stubbing`), the second one
//! tries many.

use crate::coder::*;

/// Every place in the share of a symbol leads back to it.
#[cfg(kani)]
#[kani::proof]
#[kani::unwind(18)]
fn find_undoes_share() {
    let (ends, v, at): (Ends, usize, u16) = kani::any();
    kani::assume((0..15).all(|i| ends[i] <= ends[i + 1]) && v < 16);
    let [start, size] = share(&ends, v);
    assert!(start.checked_add(size).is_some());
    assert!(at < start || at - start >= size || find(&ends, at) == v);
}

/// Any quotient and rest that are what the words mean.
#[cfg(kani)]
fn any_divide(x: u64, by: u64) -> (u64, u64) {
    let (quotient, rest): (u64, u64) = kani::any();
    kani::assume(rest < by && quotient.checked_mul(by).and_then(|p| p.checked_add(rest)) == Some(x));
    (quotient, rest)
}

/// Whatever the state and the share: `put` leads into the share, and `take` undoes
/// it and knows whether there was a word.
#[cfg(kani)]
#[kani::proof]
#[kani::stub(divide, any_divide)]
#[kani::solver(kissat)]
fn take_undoes_put() {
    let (x, start, size): (u64, u16, u16) = kani::any();
    kani::assume((LEAST..1 << 63).contains(&x) && size > 0 && start.checked_add(size).is_some());
    let (y, word) = put(x, [start, size]);
    assert!((LEAST..1 << 63).contains(&y) && y as u16 >= start && y as u16 - start < size);
    let mut left = word;
    assert!(take(y, [start, size], || left.take().unwrap() as u64) == x && left.is_none());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map::*;
    use crate::recording::{Chunk, DROP, INPUT, INPUT_NEW, MOVE, NEW, OLD, SKIP, Walk, read_log};
    use crate::tees::Tees;
    use crate::{BLOCK, FAST, HEAD, LOG, MAGIC, MAP, Reader, TEXT, comes_back, fast, model, pack_blocks, part, text};
    use crc32fast::hash;
    use std::io::{Cursor, Read, Seek, SeekFrom, Write};

    /// The shares a line keeps start in order and stay so. As `learn` treats each
    /// place alone, it is enough to look at values that are the same or neighbours.
    #[test]
    fn lines_stay_in_order() {
        assert!(UNSEEN[..15].is_sorted() && UNSEEN[15] == 0);
        // A symbol raises the places from its own on and lowers those before
        for v in 0..16 {
            let mut line = [1 << 15; 16];
            line[15] = 0;
            learn(&mut line, v);
            assert!((0..15).all(|i| (line[i] > 1 << 15) == (i >= v)), "symbol {v}");
        }
        for n in 0..=ENOUGH as u16 {
            for l in 0..65535 {
                // The symbol is the first, the second, the third or a later one
                for v in 0..4 {
                    let mut line = [l, l, l + 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, n];
                    learn(&mut line, v);
                    assert!(line[..3].is_sorted() && line[15] == (n + 1).min(ENOUGH as u16), "{l} seen {n} times");
                }
            }
        }
    }

    /// Lines in order mix to a share for each symbol: a product never goes down when
    /// what is mixed goes up, the sum has room, and each place adds 4.
    #[test]
    fn each_symbol_has_a_share() {
        let shares = |ends: &Ends, n: usize| (0..n).all(|v| share(ends, v)[1] > 0) && ends.is_sorted();
        // Weights from the least to the greatest `symbol` can make
        let mut r = Random(1);
        for _ in 0..1000000 {
            let w = [0; 3].map(|_| (1 + r.next(1 << 24)) as f32 / (1 << r.next(20)) as f32 * (1 << r.next(14)) as f32);
            let w = parts(w).map(|w| w as u16);
            assert!(w.iter().map(|&w| w as u32).sum::<u32>() <= 65535);
            assert!(shares(&mix([&[0; 16]; 3], w), 16) && shares(&mix([&[65535; 16]; 3], w), 16));
        }
        assert!((1..=4).all(|n| shares(&even(n), 1 << n)));
    }

    /// What Kani proves for all states, here for those at the ends.
    #[test]
    fn take_undoes_put_at_the_ends() {
        for size in 1..=65535u16 {
            let full = (size as u64) << 47;
            for x in [LEAST, LEAST + 1, full - 1, full, full + 1, (1 << 63) - 1].into_iter().filter(|x| (LEAST..1 << 63).contains(x)) {
                for share in [[0, size], [65535 - size, size]] {
                    let (y, mut word) = put(x, share);
                    let same = take(y, share, || word.take().unwrap() as u64) == x && word.is_none();
                    assert!(same && (LEAST..1 << 63).contains(&y), "{x} in {share:?}");
                }
            }
        }
    }

    /// `Given` keeps the model from looking at what a reader does not have. This
    /// keeps it from carrying that anywhere behind the back of the compiler.
    #[test]
    fn the_model_has_no_other_memory() {
        for source in [
            include_str!("inputs.rs"),
            include_str!("map.rs"),
            include_str!("model.rs"),
            include_str!("recording.rs"),
            include_str!("tees.rs"),
        ] {
            let known = ["std::iter::", "std::f32::consts::"];
            let source = known.iter().fold(source.to_string(), |s, word| s.replace(word, ""));
            assert!(["std::", "core::", "alloc::"].iter().all(|word| !source.contains(word)));
        }
    }

    struct Random(u64);

    impl Random {
        fn next(&mut self, n: u32) -> u32 {
            self.0 = key([self.0 as i64, 7]);
            (self.0 >> 40) as u32 % n
        }

        /// Mostly small, now and then anything
        fn int(&mut self) -> i32 {
            match self.next(8) {
                0 => (self.next(1 << 16) << 16 | self.next(1 << 16)) as i32,
                1 => [i32::MIN, i32::MAX, 0, -1][self.next(4) as usize],
                _ => self.next(64) as i32 - 32,
            }
        }
    }

    const START: &[u8] = b"sixteen bytes...{\"version\":\"2\",\"map_name\":\"a map\"}\0";

    /// Any chunks in any order, with numbers no server would write.
    fn wild(seed: u64, chunks: usize) -> Vec<u8> {
        let mut r = Random(seed);
        let mut o = START.to_vec();
        for _ in 0..chunks {
            let cid = if r.next(50) == 0 { r.int() } else { r.next(6) as i32 };
            let mut a = std::array::from_fn(|_| if r.next(2) == 0 { 0 } else { r.int() });
            let (kind, rest) = match r.next(24) {
                0 => (NEW, vec![]),
                1 => (OLD, vec![]),
                2 => (INPUT_NEW, vec![]),
                3 => (DROP, b"gone\0".to_vec()),
                4 => {
                    a[0] = if r.next(9) == 0 { a[0] } else { r.next(3) as i32 };
                    (SKIP, vec![])
                }
                5 => (7, vec![3, r.next(256) as u8, 1, 2]),
                6 => (10, b"\0say\0\x02one\0two\0".to_vec()),
                // An extension, and a number written longer than it has to be
                7 | 8 => {
                    let extension = [&[74; 17][..], &[2, 1, r.next(256) as u8]].concat();
                    o.extend(if cid == 0 { extension } else { vec![0x80 | r.next(6) as u8, 0, 1, 1] });
                    continue;
                }
                9..16 if cid >= 0 => (MOVE, vec![]),
                _ => (INPUT, vec![]),
            };
            Chunk { kind, cid, a }.write(&mut o);
            o.extend(rest);
        }
        o
    }

    /// What `sort` takes or nearly takes: numbers at the ends of what fits, some written
    /// longer than they have to be, many clients and far ticks.
    fn odd(seed: u64, chunks: usize) -> Vec<u8> {
        let (mut r, mut o) = (Random(seed), Vec::new());
        let ends = [5, -6, 11, -12, 63, -64, 64, -65, 127, 128, 200, 8191, -8192, 8192, -8193, i32::MAX, i32::MIN];
        for _ in 0..chunks {
            // What it begins with, and how many numbers follow, the first of them a client
            let (kind, numbers): (&[u8], _) = match r.next(16) {
                0 => (&[0x41], 1),
                1 => (&[0x46, 3, 2, 9, 9], 0),
                2..7 => (&[0x44], 11),
                _ => (&[], 3),
            };
            o.extend(kind);
            for n in 0..numbers {
                // Mostly small: then moves are near each other, and keys are the same again
                let v = match (n, r.next(12), ends[r.next(ends.len() as u32) as usize]) {
                    (0, 3.., _) => r.next(4) as i32,
                    (0, _, end) => end.saturating_abs(),
                    (_, 0, end) => end,
                    (4.., 2.., _) => 0,
                    _ => r.next(7) as i32 - 3,
                };
                let from = o.len();
                Chunk::new(SKIP, -1, &[v]).write(&mut o);
                o.remove(from);
                if r.next(30) == 0 {
                    *o.last_mut().unwrap() |= 128;
                    o.push(0);
                }
            }
        }
        o
    }

    /// With all kinds of tiles there are
    fn room() -> Map {
        let kinds: [Tile; 18] = [
            [NOHOOK, 0, 0, 0, 0, 0, 0, 0],
            [FREEZE, 0, 0, 0, 0, 0, 0, 0],
            [UNFREEZE, 0, 0, 0, 0, 0, 0, 0],
            [ENDLESS, 0, 0, 0, 0, 0, 0, 0],
            [LIMITED, 0, 0, 0, 0, 0, 0, 0],
            [0, FREEZE, 0, 0, 0, 0, 0, 0],
            [SOLID, CUT, 0, 0, 0, 0, 0, 0],
            [THROUGH, 0, 0, 0, 0, 0, 0, 0],
            [0, ALL, 0, 0, 0, 0, 0, 0],
            [ALL, 0, 0, 0, 0, 0, 0, 0],
            [NOHOOK, ALL, 0, 0, 0, 0, 0, 0],
            [0, 0, 8, 100, 28, 45, 0, 0],
            [0, 0, 3, 0, 28, 14, 1, 0],
            [0, 0, 255, 60, 28, 180, 0, 0],
            [0, 0, 6, 0, 29, 90, 0, 0],
            [0, 0, 0, 0, 0, 0, 0, 1],
            [0, 0, 0, 0, 0, 0, 0, 10],
            [0, 0, 0, 0, 0, 0, 0, 15],
        ];
        let (w, h) = (40usize, 24);
        let wall = |i| i % w == 0 || i % w == w - 1 || i < 2 * w || i >= w * (h - 2);
        let tile = |i| if wall(i) { [SOLID, 0, 0, 0, 0, 0, 0, 0] } else { kinds.get(i % 97).copied().unwrap_or_default() };
        Map::new(w as i32, h as i32, (0..w * h).map(tile).collect())
    }

    /// Without a map it is a fast one. Each part is unpacked again before it is taken.
    fn packed(d: &[u8], map: Option<&Map>, threads: usize, block: usize) -> Vec<u8> {
        let mut o = Vec::new();
        pack_blocks(d, &mut o, map, threads, block, true).unwrap();
        o
    }

    /// How much of `d` the columns take. All of it has to come back, as nothing else looks at it.
    fn taken(d: &[u8], mut walk: Walk, space: &mut fast::Space) -> usize {
        let mut rest = d;
        let (log, columns) = fast::sort(&mut rest, &mut walk, Default::default());
        let used = d.len() - rest.len();
        assert!(fast::unpack(&log, &fast::pack(&columns, space), used, space).is_some_and(|o| o == d[..used]));
        used
    }

    fn unpacked(d: &[u8], threads: usize) -> std::io::Result<Vec<u8>> {
        let mut o = Vec::new();
        Reader::new(Cursor::new(d), threads)?.read_to_end(&mut o).map(|_| o)
    }

    fn same(d: &[u8], map: &Map, block: usize) {
        for map in [Some(map), None] {
            let fast = map.is_none();
            assert!(unpacked(&packed(d, map, 2, block), 2).unwrap() == d, "{} bytes in blocks of {block}, fast: {fast}", d.len());
        }
    }

    /// In blocks of several sizes, also so that they begin anywhere in a tick.
    #[test]
    fn recordings_come_out_as_they_went_in() {
        let mut space = Default::default();
        for seed in 0..300 {
            let d = wild(seed, 400);
            let block = [1 << 20, 3000, 700][seed as usize % 3];
            same(&d, &if seed % 2 == 0 { room() } else { Map::new(3, 40, room().tiles[..120].to_vec()) }, block);
            // The way out for what the model cannot say must not hide that there is any
            let (mut rest, mut walk) = (&d[START.len()..], Walk::new());
            for _ in 0..seed % 100 {
                walk.follow(&Chunk::read(&mut rest).unwrap().0);
            }
            assert!(model::pack(&room(), rest, walk.clone()).1.is_some(), "seed {seed}");
            assert!(taken(rest, walk, &mut space) == rest.len(), "seed {seed}");
        }
        assert!(model::pack(&room(), b"no chunk", Walk::new()).1.is_none());
        assert!(taken(b"no chunk", Walk::new(), &mut space) == 0);
    }

    /// The same for damaged recordings, from anywhere in them
    #[test]
    fn columns_take_only_what_comes_back() {
        let mut space = Default::default();
        for seed in 0..4000 {
            let mut r = Random(seed * 7919 + 1);
            let mut d = if seed % 2 == 0 { odd(seed, 300) } else { wild(seed, 60)[START.len()..].to_vec() };
            for _ in 0..r.next(12) {
                let at = r.next(d.len() as u32) as usize;
                match r.next(4) {
                    0 => d[at] = r.next(256) as u8,
                    1 => d[at] ^= 128,
                    2 => _ = d.remove(at),
                    _ => d.insert(at, r.next(256) as u8),
                }
            }
            let mut rest = &d[..];
            while !rest.is_empty() {
                // Behind what is no chunk it goes on a byte later
                rest = &rest[(taken(rest, Walk::new(), &mut space) + 1).min(rest.len())..];
            }
        }
    }

    /// `--paranoid` writes no part that is not what it was made from.
    #[test]
    fn a_part_that_differs_is_noticed() {
        let (d, map, mut r) = (&wild(4, 300)[START.len()..], room(), Random(6));
        let (slow, fast) = (model::pack(&map, d, Walk::new()), fast::sort(&mut &*d, &mut Walk::new(), Default::default()));
        let tiles = map.tiles.as_flattened();
        for (part, d, map, log) in [
            (part(MAP, tiles, &model::pack_map(&map)), tiles, Some(&map), &[][..]),
            (text(LOG, &slow.0, false, &mut Default::default()), &slow.0, Some(&map), &[]),
            (part(BLOCK, d, &slow.1.unwrap()), d, Some(&map), &slow.0),
            (text(LOG, &fast.0, true, &mut Default::default()), &fast.0, None, &[]),
            (part(BLOCK, d, &fast::pack(&fast.1, &mut Default::default())), d, None, &fast.0),
        ] {
            assert!(comes_back(&part, d, map, log));
            for _ in 0..20 {
                let mut other = d.to_vec();
                other[r.next(d.len() as u32) as usize] ^= 1 << r.next(8);
                assert!(!comes_back(&part, &other, map, log), "part {}", part[0] as char);
            }
        }
    }

    #[test]
    fn a_recording_may_end_anywhere() {
        let d = wild(1, 30);
        for n in 0..d.len() {
            same(&d[..n], &room(), 1 << 20);
        }
    }

    #[test]
    fn other_files_come_out_as_they_went_in() {
        let mut r = Random(5);
        for d in [vec![], vec![0; 5000], (0..5000).map(|_| r.next(256) as u8).collect(), wild(2, 50)[3..].to_vec()] {
            same(&d, &Map::default(), 1000);
        }
    }

    /// A reader is as good as the recording itself, wherever it goes next.
    #[test]
    fn a_reader_goes_anywhere() {
        let d = wild(7, 600);
        let mut r = Random(4);
        for threads in 0..8 {
            let p = packed(&d, Some(&room()).filter(|_| threads < 4), 0, 900);
            let threads = threads % 4;
            let (mut reader, mut is) = (Reader::new(Cursor::new(&p), threads).unwrap(), Cursor::new(&d));
            for _ in 0..100 {
                let n = r.next(d.len() as u32 + 50) as i64;
                let to = [SeekFrom::Start(n as u64), SeekFrom::End(50 - n), SeekFrom::Current(n - d.len() as i64 / 2)][r.next(3) as usize];
                assert!(reader.seek(to).ok() == is.seek(to).ok(), "{to:?}");
                let (n, mut o) = (r.next(2000) as u64, [vec![], vec![]]);
                reader.by_ref().take(n).read_to_end(&mut o[0]).unwrap();
                is.by_ref().take(n).read_to_end(&mut o[1]).unwrap();
                assert!(o[0] == o[1], "{n} bytes after {to:?}");
            }
        }
    }

    /// The log has the chunks the model does not say, each in its tick.
    #[test]
    fn the_log_is_a_recording() {
        for seed in 0..200 {
            let d = wild(seed, 500);
            let mut log = Vec::new();
            Reader::log(Cursor::new(packed(&d, Some(&room()).filter(|_| seed < 100), 2, 900))).unwrap().read_to_end(&mut log).unwrap();
            assert!(log.starts_with(START));
            let mut inside = read_log(&log[START.len()..]);
            let (mut rest, mut walk) = (&d[START.len()..], Walk::new());
            while let Some((k, chunk)) = Chunk::read(&mut rest) {
                let tick = walk.tick_of(&k);
                if !matches!(k.kind, MOVE | SKIP | INPUT) {
                    let same = inside.find(|c| !matches!(c.0.kind, MOVE | SKIP | INPUT));
                    assert!(same == Some((k, chunk, tick)), "seed {seed} tick {tick}");
                }
                walk.follow(&k);
            }
        }
    }

    #[test]
    fn damage_is_found() {
        let (d, mut r) = (wild(3, 300), Random(9));
        for (map, magic) in [(Some(&room()), MAGIC), (None, FAST)] {
            let (p, fast) = (packed(&d, map, 1, 2000), map.is_none());
            for n in 0..300 {
                let mut q = p.clone();
                // Each byte of the table at the end and of the magic, and any others
                let at = if n < 128 { (p.len() + 7 - n) % p.len() } else { r.next(p.len() as u32) as usize };
                q[at] ^= 1 << r.next(8);
                // A bit nobody looks at may differ, what comes out may not
                assert!(unpacked(&q, 1).map_or(true, |o| at >= 8 && o == d), "byte {at}, fast: {fast}");
            }
            for n in 0..p.len() {
                assert!(unpacked(&p[..n], 1).is_err(), "cut off at {n}, fast: {fast}");
            }
            // Damage that the table hides
            let file = |part: &[u8]| [&magic[..], part, &part[..HEAD], &[1, hash(&part[..HEAD])].map(u32::to_le_bytes).concat()].concat();
            let hidden = |part: &[u8]| unpacked(&file(part), 1);
            for (kind, len) in [(BLOCK, 5), (BLOCK, u32::MAX), (TEXT, u32::MAX), (MAP, 1)] {
                let part = [&[kind][..], &[len, 0, 8].map(u32::to_le_bytes).concat(), b"anything"].concat();
                assert!(hidden(&part).map_or(true, |o| o.is_empty()), "{kind} of {len}, fast: {fast}");
            }
            let mut shorter = text(TEXT, b"than it says", fast, &mut Default::default());
            shorter[1] += 1;
            assert!(hidden(&shorter).is_err());
            let mut log = text(LOG, b"with another byte", fast, &mut Default::default());
            log[HEAD] ^= 1;
            assert!(Reader::log(Cursor::new(file(&log))).unwrap().read_to_end(&mut Vec::new()).is_err());
        }
        // No bits are a map that breaks the reader
        for _ in 0..100 {
            let bits: Vec<u8> = (0..99).map(|_| r.next(256) as u8).collect();
            model::unpack_map(&bits).map(|m| m.tile([0, 0]));
        }
        // Nor columns, whatever they say and wherever they end
        for seed in 0..300 {
            let (log, columns) = fast::sort(&mut &wild(seed, 200)[START.len()..], &mut Walk::new(), Default::default());
            let (mut ends, mut all) = (Vec::new(), columns.0.concat());
            for c in &columns.0 {
                ends.push(ends.last().unwrap_or(&0) + c.len() as u32);
            }
            for _ in 0..1 + seed % 9 {
                let at = r.next(all.len() as u32) as usize;
                all[at] = r.next(256) as u8;
                if seed % 3 == 0 {
                    ends[r.next(fast::COLUMNS as u32 - 1) as usize] = r.next(1 << 31) >> r.next(31);
                }
            }
            let bytes =
                ends.iter().flat_map(|e| e.to_le_bytes()).chain(fast::pack_text(&all, &mut Default::default())).collect::<Vec<u8>>();
            for len in [0, 5, 3000, 100000] {
                assert!(fast::unpack(&log, &bytes, len, &mut Default::default()).is_none_or(|o| o.len() == len));
            }
        }
    }

    /// One call fails, and none after it
    struct Disk(usize);

    impl Write for Disk {
        fn write(&mut self, d: &[u8]) -> std::io::Result<usize> {
            self.flush().map(|_| d.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            self.0 = self.0.wrapping_sub(1);
            if self.0 == 0 { Err(std::io::ErrorKind::StorageFull.into()) } else { Ok(()) }
        }
    }

    /// Whoever deletes what was packed relies on it.
    #[test]
    fn a_disk_that_fails_is_an_error() {
        let d = wild(3, 300);
        let p = packed(&d, Some(&room()), 3, 900);
        // The magic, each part, the table and the flush
        for n in 1..p[p.len() - 8] as usize + 4 {
            assert!(pack_blocks(&d[..], &mut Disk(n), Some(&room()), 3, 900, false).is_err(), "call {n}");
        }
        // A folder cannot be read
        let broken = std::fs::File::open(".").unwrap();
        assert!(pack_blocks((&d[..]).chain(broken), &mut Vec::new(), Some(&room()), 1, 900, false).is_err());
    }

    /// Reads what is expected most, which is 0, and now and then anything.
    struct Expected(Random);

    impl Stream for Expected {
        fn symbol(&mut self, _: &Ends, v: Option<usize>) -> usize {
            v.unwrap_or(if self.0.next(100) == 0 { self.0.next(16) as usize } else { 0 })
        }
    }

    /// Tees of three teams that run, jump, hook, stand around and die, and go where
    /// the physics say.
    fn played(ticks: i32) -> Vec<u8> {
        let (map, mut tees, mut c, mut r) = (room(), Tees::new(), Coder::new(Expected(Random(1))), Random(2));
        let (mut walk, mut o) = (Walk::new(), START.to_vec());
        let say = |o: &mut Vec<u8>, walk: &mut Walk, k: Chunk| {
            k.write(o);
            walk.follow(&k);
        };
        let home = |i: i32| [100 + i * 37, 600 - i * 17];
        for i in 0..24 {
            say(&mut o, &mut walk, Chunk::new(NEW, i, &home(i)));
            say(&mut o, &mut walk, Chunk::new(INPUT_NEW, i, &[0; 10]));
            let team = [&[74][..], &0xa111c04e_1ea8_38e0_90b1_d7f993ca0da9_u128.to_be_bytes(), &[2, i as u8, i as u8 / 9]].concat();
            walk.follow(&Chunk::read(&mut &team[..]).unwrap().0);
            o.extend(team);
            tees.add(i as usize, &walk.slots[i as usize]);
        }
        for _ in 0..ticks {
            tees.begin(&map, &walk.slots);
            say(&mut o, &mut walk, Chunk::new(SKIP, -1, &[0]));
            for i in 0..24 {
                let at = walk.slots[i as usize].pos;
                let d = if r.next(500) == 0 { Given::new([0, 1].map(|a| home(i)[a] - at[a])) } else { Given::NOTHING };
                let d = tees.code(&mut c, &map, i as usize, &walk.slots, d, Given::NOTHING);
                if d != [0, 0] {
                    say(&mut o, &mut walk, Chunk::new(MOVE, i, &d));
                }
            }
            // Now and then two inputs in a tick
            for i in (0..48).map(|n| n / 2) {
                if r.next(60) > 0 {
                    continue;
                }
                // The client keeps the crosshair within a circle, here a tiny, a small or a large one
                let far = [300.0, 9500.0, 300.0, 20.0][i as usize % 4];
                let aim = [0, 1].map(|_| (r.next(999) as f32 / 333.0 - 1.5) * far);
                let aim = aim.map(|v| (v * (far / len(aim)).min(1.0)) as i32);
                let was = walk.slots[i as usize].input;
                let mut d = [r.next(3) as i32 - 1, aim[0], aim[1], r.next(4) as i32 / 3, 0, r.next(3) as i32 / 2];
                (0..6).for_each(|n| d[n] -= was[n]);
                d[4] = r.next(2) as i32;
                say(&mut o, &mut walk, Chunk::new(INPUT, i, &d));
                tees.changed(i as usize, &walk.slots[i as usize]);
            }
        }
        // The end
        o.push(64);
        o
    }

    /// Every machine and every build has to pack the same, or it cannot read what
    /// another one packed. Random bits behind the start of a recording mean tees that
    /// do anything the model can say, between `played` and `wild` ones.
    #[test]
    fn the_format_stays_as_it_is() {
        let (log, p) = model::pack(&room(), &played(99)[START.len()..], Walk::new());
        let (p, mut r, mut d) = (p.unwrap(), Random(1), [&played(8000)[..], &wild(11, 2000)[START.len()..]].concat());
        for _ in 0..200 {
            let random = (0..12000).map(|_| r.next(256) as u8);
            let bits: Vec<u8> = p[..p.len() / 8 * 4].iter().copied().chain(random).collect();
            // None when they mean what no recording can say
            d.extend(model::unpack(&room(), &log, &bits, 12000).unwrap_or_default());
        }
        let p = packed(&d, Some(&room()), 1, 1 << 16);
        assert!(unpacked(&p, 1).unwrap() == d);
        assert_eq!((d.len(), p.len(), hash(&p)), (2413611, 441196, 1830537108));
        // zstd may pack another way one day, but has to return the same
        let (log, columns) = fast::sort(&mut &d[START.len()..], &mut Walk::new(), Default::default());
        assert_eq!((hash(&log), hash(&columns.0.concat())), (1097388613, 2587731335));
    }
}
