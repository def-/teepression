//! Packs teehistorian files, the recordings of DDNet servers. The README tells
//! how, and why what comes out is what went in.
#![forbid(unsafe_code)]

mod coder;
mod fast;
mod inputs;
mod map;
mod model;
#[cfg(any(test, kani))]
mod proof;
mod recording;
mod tees;

pub use map::Map;
use recording::{Chunk, Walk};
use std::collections::{BTreeMap, VecDeque};
use std::io::{self, BufRead, Read, Seek, SeekFrom, Write};
use std::mem::{replace, swap, take};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::thread::{JoinHandle, ScopedJoinHandle};

/// The format. Then come parts, each behind its head: the kind, the length and
/// checksum of what was packed, and the length of what it became. At the end all
/// heads come once more, and their number and checksum. Those between the parts are
/// for a file that lost its end.
const MAGIC: &[u8; 8] = b"teepack4"; // its first name, which archived files have
/// The same for `pack_fast`, without a map
const FAST: &[u8; 8] = b"teepresF";
const HEAD: usize = 13;
/// The map, for the model alone, always the first part
const MAP: u8 = b'M';
/// The header, or anything else the model cannot say
const TEXT: u8 = b'T';
/// The chunks the model does not say in the block that comes next
const LOG: u8 = b'L';
/// Chunks, coded by the model
const BLOCK: u8 = b'B';
/// No part is longer. One that says so would take all memory.
const MOST: usize = 1 << 28;

fn bad(s: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, s)
}

fn part(kind: u8, d: &[u8], packed: &[u8]) -> Vec<u8> {
    [&[kind], &[d.len() as u32, crc32fast::hash(d), packed.len() as u32].map(u32::to_le_bytes).concat()[..], packed].concat()
}

fn text(kind: u8, d: &[u8], fast: bool, space: &mut fast::Space) -> Vec<u8> {
    part(kind, d, &if fast { fast::pack_text(d, space) } else { model::pack_text(d) })
}

/// Packs a recording, or anything else, which gets smaller with the map it was
/// played on.
pub fn pack(input: impl Read, output: &mut impl Write, map: &Map, threads: usize, paranoid: bool) -> io::Result<()> {
    pack_blocks(input, output, Some(map), threads, 16 << 20, paranoid)
}

/// Packs as fast as the fast levels of zstd do. What it returns is more than twice as
/// large. The blocks are small for the cache.
pub fn pack_fast(input: impl Read, output: &mut impl Write, threads: usize, paranoid: bool) -> io::Result<()> {
    pack_blocks(input, output, None, threads, 1 << 20, paranoid)
}

/// A block while it is packed. Its memory is for a later one too.
#[derive(Default)]
struct Job {
    d: Vec<u8>,
    sorted: fast::Sorted,
    space: fast::Space,
}

/// The parts a block became
type Packed = (io::Result<Vec<Vec<u8>>>, Job);

/// Whether a reader gets from a part what it was made from. A block needs its log for that.
fn comes_back(part: &[u8], d: &[u8], map: Option<&Map>, log: &[u8]) -> bool {
    let int = |at: usize| u32::from_le_bytes(part[at..at + 4].try_into().unwrap());
    let (head, packed) = (Part { kind: part[0], len: int(1) as usize, crc: int(5), packed: 0, at: 0, from: 0, to: 0 }, &part[HEAD..]);
    match map {
        Some(map) if head.kind == MAP => model::unpack_map(packed).is_some_and(|m| m == *map && crc32fast::hash(d) == head.crc),
        _ => unpack(head, packed, map.is_none(), map.unwrap_or(&Map::default()), log, &mut Default::default()).is_ok_and(|o| o == d),
    }
}

fn pack_blocks(
    mut input: impl Read, output: &mut impl Write, map: Option<&Map>, threads: usize, size: usize, paranoid: bool,
) -> io::Result<()> {
    let fast = map.is_none();
    // With `paranoid` a part is unpacked again before it is written
    let checked = move |part: Vec<u8>, d: &[u8], log: &[u8]| match !paranoid || comes_back(&part, d, map, log) {
        true => Ok(part),
        false => Err(bad("paranoid: a part does not unpack to what it was packed from")),
    };
    output.write_all(if fast { FAST } else { MAGIC })?;
    let mut heads = Vec::new();
    let mut write = |part: Vec<u8>| {
        heads.extend_from_slice(&part[..HEAD]);
        output.write_all(&part)
    };
    if let Some(map) = map {
        write(checked(part(MAP, map.tiles.as_flattened(), &model::pack_map(map)), map.tiles.as_flattened(), &[])?)?;
    }
    let mut buf = Vec::new();
    let mut fill = |buf: &mut Vec<u8>| input.by_ref().take(size.saturating_sub(buf.len()) as u64).read_to_end(buf);
    fill(&mut buf)?;
    // Sixteen bytes that name the format, then text up to a zero
    let head = buf.iter().skip(16).position(|&b| b == 0).map_or(0, |n| n + 17);
    write(checked(text(TEXT, &buf[..head], fast, &mut Default::default()), &buf[..head], &[])?)?;
    buf.drain(..head);
    let (mut walk, mut chunks) = (Walk::new(), head > 0);
    std::thread::scope(|s| {
        let mut finish = |job: Result<Packed, ScopedJoinHandle<Packed>>| {
            let (parts, job) = job.unwrap_or_else(|job| job.join().expect("a panic was printed"));
            parts?.into_iter().try_for_each(&mut write).map(|_| job)
        };
        let mut jobs = VecDeque::new();
        while fill(&mut buf)? > 0 || !buf.is_empty() {
            let mut job = if jobs.len() < threads.max(1) { Job::default() } else { finish(jobs.pop_front().unwrap())? };
            let (from, mut rest) = (walk.clone(), &buf[..]);
            // Fast enough to do it here. It leaves no chunk for what comes next.
            if chunks && fast {
                job.sorted = fast::sort(&mut rest, &mut walk, job.sorted);
            }
            while chunks && let Some((k, _)) = Chunk::read(&mut rest) {
                walk.follow(&k);
            }
            // Behind something else nothing is taken for a chunk
            chunks = rest.len() < buf.len();
            let end = buf.len() - if chunks { rest.len() } else { 0 };
            job.d.clear();
            job.d.extend(&buf[end..]);
            buf.truncate(end);
            swap(&mut buf, &mut job.d);
            let pack = move || {
                let Job { d, sorted, space } = &mut job;
                let (log, packed) = match map {
                    Some(map) if chunks => model::pack(map, d, from),
                    None if chunks => (take(&mut sorted.0), Some(fast::pack(&sorted.1, space))),
                    _ => Default::default(),
                };
                let parts = match packed {
                    Some(p) => vec![checked(text(LOG, &log, fast, space), &log, &[]), checked(part(BLOCK, d, &p), d, &log)],
                    None => vec![checked(text(TEXT, d, fast, space), d, &[])],
                };
                (parts.into_iter().collect(), job)
            };
            jobs.push_back(if threads > 1 { Err(s.spawn(pack)) } else { Ok(pack()) });
        }
        jobs.into_iter().try_for_each(|job| finish(job).map(drop))
    })?;
    let sums = [(heads.len() / HEAD) as u32, crc32fast::hash(&heads)].map(u32::to_le_bytes).concat();
    output.write_all(&[heads, sums].concat())?;
    output.flush()
}

#[derive(Clone, Copy)]
struct Part {
    kind: u8,
    len: usize,
    crc: u32,
    packed: u64,
    /// Where it is in the file, and where it begins and ends in what is read
    at: u64,
    from: u64,
    to: u64,
}

/// Reads what was packed as if it was not, from anywhere.
pub struct Reader<R> {
    input: R,
    fast: bool,
    parts: Vec<Part>,
    map: Option<Arc<Map>>,
    at: u64,
    /// The part `at` was in last, and those that are unpacked in advance
    now: (usize, fast::Space),
    ahead: BTreeMap<usize, JoinHandle<io::Result<fast::Space>>>,
    threads: usize,
}

fn unpack(part: Part, d: &[u8], fast: bool, map: &Map, log: &[u8], space: &mut fast::Space) -> io::Result<Vec<u8>> {
    let o = match (part.kind, fast) {
        (BLOCK, false) => model::unpack(map, log, d, part.len),
        (BLOCK, true) => fast::unpack(log, d, part.len, space),
        (_, false) => Some(model::unpack_text(d, part.len)),
        (_, true) => fast::unpack_text(d, part.len, space),
    };
    o.filter(|o| o.len() == part.len && crc32fast::hash(o) == part.crc).ok_or_else(|| bad("damaged"))
}

impl<R: Read + Seek> Reader<R> {
    /// The recording, of which so many blocks are unpacked at once.
    pub fn new(input: R, threads: usize) -> io::Result<Self> {
        Self::open(input, &[TEXT, BLOCK], threads.clamp(1, 1 << 10))
    }

    /// The recording without what the model says, which are most moves and inputs.
    /// It has the same ticks, and takes next to no time to read.
    pub fn log(input: R) -> io::Result<Self> {
        Self::open(input, &[TEXT, LOG], 1)
    }

    fn open(mut input: R, kinds: &[u8], threads: usize) -> io::Result<Self> {
        let mut read = |from: SeekFrom, len: usize| {
            let (at, mut d) = (input.seek(from)?, vec![0; len]);
            input.read_exact(&mut d).map(|_| (at, d))
        };
        let int = |d: &[u8], at: usize| u32::from_le_bytes(d[at..at + 4].try_into().unwrap());
        let fast = match read(SeekFrom::Start(0), 8)?.1.as_array() {
            Some(MAGIC) => false,
            Some(FAST) => true,
            _ => return Err(bad("not packed by this version of teepression")),
        };
        let (end, sums) = read(SeekFrom::End(-8), 8)?;
        let (n, sum) = (int(&sums, 0) as usize, int(&sums, 4));
        let table = end.checked_sub((n * HEAD) as u64).ok_or_else(|| bad("cut off"))?;
        let heads = read(SeekFrom::Start(table), n * HEAD)?.1;
        let (mut at, mut from, mut parts) = (8, 0, Vec::new());
        for head in heads.chunks(HEAD) {
            let (kind, len, crc, packed) = (head[0], int(head, 1) as usize, int(head, 5), int(head, 9) as u64);
            at += HEAD as u64;
            let to = from + if kinds.contains(&kind) { len as u64 } else { 0 };
            parts.push(Part { kind, len, crc, packed, at, from, to });
            (at, from) = (at + packed, to);
        }
        if crc32fast::hash(&heads) != sum || at != table || parts.iter().any(|p| p.len > MOST) {
            return Err(bad("cut off"));
        }
        Ok(Reader { input, fast, parts, map: None, at: 0, now: (usize::MAX, Default::default()), ahead: BTreeMap::new(), threads })
    }

    fn packed(&mut self, n: usize) -> io::Result<(Part, Vec<u8>)> {
        let part = self.parts[n];
        self.input.seek(SeekFrom::Start(part.at))?;
        let mut d = Vec::with_capacity(part.packed as usize);
        self.input.by_ref().take(part.packed).read_to_end(&mut d)?;
        Ok((part, d))
    }

    fn map(&mut self) -> io::Result<Arc<Map>> {
        if self.map.is_none() {
            let (part, d) = self.packed(0)?;
            let map = model::unpack_map(&d).filter(|m| crc32fast::hash(m.tiles.as_flattened()) == part.crc);
            self.map = Some(Arc::new(map.ok_or_else(|| bad("damaged"))?));
        }
        Ok(self.map.clone().unwrap())
    }

    /// What unpacks a part, in the memory of the one before.
    fn job(&mut self, n: usize) -> io::Result<Box<dyn FnOnce() -> io::Result<fast::Space> + Send>> {
        let ((part, d), fast) = (self.packed(n)?, self.fast);
        let map = if part.kind == BLOCK && !fast { self.map()? } else { Default::default() };
        let log = if part.kind == BLOCK { Some(self.packed(n.saturating_sub(1))?) } else { None };
        let mut space = replace(&mut self.now, (usize::MAX, Default::default())).1;
        Ok(Box::new(move || {
            let log = log.map_or(Ok(Vec::new()), |(part, d)| unpack(part, &d, fast, &map, &[], &mut space))?;
            space.block = unpack(part, &d, fast, &map, &log, &mut space)?;
            Ok(space)
        }))
    }
}

impl<R: Read + Seek> Read for Reader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let len = self.fill_buf()?.read(buf)?;
        self.consume(len);
        Ok(len)
    }
}

/// Gives all that is left of a block at once, without a copy.
impl<R: Read + Seek> BufRead for Reader<R> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        let n = self.parts.partition_point(|p| p.to <= self.at);
        let Some(&part) = self.parts.get(n) else { return Ok(&[]) };
        if self.now.0 != n {
            // Only who reads on from the end of a block will want more than one. Each
            // has a log before it.
            let last = if part.kind == BLOCK && self.at == part.from { (n + 2 * self.threads - 1).min(self.parts.len()) } else { n + 1 };
            self.ahead.retain(|i, _| (n..last).contains(i));
            let begun = match self.ahead.remove(&n) {
                Some(job) => Ok(job),
                None => Err(self.job(n)?),
            };
            for i in n + 1..last {
                if self.parts[i].from < self.parts[i].to && !self.ahead.contains_key(&i) {
                    // One that fails is tried again when it is read
                    let Ok(job) = self.job(i) else { break };
                    self.ahead.insert(i, std::thread::spawn(job));
                }
            }
            let o = begun.map_or_else(|job| catch_unwind(AssertUnwindSafe(job)), |job| job.join());
            self.now = (n, o.map_err(|_| bad("damaged"))??);
        }
        Ok(&self.now.1.block[(self.at - part.from) as usize..])
    }

    fn consume(&mut self, len: usize) {
        self.at += len as u64;
    }
}

impl<R: Read + Seek> Seek for Reader<R> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let to = match to {
            SeekFrom::Start(v) => Some(v),
            SeekFrom::End(v) => self.parts.last().map_or(0, |p| p.to).checked_add_signed(v),
            SeekFrom::Current(v) => self.at.checked_add_signed(v),
        };
        self.at = to.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "before the beginning"))?;
        Ok(self.at)
    }
}
