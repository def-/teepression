//! What a script around `teepression` relies on: the right bytes, or an exit code.

use std::fs::{File, read, write};
use std::process::Command;

#[test]
fn it_packs_and_unpacks_or_fails() {
    let at = |name: &str| format!("{}/{name}", env!("CARGO_TARGET_TMPDIR"));
    let run = |args: &str, from: &str, to: File| {
        let mut teepression = Command::new(env!("CARGO_BIN_EXE_teepression"));
        teepression.args(args.split_whitespace()).stdin(File::open(at(from)).unwrap()).stdout(to).status().unwrap().success()
    };
    let new = |name: &str| File::create(at(name)).unwrap();
    // A tee appears and moves in the next tick, and then comes no chunk
    let (head, rest) = (b"sixteen bytes...{}\0B\0\0\0", vec![127; 9999]);
    let d = [&head[..], b"\0\x01\x01", &rest].concat();
    write(at("raw"), &d).unwrap();
    // The log has a skip and no move
    let log = [&head[..], b"A\0", &rest].concat();
    for how in ["-T 2", "-T 2 --fast", "--paranoid", "--fast --paranoid"] {
        assert!(run(how, "raw", new("packed")));
        for (args, want) in [("-d", &d[..]), ("-d -T 3 -r 20:5000", &d[20..5000]), ("-d -l", &log)] {
            assert!(run(args, "packed", new("out")) && read(at("out")).unwrap() == want, "{args} after {how}");
        }
    }
    // What is only open to read is as good as a full disk
    let full = || File::open(at("raw")).unwrap();
    assert!(!run("", "raw", full()) && !run("-d", "packed", full()));
    for args in ["-d", "-l", "-r 1:2", "-T", "-x", "-m no_such_map", "-d --fast"] {
        assert!(!run(args, "raw", new("out")), "{args}");
    }
}
