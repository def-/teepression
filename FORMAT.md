# The format

A packed recording is a file of parts. What is in them depends on the mode:

- The **normal mode** foretells what comes next with a model of the game, and stores how
  wrong that was. A recording gets 12 to 14 times smaller.
- **`--fast`** sorts a recording into columns that zstd packs well. It gets 5 to 6 times
  smaller, 50 times as fast.

[The file](#the-file), [what a recording is](#what-a-recording-is) and [the log](#the-log)
are the same for both. Then come the [normal mode](#the-normal-mode) and
[`--fast`](#--fast).

Numbers are little-endian. Bits are counted from the lowest one, which is bit 0. In the
formulas `x >> n` is x / 2^n rounded down, `xor` flips the bits that are set in the second
number, and `2^n` is a power.

## The file

```
8 bytes    teepack4 for the normal mode, teepresF for --fast
parts      each one a head of 13 bytes, and what was packed
table      the heads of all parts once more, one behind the other
4 bytes    how many parts there are
4 bytes    CRC-32 of the table
```

A head says what the part is:

| Bytes | |
|---:|---|
| 1 | kind: `M`, `T`, `L` or `B` |
| 4 | length of what it unpacks to, at most 2^28 |
| 4 | CRC-32 (the one of zlib) of what it unpacks to |
| 4 | length of what was packed, which comes behind the head |

| Kind | Unpacks to |
|---|---|
| `M` | The [map](#the-map), eight bytes for each tile. Only in the normal mode, always the first part, and a single empty tile if no map was given. |
| `T` | Bytes of the recording |
| `L` | The [log](#the-log) of the block that comes next |
| `B` | A block of the recording. Takes the log before it to unpack, and in the normal mode the map. |

What all `T` and `B` unpack to, one behind the other, is the recording. The first `T` is its
header, or empty if it has none. Then come the blocks, each an `L` and a `B`. A block is whole
chunks, of at most 16 MB, or 1 MB with `--fast`. One that the model of the normal mode fails on
becomes a single `T` instead, and so does everything from the first byte on that is no chunk,
again in pieces of that size.

**To read a file**, take the last 8 bytes, then the table, and add up the lengths in it, with 13
more for each head. This says where each part is in the file and in the recording. So the file
has to be one that can be read from anywhere, and not a pipe. No block needs another one: a
range of the recording takes only the blocks it lies in, and many can be packed or unpacked at
once.

**Damage** shows in the checksums. In a block or its log it costs that block, and in the map all
blocks. If the table is damaged, or the file has lost its end, the heads between the parts say
the same once more. `teepression` itself does not use them.

**The first 8 bytes change** whenever older files could not be read any more. In the normal
mode any change of what the model foretells does that, even a better guess. A test packs a
recording and compares the checksums of the files, so that this is noticed.

## What a recording is

Only what the rest needs. DDNet writes them in
[teehistorian.cpp](https://github.com/ddnet/ddnet/blob/master/src/game/server/teehistorian.cpp).

The **header** is 16 bytes that name the format, then JSON, then a zero. Chunks follow. Only the
zero matters here, the first one behind the 16 bytes.

An **int** has 1 to 5 bytes. The first one has the lowest 6 bits of the number, bit 6 if it is
negative, and bit 7 if another byte comes. The others have 7 bits each, and bit 7 again, but of
the fifth only the lowest 4 bits count, and the int ends there. For a negative number v it is
-v - 1 that is stored.

A **chunk** begins with an int. If that is not negative, it is a client and the chunk is a move.
Else it is minus the kind of the chunk:

| Kind | Chunk | Behind the kind |
|---:|---|---|
| | move | how far it moved in x and y |
| 1 | end | |
| 2 | skip | a number of ticks |
| 3 | new tee | client, x, y |
| 4 | tee gone | client |
| 5 | input | client, and how much each of ten numbers changed |
| 6 | first input | client, and the ten numbers |
| 7 | message | client, n, n bytes |
| 8 | join | client |
| 9 | drop | client, text |
| 10 | command | client, flags, text, n, n texts |
| 11 | extension | 16 bytes that name it, n, n bytes |

All of these are ints but for the bytes and the texts. A text ends with a zero. With a negative n
a command has no texts, and a message or an extension is no chunk.

The ten numbers are direction, aim x, aim y, jump, fire, hook, flags, wanted weapon, next
weapon and previous weapon.

A **tick** has no chunk of its own. It lists who moved, came or went, by client, and then the
inputs. So a new one begins with each skip, and with each move, new tee or tee gone whose
client is not above the last one of these in the tick, or -1 if there was none. Only clients from
0 to 255 count as that last one. A skip of n goes on by n + 1 ticks, and by one if n is negative.

## The log

The chunks that the block does not say itself: messages, who comes and goes, first inputs and
anything odd, all as they are in the recording. Skips between them put each one into its tick,
and one at the end goes on to the last tick of the block. In a log nothing else begins a tick.
What all `T` and `L` unpack to is a recording too, without most moves and inputs. That is what
`-l` returns.

When a block is put together, these skips are left out. They are all those that are not
negative and as short as an int can be. Any other skip in a log is one of the recording.

## The normal mode

The packer and the unpacker walk through a block the same way and ask the same questions. Does
this tee go where the physics says? When does this player press something next? How far does
the crosshair move? Each answer is coded by how likely it was. Then both know it, and go on
from there. An answer that had 99 % costs 0.015 bits, and one that had 1 % costs 6.6.

In twelve random recordings from 2021 to 2026, 82 MB that become 6.0 MB, it goes to:

| | Share of the file | That is |
|---|---:|---|
| Where players aim | 63.6 % | 8.9 bits for each input |
| When their next input comes | 17.0 % | 2.4 bits for each input |
| What keys they press | 8.5 % | 1.2 bits for each input |
| Log and header | 6.7 % | 0.3 bits for each byte |
| Where tees move | 3.4 % | 0.2 bits for each move |
| The map | 0.4 % | |
| All else | 0.4 % | |

In the recordings an input takes 98 bits and a move 24. So the physics makes moves nearly free,
and what is left is what people do with their hands.

The rest of this chapter goes from the bottom up: [symbols](#symbols), [how likely they
are](#how-likely-a-symbol-is), [numbers](#numbers), [text](#text), [the map](#the-map) and
[a block](#a-block). Up to the map it says all that a reader needs to know. For a block it says
how it works. There the code is what defines the format, as each of its guesses is part of it.

### Symbols

All answers are made of **symbols**, numbers from 0 to 15. The coder has 65536 places and gives
each symbol a share of them, the larger the more likely it is. Symbol v has the places from
`end[v - 1]`, or 0, up to below `end[v]`. The last end is 65535, so the last place is never used.

The coder is [rANS](https://en.wikipedia.org/wiki/Asymmetric_numeral_systems). A packed part is
a row of words of 32 bits. The state has 64 bits, and begins as the first word * 2^32 + the
second. This reads a symbol:

```
place = state mod 2^16
v     = how many of the 16 ends are not above place, at most 15
state = (state >> 16) * (end[v] - start) + place - start        start is end[v - 1], or 0
if state < 2^31: state = state * 2^32 + the next word           0 if there is none
```

The packer does the reverse. It has to write first what is read last, so it keeps the shares
of all symbols until the end of the part, and begins with the state 2^31. So that is also what a
reader has at the end, and no word is left then. Each part has a coder of its own.

### How likely a symbol is

This is learned on the way, from what came in the same **situation** before. Each question has
up to three situations at once: what this player did lately, say, and what all players do who
move that fast. Each remembers how often which symbol came. The three are mixed, by how well
they foretold this question until now.

**The name of a situation** is a row of integers, of which the first one says what the question
is. A key of 64 bits is made of them:

```
key = 1
for each p: key = (key + p) * 0x9E3779B97F4A7C15 mod 2^64
the lowest 6 bits of key become those of the first p
```

Negative integers are taken mod 2^64 too. What a situation remembers is in one of 2^20
**lines**, the one with the number `(key * 0xD6E8FEB86659FD93 mod 2^64) >> 44`. Those that meet in
a line share it, and if two of a single symbol do, it learns twice.

From here on `(51, a, b)` is the key that is made of these integers, and `(51)` the one that is
made of 51 alone. `key xor 1` is the key of a second question in the same situation.

A line has 15 ends of 16 bits, at first 4096, 8192, 12288 and so on, and how many symbols it
has `seen`, at first 0.

**The weights** of the lines are three floats w of 32 bits, at first 1. There are 2^12 sets of
them. Which one is used depends on the question and on how much the N lines have seen. `much[n]`
is 0 if line n has seen less than 2 symbols, 1 below 8, 2 below 32, and else 3:

```
set = the lowest 6 bits of the first key
for n from N - 1 down to 0: set = set * 4 + much[n]
p[n] = w[n] * (65535 / (w[0] + ... + w[N - 1]))
```

**The mix** is what the symbol is coded with. Its last step gives each symbol at least 4
places, so that anything can be said. W[n] is p[n] rounded down.

```
sum    = ((line[0][i] * W[0]) >> 16) + ... + ((line[N - 1][i] * W[N - 1]) >> 16)
end[i] = ((sum * 65472) >> 16) + 4 * (i + 1)        and end[15] = 65535
```

**Then it learns** from the symbol v that came. If there are at least two lines, the weights
move to those that gave it a larger share. `hit[n]` is one more than the share that line n
alone has for v, with 65535 as its last end:

```
m    = (p[0] * hit[0] + ... + p[N - 1] * hit[N - 1]) * (16 / 65535)
w[n] = p[n] * (m + hit[n]) + m
```

After that each line moves its ends to v, less so the more it has seen:

```
rate = 655360 / (10 * seen + 16) rounded down
for i from 0 to 14:
    if i < v: line[i] -= (line[i] * rate) >> 16
    else:     line[i] += ((65535 - line[i]) * rate) >> 16
if seen < 60: seen += 1
```

All floats have 32 bits, and each step is rounded, in the order that is written here.

### Numbers

A number takes one to a few symbols. It comes with up to three situations, its `keys`, and with
`who`, which is 0 but for the crosshair of a player. Let n be how many bits it has without its
sign.

1. A symbol by `keys`: 8 for 0, 8 + n if it is positive, 8 - n if it is negative, and 0 if n is
   above 7. Let f be this first symbol.
2. Only if f is 0, a symbol by `keys xor 1`: n - 8 in its lowest 3 bits, at most 7, and 8
   more if it is negative. If those 3 bits are 7, two symbols follow with the upper and the
   lower 3 bits of n - 1. For them all eight have the same share, `end[i]` is the lesser of
   (i + 1) * 2^13 and 65535, and nothing is learned.
3. The bits below the highest one, which is always set. They go from the top, 4 to a symbol, and
   the last one has what is left. Let r be the bits so far, with the highest one.
   - The first symbol is by `(33, who, n)`, `last xor ((f + 2) * 2^40)` and `f + 2`. Here `last` is
     the last of `keys`, and `f + 2` is a key as it is.
   - The last symbol, if it is not the first, is by `(34, who, n)`, `(35, who, n, r)` and
     `(36, n)`.
   - Those between have 4 bits that all have the same share, `end[i]` is the lesser of
     (i + 1) * 2^12 and 65535, and nothing is learned.

### Text

`T` and `L`. Messages and joins repeat themselves, so a text is coded as copies of what came
before, and single bytes between them. A table of 2^18 positions, at first 0, says where the last
three bytes were last. Until all bytes are there:

1. Look up the position `from` in the table, at `(a * 2^16 + b * 2^8 + c) >> 46`. Here a is the
   last byte, b the one before it and c the one before that. At the beginning, when there are
   only two, it is `(a * 2^8 + b) >> 46`, then `(a) >> 46`, and `(0) >> 46` for none. Then put the
   present position there.
2. If `from` is not 0, a symbol by the three keys below, each `xor 32`, says how many of the next
   bytes are the same as those from there on, at most 15. Copy them. `from` goes on by as many.
   If they were 15 and the text is not at its end, do this step again.
3. If the text is not at its end, one byte comes as two symbols: its upper four bits h by the
   three keys, and the lower ones by the keys, each `xor (16 + h)`.

The keys are `(1, x)`, `(2, x, a)` and `(3, a * 2^8 + b)`, or `(3, a)` if there is only one byte
yet. Here x is the byte at `from`. That is also so if `from` is 0, where the text begins. Without
any byte yet, x and a are 0 and the last key is `(3, 0)`.

### The map

For each tile there are eight bytes: what the game layer and the front layer have there, the
force, the greatest speed, the kind and the angle (two bytes, in degrees) of a speedup, and in
which directions it stops tees, with bits 0 to 3 for right, down, left and up. What the model
does not know is 0.

The width w and the height are numbers by `(50)`. Then come all tiles, row by row. Each
different one gets the next number when it first comes, from 0 on, and a tile is that number. What
is around it foretells it. Let t(k) be the number of the tile k places before, or -1 if there is
none or k is 0:

- a number by `(51, t(1), t(w), t(w + 1))`, `(52, t(1), t(w), t(w + 1), t(w - 1), t(2))` and
  `(53, t(1), t(w), t(w + 1), t(w - 1), t(2), t(2w), t(3))`
- if it is a new one, its eight bytes as numbers by `(54, 0)` to `(54, 7)`

Most of a map is empty. So at every 32nd tile, if it is not in the first row and 32 or more are
left, and if the tile before it and the 32 from the one above it on are all the same, a symbol
by `(55)` comes first. It is 1 if the next 32 are the same as well, which are then done. If w is
less than 32, only those w tiles above count.

### A block

First comes what the chunks before have left behind, so that a block needs no other: 3842
numbers, each by `(70, the one before)`, the first by `(70, 0)`:

- 1 if an input (kind 5) came in this tick, or else 0
- the last client that moved, came or went in this tick, or -1
- for each client from 0 to 255: whether there is a tee (1), whether it had a first input (1), its
  team, its place x and y, and the ten numbers of its input

The team is what the last extension `teehistorian-player-team@ddnet.tw` says, which is named
`a111c04e1ea838e090b1d7f993ca0da9` and has two ints, client and team. Nothing is cleared when a
tee goes or a player leaves, and moves and inputs add up (mod 2^32, from -2^31 on) even if there
is no tee and was no first input. Chunks of clients that are not from 0 to 255 change none of
this, but moves, new tees and tees gone below 0 do begin a tick.

Then the walk begins. At each step one of these comes, and the questions are asked in this
order:

1. **A chunk of the log.** Its tick is known, as the log is read before the block. Only in that
   tick there is a question: does it come now?
2. **A move.** All tees are asked for by client, if they move and where to. Most stand still,
   so there is first one question for all that stood still before.
3. **An input.** When the next one of each player comes was asked with the last one. Only if two
   come in the same tick, there is a question who is first.
4. **The next tick**, with a skip or without one.

**Moves** (`tees.rs`). For each tee the physics of the server is computed as far as the
recording tells what it takes: walls, gravity, running, jumps, hooks at walls and tees, tees
that touch, hammers, freeze, speedups and stoppers. What a recording does not tell is how
fast a tee is, only how many whole pixels it moved. So the model keeps the least and the
greatest speed that go with the moves until now, and the likely one between them.

One symbol says which way it went. They are tried in this order, and the first one counts that
leads to where the tee really went:

| | |
|---:|---|
| 0 | as foretold |
| 1 | other tees did not touch or hook it |
| 2 | it was frozen though it did not look like that, or the other way round |
| 3 | it jumped or did not, other than foretold |
| 4 | it was hit by a hammer |
| 5 | those that hook it were computed in another order |
| 6 | the same move as in the last tick |
| 7 | none of these |

If the range of its speed leads to more than one pixel, a second symbol says to which. So with
each move the speed gets known better. After a 7 it says where the tee is now: at one of the
last 15 places where others came out, as tees do that die or take a teleporter, or how far from
where it was foretold.

**Inputs** (`inputs.rs`). For each there are up to five questions:

- **When** the next one comes, by the ticks in which the last ones came, the keys that are
  pressed, how fast the crosshair moves, and who it is.
- **Which keys change.** Then for each **to what**, of 15 usual answers such as 0, 1 or one more
  than before.
- **Whether the aim is on the circle.** The client lets nobody aim further away than a greatest
  distance, so much of the time the crosshair moves along a circle. Its radius is learned for
  each player. There one number is enough, for how far along the circle it moved.
- **How far it moved in x** if not, by how far the last time.
- **How far in y**, by the same, and by where it would be if it goes on in the same direction.

## --fast

There is no model. A block is taken apart into 12 columns, each with one kind of numbers, and
each number is one byte in nearly all cases. Then zstd packs each column by itself. A text
(`T`, `L`) is one zstd frame. A block (`B`) is:

```
12 * 4 bytes    where each column ends when all are unpacked, one behind the other
12 frames       the columns, each one a zstd frame
```

How long the frames are is not written down, but zstd finds the end of each. Any version of it
can unpack them. In most columns the packer lets it look for nothing that came before, and only
give frequent bytes shorter codes, which is faster and smaller. In texts it is the other way
round.

### Columns

A block is a number of **rows**. A row is a skip, or none, then moves with ascending clients,
and then inputs. So most ticks are one row. The chunks of the log are in between.

It counts only who begins to move or stops, as most tees that moved in the last row move in
this one too. And of a move it counts only how much further it went than the last one of this
tee, as they seldom get much faster within a tick. Players use the same few keys all the time,
so those are in a table.

| | Column | | Share of the file |
|---:|---|---|---:|
| 0 | `ROWS` | One byte for each row: how many inputs it has, and 128 more if the next three columns have something for it | 7.6 % |
| 1 | `SKIPS` | The number of the skip and one more, or 0 if there is none | 0.6 % |
| 2 | `TURNS` | How many tees begin to move or stop | 0.7 % |
| 3 | `TURNED` | Their clients | 1.3 % |
| 4 | `TYPIST` | The client of each input | 8.9 % |
| 5 | `LOGGED` | For each chunk of the log how many others come before it, counted from the last one of the log | 1.4 % |
| 6 | `KEYS` | Where in the table the keys of an input are, or 255 if they are new | 6.0 % |
| 7 | `NEW_KEYS` | New keys, ten bytes each | 0.2 % |
| 8 | `LARGE` | Moves that are too large for their column, four bytes each | 2.4 % |
| 9 | `SECONDS` | The second byte of each aim that has one | 1.3 % |
| 10 | `MOVES` | One byte for each move | 27.4 % |
| 11 | `AIMS` | The first bytes of aim x and aim y | 35.5 % |
| | | The log and the header | 6.7 % |

These are the same twelve recordings, which become 14.0 MB. A move takes 3.5 bits and an input
17.

- `SKIPS` and `LOGGED` have numbers of any size: 7 bits to a byte, the lowest first, with bit 7
  set if another one comes.
- A byte of `MOVES` below 253 is (x + 5) * 23 + y + 11. Here x and y are how much further the tee
  moved than in the row before, where a tee that did not move has 0 and 0. At 255 the move
  itself is in `LARGE`, as the number x + y * 2^16 mod 2^32. So if x is negative, the upper half
  is y - 1. 253 and 254 are not used.
- The **keys** of an input are all but its client and its aim: the byte of the direction, and the
  7 or 8 bytes behind the aim. In `NEW_KEYS` that is the former, how many the latter are, and 8
  bytes with them, filled up with a zero. The table has 255 places. New keys go to place 0, then
  to 1 and so on, and after 254 to 0 again.
- In `AIMS` are bytes as the recording has them. If one has bit 7 set, the second byte of its int
  is in `SECONDS`, first that of x and then that of y.

Only chunks go into the columns that come out the same: skips that are not negative, and moves
and inputs of clients below 128, with all ints as short as they can be. The two of a move lie
between -8192 and 8191. In an input the direction has one byte, both of the aim have one or two,
and of those behind it only one may have two. All others are in the log. So are some at the end
of a block, and a packer may put more there, as a reader does not need to know why.

### Putting a block together

At the beginning no tee moves, all last moves are 0 and 0, and the table of keys is empty. For
each byte of `ROWS`:

1. If it is 128 or more, take a number of `SKIPS`, and if that is not 0 write a skip of one less.
   Take a byte of `TURNS`, and as many clients of `TURNED`. For each of them turn around whether
   it moves, and set its last move to 0 and 0.
2. Write a move for each client that moves, from the lowest to the highest.
3. Write as many inputs as the byte says, mod 128: 0x44, the client, the direction, the aim, and
   the bytes behind it.

Count the chunks that are written. As many as `LOGGED` says before the next chunk of the log,
that one is written, and the counting begins anew. So it can also come at the very beginning, or
between two inputs.

An example. In the row before, tees 0 and 2 stood still:

```
41 00                                    a skip of 0 ticks
00 05 42                                 tee 0 moves by 5 and -3
02 09 00                                 tee 2 moves by 9 and 0
44 02 01 43 9a 01 00 00 00 00 00 00 00   input of client 2: direction 1, aim -4 and 90
00 05 41                                 the next row: tee 0 moves by 5 and -2
02 0b 00                                 tee 2 moves by 11 and 0
```

These are the columns, with a bar between the rows:

```
ROWS      81 | 00      1 input and something in the next three, then nothing
SKIPS     01           0 and one more
TURNS     02           two tees begin to move
TURNED    00 02
TYPIST    02
KEYS      ff           new ones
NEW_KEYS  01 07 00 00 00 00 00 00 00 00
MOVES     ee ff | 7f ac
LARGE     09 00 00 00
AIMS      43 9a
SECONDS   01
```
