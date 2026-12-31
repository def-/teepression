use std::fs::File;
use std::io::{self, BufRead, Read, Seek, SeekFrom, Write};
use std::os::fd::AsFd;
use teepression::{Map, Reader, pack, pack_fast};

const USAGE: &str = "usage: teepression [-T threads] [-m map file | --fast] [--paranoid] < recording > packed
       teepression -d [-T threads] [-l] [-r from:to] < packed > recording";

fn main() {
    if let Err(e) = run() {
        // Who stops reading knows why
        if e.kind() != io::ErrorKind::BrokenPipe {
            eprintln!("teepression: {e}");
        }
        std::process::exit(1);
    }
}

fn run() -> io::Result<()> {
    let (mut unpacks, mut log, mut fast, mut paranoid, mut threads, mut map, mut want) = (false, false, false, false, 1, None, None);
    let usage = || io::Error::new(io::ErrorKind::InvalidInput, USAGE);
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut value = || args.next().ok_or_else(usage);
        let number = |v: &str| v.parse::<u64>().map_err(|_| usage());
        match a.as_str() {
            "-d" => unpacks = true,
            "-l" => log = true,
            "--fast" => fast = true,
            "--paranoid" => paranoid = true,
            "-T" => threads = number(&value()?)?.clamp(1, 64) as usize,
            "-m" => map = Some(Map::from_file(&std::fs::read(value()?)?).ok_or_else(|| io::Error::other("this is no map"))?),
            "-r" => {
                let v = value()?;
                let (from, to) = v.split_once(':').ok_or_else(usage)?;
                want = Some(number(from)?..number(to)?);
            }
            _ => return Err(usage()),
        }
    }
    if (unpacks || fast) && map.is_some() || unpacks && (fast || paranoid) || !unpacks && (log || want.is_some()) {
        return Err(usage());
    }
    // Files can seek, and tell of all errors. `Stdout` keeps the one of its last flush.
    let input = File::from(io::stdin().as_fd().try_clone_to_owned()?);
    let mut output = File::from(io::stdout().as_fd().try_clone_to_owned()?);
    if fast {
        return pack_fast(input, &mut output, threads, paranoid);
    }
    if !unpacks {
        return pack(input, &mut output, &map.unwrap_or_default(), threads, paranoid);
    }
    let mut reader = if log { Reader::log(input)? } else { Reader::new(input, threads)? };
    let want = want.unwrap_or(0..u64::MAX);
    reader.seek(SeekFrom::Start(want.start))?;
    let mut reader = reader.take(want.end.saturating_sub(want.start));
    while let d @ [_, ..] = reader.fill_buf()? {
        output.write_all(d)?;
        let len = d.len();
        reader.consume(len);
    }
    Ok(())
}
