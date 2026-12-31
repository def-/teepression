# teepression

![Four sad tees squeezed into a box](logo.svg)

Compression algorithm for teehistorian files, has a simplified Teeworlds
physics model to predict the next tee position, as well as the map file.
Differences to the expected movements are stored explicitly.

Example:

    teepression -m "Kobra 4.map" < recording.teehistorian > recording.teepression

Specify the map file via `-m` for better compression. `-T 4` uses four threads for example. `--fast` trades off file size for faster compression/decompression, see below table and graph. `--paranoid` unpacks each part again while packing and compares it before it is written.

When unpacking (`-d`), `-r 500000000:510000000` returns only these bytes of the
recording. `-l` returns only the log.

Everything in this repository except the above part is LLM-written.

| | Compression | Decompression | Compress + decompress | Size |
|---|---:|---:|---:|---:|
| zstd --fast=10 | 371 MB/s | **711 MB/s** | **244 MB/s** | 72.0 % |
| **teepression --fast** | **400 MB/s** | 606 MB/s | 241 MB/s | 18.8 % |
| lz4 -1 | 249 MB/s | 630 MB/s | 178 MB/s | 57.8 % |
| zstd --fast | 242 MB/s | 603 MB/s | 173 MB/s | 52.5 % |
| zstd -1 | 221 MB/s | 565 MB/s | 159 MB/s | 39.7 % |
| zstd -3 | 135 MB/s | 512 MB/s | 107 MB/s | 38.2 % |
| xz -0 | 16.2 MB/s | 69 MB/s | 13.1 MB/s | 34.8 % |
| bzip2 -9 | 15.3 MB/s | 25.7 MB/s | 9.6 MB/s | 33.6 % |
| **teepression** | 7.3 MB/s | 9.3 MB/s | 4.1 MB/s | **8.1 %** |
| zstd -19 | 2.0 MB/s | 401 MB/s | 2.0 MB/s | 32.2 % |
| gzip -9 | 1.7 MB/s | 189 MB/s | 1.7 MB/s | 36.5 % |
| xz -9e | 1.6 MB/s | 70 MB/s | 1.6 MB/s | 27.5 % |

![How many times smaller the recordings get against the speed of compressing and then decompressing them: 12.3 times with teepression, 5.3 with teepression --fast, 1.4 to 3.6 with the others](perf.svg)

Measured on an Intel N100.

## How it works

In short. [FORMAT.md](FORMAT.md) has more, and says what the bytes of a file mean.

A recording says for each tick how far each tee moved and what its player pressed.
Both can mostly be foretold. `tees.rs` knows the physics of the server and says where
a tee goes next, `inputs.rs` how players use keys and mouse, and `map.rs` what is in the
way. What really happened is then stored by how likely it was (`coder.rs`): next to
nothing if the guess was right, a few bits if not. The unpacker makes the same guesses
and corrects them the same way. `model.rs` puts this together. Any other chunk goes to
the log as it was, which is packed as text, by what came after the same bytes before.
`lib.rs` cuts the recording into blocks of 16 MB, each with its log, that can be unpacked
with nothing else than the map.

With `--fast` there is no model and no map (`fast.rs`). A block is sorted into columns
instead: who moved, how much further than the last time, who typed, which keys and where
to. Each of those is one byte in nearly all cases, and zstd packs the columns and the log.
In most columns it looks for no matches, which is faster and smaller. Blocks are of 1 MB,
which stay in the cache. `-r` and `-l` are the same, and `-d` sees from the file which one
it is.

Of 100 moves the physics foretells 98 exactly. Among what it does not know are
weapons other than the hammer, doors, draggers, solo tees and other tunings. All moves
together are only 4 % of a packed recording, so knowing these too would save 2 % at most.
The rest is mostly what players do with their mouse and keys.

## Why nothing is lost

For any input, whether it is a recording or not, what comes out is what went in,
byte by byte. This follows from five steps:

1. **Parts.** `pack` puts each byte of the input into exactly one part, in order, and only
   stops at its end. Such a part is a block if the model returned exactly its bytes while
   it packed them (`pack` in `model.rs`), and text if not. So a wrong guess, or even a
   mistake in the physics, costs space and never data. Text has to come back the same way
   (`pack_text`), or nothing is packed. The other parts are what the model needs to know,
   the map and the log of each block, and they are compared like that too.
2. **The unpacker returns what the packer returned.** Both run the same function,
   `code` in `model.rs`, or `code_text` for text and logs. All it learns of the data,
   besides the length, the log and the map, are the answers of the coder. The data itself
   is wrapped in `Given`, which only `coder.rs` can open: model code that looks inside
   does not compile. So as long as the coder gives the same answers in both directions,
   the function does and returns the same.
3. **The coder gives the same answers.** For every state from 2^31 to 2^63, all shares
   that are in order and every symbol that has one, `find` returns the symbol that was
   packed, and `take` restores the state that `put` started from. The model checker
   [Kani](https://github.com/model-checking/kani) proves this on the code itself
   (`cargo kani -Z stubbing`). As `put` also stays in that range, and the unpacker starts
   with the last state of the packer, it meets the same states in reverse, and with them
   the whole row of symbols. The shares are the same too, because they follow from the
   answers before.
4. **Every symbol has a share, and they are in order.** The tests go through all values and
   counts there are, and through a million of the weights there can be.
5. **Every machine computes the same.** The model uses integers and floats with
   `+ - * /`, square roots, rounding and comparisons, which IEEE 754 and Rust define to
   the last bit (but for i586 targets), and no sine or power, which each library rounds in
   its own way. Rust leaves open which zero `min` and `max` return for `0` and `-0`, but
   nothing in the model depends on it.

With `--fast` nothing is foretold. `sort` takes a chunk apart only if `merge` writes the
same bytes from its numbers, and any other goes to the log as it was. This rests on those
two, on zstd, and on a test that damages recordings in thousands of ways and unpacks all
that `sort` took from them.

`--paranoid` trusts none of this, nor the machine it runs on, in both modes: each part is
unpacked by the code that reads the file later and compared with what it was made from. A
difference is an error, and nothing more is written.

`src/proof.rs` has what steps 2 to 4 refer to, and tests that pack random recordings
no server would write, cut them off anywhere and damage them (`cargo test --release`).

## License

zlib, see [LICENSE](LICENSE).
