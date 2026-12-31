//! Codes numbers by how likely they are. The same model code writes and reads.

/// What is packed. A reader has nothing here, and only this file can look inside:
/// all others see a value when the coder returns it, which it does in both
/// directions. So the compiler checks that no model code can depend on something
/// a reader does not know.
#[derive(Clone, Copy)]
pub struct Given<T>(Option<T>);

impl<T> Given<T> {
    pub const NOTHING: Self = Given(None);

    pub fn new(v: T) -> Self {
        Given(Some(v))
    }

    #[inline]
    pub fn map<U>(self, f: impl Fn(T) -> U) -> Given<U> {
        Given(self.0.map(f))
    }
}

/// Sixteen symbols share 65536 places. This is where the share of each ends.
pub type Ends = [u16; 16];

/// Where the symbols go or come from. A writer returns the one it is given.
pub trait Stream {
    fn symbol(&mut self, ends: &Ends, v: Option<usize>) -> usize;
}

/// The state of the coder (rANS) stays from here to 32 bits above.
pub const LEAST: u64 = 1 << 31;

/// Where the share of a symbol starts, and its size
pub fn share(ends: &Ends, v: usize) -> [u16; 2] {
    // Behind a zero, so that no branch has to guess whether it is the first
    let mut from = [0; 17];
    from[1..].copy_from_slice(ends);
    [from[v], from[v + 1] - from[v]]
}

/// In whose share this is.
#[inline]
pub fn find(ends: &Ends, at: u16) -> usize {
    (ends.iter().map(|&e| (e <= at) as u16).sum::<u16>() as usize).min(15)
}

/// Apart from `put`, so that Kani can take another one that is easier to reason about.
pub fn divide(x: u64, by: u64) -> (u64, u64) {
    (x / by, x % by)
}

/// Puts a symbol on the state, and a word out if there is no room for it.
#[inline]
pub fn put(x: u64, [start, size]: [u16; 2]) -> (u64, Option<u32>) {
    let word = (x >= (size as u64) << 47).then_some(x as u32);
    let (quotient, rest) = divide(if word.is_some() { x >> 32 } else { x }, size as u64);
    ((quotient << 16) + rest + start as u64, word)
}

/// Takes it off again. If the state is then below `LEAST`, there was a word.
#[inline]
pub fn take(x: u64, [start, size]: [u16; 2], word: impl FnOnce() -> u64) -> u64 {
    let x = (x >> 16) * size as u64 + (x as u16 - start) as u64;
    if x < LEAST { x << 32 | word() } else { x }
}

/// What is written last is read first, so all is kept until the end.
#[derive(Default)]
pub struct Writer(Vec<[u16; 2]>);

impl Stream for Writer {
    #[inline]
    fn symbol(&mut self, ends: &Ends, v: Option<usize>) -> usize {
        let v = v.expect("a writer is given all") & 15;
        self.0.push(share(ends, v));
        v
    }
}

impl Writer {
    pub fn finish(self) -> Vec<u8> {
        let (mut x, mut words) = (LEAST, Vec::new());
        for share in self.0.into_iter().rev() {
            let (next, word) = put(x, share);
            x = next;
            words.extend(word);
        }
        words.extend([x as u32, (x >> 32) as u32]);
        words.iter().rev().flat_map(|w| w.to_le_bytes()).collect()
    }
}

pub struct Reader<'a> {
    x: u64,
    words: std::slice::Iter<'a, [u8; 4]>,
}

impl<'a> Reader<'a> {
    pub fn new(d: &'a [u8]) -> Self {
        let mut r = Reader { x: 0, words: d.as_chunks().0.iter() };
        r.x = r.word() << 32 | r.word();
        r
    }

    /// Zeros behind the end: damage shows in the checksum, not in a crash.
    #[inline]
    fn word(&mut self) -> u64 {
        self.words.next().map_or(0, |w| u32::from_le_bytes(*w) as u64)
    }
}

impl Stream for Reader<'_> {
    #[inline(always)]
    fn symbol(&mut self, ends: &Ends, _: Option<usize>) -> usize {
        let v = find(ends, self.x as u16);
        self.x = take(self.x, share(ends, v), || self.word());
        v
    }
}

/// What was seen in one situation: `Ends`, but the last place counts how often.
/// Aligned, so that none lies across two cache lines.
#[derive(Clone, Copy)]
#[repr(align(32))]
struct Line(Ends);

/// How much the lines of a question are trusted: the weights, and what `parts`
/// makes of them, so that nobody has to wait for it. `whole` has the same as whole
/// numbers of 16 bits, and above them for how many lines it is.
#[derive(Clone, Copy)]
#[repr(align(32))]
struct Trust {
    w: [f32; 3],
    now: [f32; 3],
    whole: u64,
}

impl Trust {
    fn set<const N: usize>(&mut self) {
        let now = parts::<N>(std::array::from_fn(|n| self.w[n]));
        self.now[..N].copy_from_slice(&now);
        self.whole = now.iter().rev().fold(N as u64, |s, &w| s << 16 | w as u16 as u64);
    }

    /// Moves the weights towards the lines that gave the symbol that came a larger
    /// share, and all towards what they gave it together: above 0, so that no weight
    /// gets lost.
    fn learn<const N: usize>(&mut self, share: [u16; 3]) {
        let (now, hit) = (self.now, share.map(|s| s as f32 + 1.0));
        let mean = (0..N).fold(0.0, |s, n| s + now[n] * hit[n]) * (TRUST / 65535.0);
        for n in 0..N {
            self.w[n] = now[n] * (mean + hit[n]) + mean;
        }
        self.set::<N>();
    }
}

/// Beyond this many times a situation counts and adapts as if seen so often.
pub const ENOUGH: usize = 60;
/// How far shares move after n times, in 1/65536
const RATE: [u16; 64] = {
    let mut r = [0; 64];
    let mut n = 0;
    while n < 64 {
        r[n] = (655360 / (10 * n + 16)) as u16;
        n += 1;
    }
    r
};
/// All bits for the shares from a symbol on, which go up when it comes
const UP: [Ends; 16] = {
    let mut up = [[0; 16]; 16];
    let mut i = 0;
    while i < 256 {
        up[i / 16][i % 16] = if i % 16 >= i / 16 && i % 16 < 15 { 65535 } else { 0 };
        i += 1;
    }
    up
};
/// The last place alone
const LAST: Ends = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 65535];
/// How many symbols the weights remember
const TRUST: f32 = 16.0;

/// The same share for each of `n` bits.
pub fn even(n: usize) -> Ends {
    std::array::from_fn(|i| ((i + 1) << (16 - n)).min(65535) as u16)
}

/// A line that has seen nothing
pub const UNSEEN: Ends = [4096, 8192, 12288, 16384, 20480, 24576, 28672, 32768, 36864, 40960, 45056, 49152, 53248, 57344, 61440, 0];

pub struct Coder<S> {
    pub stream: S,
    lines: Box<[Line; 1 << 20]>,
    /// For every question and by how often each of its situations was seen
    weights: Box<[Trust; 1 << 12]>,
    /// What the last symbol leaves to the next one, so that neither waits for the
    /// other: which weights learn, for how many lines, and the share each gave it
    late: (usize, usize, [u16; 3]),
}

fn high(a: u16, b: u16) -> u16 {
    ((a as u32 * b as u32) >> 16) as u16
}

/// Weights that together are 65535. Rounded down they are never more, as rounding
/// errors add less than 1.
pub fn parts<const N: usize>(w: [f32; N]) -> [f32; N] {
    let all = 65535.0 / w.iter().sum::<f32>();
    w.map(|w| w * all)
}

/// A mix of lines in which every symbol has a share of at least 4. This and
/// `learn` treat all places alike, so that the compiler does them at once.
#[inline]
pub fn mix<const N: usize>(lines: [&Ends; N], w: [u16; N]) -> Ends {
    std::array::from_fn(|i| {
        // Never more than 65535, as the weights are parts of it
        let sum = (0..N).fold(0u16, |s, n| s.saturating_add(high(lines[n][i], w[n])));
        (high(sum, 65472) + 4 * (i as u16 + 1)) | LAST[i]
    })
}

/// Moves the shares towards the symbol that came, the less the more were seen.
#[inline(always)]
pub fn learn(line: &mut Ends, v: usize) {
    let n = line[15] as usize;
    let (rate, up, more) = (RATE[n & 63], &UP[v & 15], (n < ENOUGH) as u16);
    for i in 0..16 {
        // Up is down for the distance to the other end. The count is too small
        // for `high` to change it.
        let by = (high(line[i] ^ up[i], rate) ^ up[i]).wrapping_sub(up[i]);
        line[i] = line[i].wrapping_sub(by).wrapping_add(LAST[i] & more);
    }
}

/// How many bits a number has
pub fn bits(v: i64) -> i64 {
    64 - v.unsigned_abs().leading_zeros() as i64
}

/// The name of a situation, its last bits the question. With other bits flipped it
/// names one of its own.
#[inline]
pub fn key<const N: usize>(parts: [i64; N]) -> u64 {
    let name = parts.iter().fold(1u64, |h, &p| h.wrapping_add(p as u64).wrapping_mul(0x9E3779B97F4A7C15));
    name & !63 | parts[0] as u64 & 63
}

impl<S: Stream> Coder<S> {
    pub fn new(stream: S) -> Self {
        let trust = Trust { w: [1.0; 3], now: [0.0; 3], whole: 0 };
        let (lines, weights) = (vec![Line(UNSEEN); 1 << 20].try_into().ok().unwrap(), vec![trust; 1 << 12].try_into().ok().unwrap());
        Coder { stream, lines, weights, late: (0, 0, [0; 3]) }
    }

    /// One of sixteen, by what came in situations like this.
    #[inline]
    pub fn symbol<const N: usize>(&mut self, keys: [u64; N], v: Given<usize>) -> usize {
        match std::mem::take(&mut self.late) {
            (i, 2, share) => self.weights[i & 0xFFF].learn::<2>(share),
            (i, 3, share) => self.weights[i & 0xFFF].learn::<3>(share),
            _ => {}
        }
        let at = keys.map(|k| (k.wrapping_mul(0xD6E8FEB86659FD93) >> 44) as usize);
        let seen = at.iter().rev().fold(keys[0] as usize & 63, |s, &a| s << 2 | bits(self.lines[a].0[15] as i64) as usize >> 1);
        let t = &mut self.weights[seen & 0xFFF];
        if t.whole >> (16 * N) != N as u64 {
            t.set::<N>();
        }
        let whole = t.whole;
        let v = self.stream.symbol(&mix(at.map(|a| &self.lines[a].0), std::array::from_fn(|n| (whole >> (16 * n)) as u16)), v.0);
        if N > 1 {
            // Without a branch, as in `share`
            let (mut share, first, before) = ([0; 3], v == 0, v.saturating_sub(1));
            for n in 0..N {
                let line = &self.lines[at[n]].0;
                share[n] = (line[v] | LAST[v]) - if first { 0 } else { line[before] };
            }
            self.late = (seen, N, share);
        }
        for a in at {
            learn(&mut self.lines[a].0, v);
        }
        v
    }

    #[inline]
    pub fn flag<const N: usize>(&mut self, keys: [u64; N], v: Given<bool>) -> bool {
        self.symbol(keys, v.map(|v| v as usize)) != 0
    }

    /// Up to four bits nothing is known of.
    fn plain(&mut self, n: usize, v: Given<usize>) -> usize {
        self.stream.symbol(&even(n), v.0)
    }

    /// Any number: sign and length, then its first bits and its last ones, both by
    /// `who` says it. Many a mouse moves by an even number of pixels only.
    #[inline]
    pub fn number<const N: usize>(&mut self, keys: [u64; N], who: i64, v: Given<i64>) -> i64 {
        // 8 is zero, below are the negative numbers of up to seven bits, above
        // the positive ones, 0 is any longer one
        let kind = self.symbol(keys, v.map(|v| if bits(v) > 7 { 0 } else { (8 + bits(v) * v.signum()) as usize }));
        let (mut negative, mut n) = (kind < 8, kind.abs_diff(8));
        if kind == 0 {
            let long = self.symbol(keys.map(|k| k ^ 1), v.map(|v| (bits(v) as usize - 8).min(7) | ((v < 0) as usize) << 3));
            (negative, n) = (long > 7, 8 + (long & 7));
            if n == 15 {
                let less = v.map(|v| bits(v) as usize - 1);
                n = (self.plain(3, less.map(|n| n >> 3)) << 3 | self.plain(3, less.map(|n| n & 7))) + 1;
            }
        }
        if n == 0 {
            return 0;
        }
        // All numbers of a kind have similar first bits. Not 0, as that flips nothing.
        let (kind, size) = (kind as u64 + 2, n as i64);
        let (mut r, mut left) = (1, n - 1);
        while left > 0 {
            let k = left.min(4);
            left -= k;
            let next = v.map(|v| (v.unsigned_abs() >> left) as usize & ((1 << k) - 1));
            let next = if r == 1 {
                self.symbol([key([33, who, size]), keys[N - 1] ^ kind << 40, kind], next)
            } else if left > 0 {
                self.plain(k, next)
            } else {
                self.symbol([key([34, who, size]), key([35, who, size, r]), key([36, size])], next)
            };
            r = r << k | next as i64;
        }
        if negative { r.wrapping_neg() } else { r }
    }
}
