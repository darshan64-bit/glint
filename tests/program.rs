// SPDX-FileCopyrightText: 2026 darshan64-bit
// SPDX-License-Identifier: MIT

//! Runs the real program the way a user does.

use glint::crc;
use glint::synth::{Filter, Receiver, Transmission};
use std::io::Write;
use std::process::{Command, Output, Stdio};

const SQUITTER: [u8; 14] = [0x8D, 0x40, 0x62, 0x1D, 0x58, 0xC3, 0x82, 0xD6, 0x90, 0xC8, 0xAC, 0x28, 0x63, 0xA7];

/// Starts the program and hands it `input` as standard input.
fn glint(arguments: &[&str], input: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_glint"))
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the program starts");
    let mut stdin = child.stdin.take().expect("a pipe");
    std::thread::scope(|scope| {
        // A program that does not want any input closes the pipe, which is no mistake.
        scope.spawn(move || stdin.write_all(input).ok());
        child.wait_with_output().expect("the program ends")
    })
}

fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).expect("text")
}

/// Three frames: a squitter, a reply of the same aircraft that has its address only in the parity, and a
/// reply of an aircraft that nobody knows.
fn recording() -> Vec<u8> {
    let reply = |address: u32| {
        let mut frame = vec![0x28, 0x00, 0x1A, 0x3C, 0, 0, 0];
        crc::seal(&mut frame, address);
        frame
    };
    let mut receiver = Receiver::new(Filter::Steep, 3.0, 1);
    let amplitude = receiver.amplitude(18.0);
    let transmissions = [(1_000.4, SQUITTER.to_vec()), (5_000.0, reply(0x40_621D)), (9_000.8, reply(0x3C_4DD2))]
        .map(|(start, frame)| Transmission { frame, start, amplitude, ..Transmission::default() });
    receiver.record(&transmissions, 20_000)
}

#[test]
fn recordings_come_from_a_file_or_from_standard_input() {
    let recording = recording();
    let file = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("three-frames.iq");
    std::fs::write(&file, &recording).expect("the recording is written");
    let from_file = glint(&["--iq-file", file.to_str().expect("a plain path")], &[]);
    let from_input = glint(&["--iq-file", "-"], &recording);
    assert!(from_file.status.success(), "{}", text(&from_file.stderr));
    let lines: Vec<&str> = text(&from_file.stdout).lines().collect();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(lines[0], "*8D40621D58C382D690C8AC2863A7;");
    assert!(lines[1].starts_with("*28001A3C") && lines[1].len() == 16, "{lines:?}");
    assert_eq!(from_file.stdout, from_input.stdout);
    assert!(from_file.stderr.is_empty(), "{}", text(&from_file.stderr));
}

#[test]
fn times_count_at_12_mhz_up_to_the_end_of_bit_56() {
    let output = glint(&["--iq-file=-", "--time"], &recording());
    let first = text(&output.stdout).lines().next().expect("a frame");
    let (time, frame) = first.strip_prefix('@').expect("a time").split_at(12);
    assert_eq!(frame, "8D40621D58C382D690C8AC2863A7;");
    // Sample 1000.4 is tick 5002. 8 µs of preamble and 56 bits later it is 768 more.
    let time = i64::from_str_radix(time, 16).expect("12 digits");
    assert!((time - 5_770).abs() <= 1, "{time}");
}

#[test]
fn statistics_go_to_standard_error() {
    let output = glint(&["--iq-file", "-", "--stats"], &recording());
    let statistics = text(&output.stderr);
    for expected in ["20000 samples", "1 frames without an error", "1 frames with the address in the parity", "MB of memory"] {
        assert!(statistics.contains(expected), "{expected:?} is missing in:\n{statistics}");
    }
    assert_eq!(text(&output.stdout).lines().count(), 2);
}

#[test]
fn mistakes_are_explained() {
    for (arguments, explanation) in [
        (&["--iq-file", "/no/such/file"][..], "/no/such/file"),
        (&["--iq-file"], "needs a value"),
        (&["--stats"], "--iq-file"),
        (&["--iq-file", "-", "--fix", "4"], "0, 1, 2 or 3"),
        (&["--loud"], "unknown option --loud"),
        (&["--iq-file", "-", "--write-json", "/proc/nowhere"], "cannot write to /proc/nowhere"),
    ] {
        let output = glint(arguments, &[]);
        assert_eq!(output.status.code(), Some(1), "{arguments:?}");
        assert!(text(&output.stderr).contains(explanation), "{arguments:?}: {}", text(&output.stderr));
        assert!(output.stdout.is_empty(), "{arguments:?}");
    }
}

#[test]
fn help_and_version_are_there() {
    for arguments in [&[][..], &["--help"], &["-h"]] {
        let output = glint(arguments, &[]);
        assert!(output.status.success());
        assert!(text(&output.stdout).contains("--iq-file FILE"));
    }
    assert_eq!(text(&glint(&["--version"], &[]).stdout).trim(), format!("glint {}", env!("CARGO_PKG_VERSION")));
}

#[test]
fn it_is_fine_when_nobody_reads_the_output_to_the_end() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_glint"))
        .args(["--iq-file", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the program starts");
    drop(child.stdout.take());
    child.stdin.take().expect("a pipe").write_all(&recording()).expect("the program reads its input");
    let output = child.wait_with_output().expect("the program ends");
    assert!(output.status.success() && output.stderr.is_empty(), "{}", text(&output.stderr));
}
