// SPDX-FileCopyrightText: 2026 darshan64-bit
// SPDX-License-Identifier: MIT

//! A complete station: an artificial radio on one side, other programs on the other side, and the files for maps.

use glint::cpr::Place;
use glint::dsp::SAMPLE_RATE;
use glint::output::{self, BeastReader};
use glint::synth::{frames, Filter, Receiver, Transmission};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// Over London. The station is in the middle of the city.
const PLACE: Place = Place { latitude: 51.75, longitude: -0.45 };
const AIRLINER: u32 = 0x40_621D;
/// Tells nothing about its place by itself.
const OLD_AIRCRAFT: u32 = 0x3C_4DD2;

/// What the radio hears in one second.
fn second() -> Vec<u8> {
    let mut receiver = Receiver::new(Filter::Steep, 3.0, 4);
    let amplitude = receiver.amplitude(18.0);
    let messages = [
        frames::squitter(17, 5, AIRLINER, frames::airborne(PLACE, 12_000, false)),
        frames::squitter(17, 5, AIRLINER, frames::callsign("GLT42")),
        frames::squitter(17, 5, AIRLINER, frames::velocity(300, 400, 1280)),
        frames::squitter(17, 5, AIRLINER, frames::airborne(PLACE, 12_000, true)),
        frames::squawk_reply(AIRLINER, 0x4321),
        frames::all_call(OLD_AIRCRAFT),
        frames::altitude_reply(OLD_AIRCRAFT, 8_000),
        frames::all_call(OLD_AIRCRAFT),
    ];
    // Every 100 ms.
    let transmissions: Vec<_> = (0..).zip(messages).map(|(index, frame)| Transmission { frame, start: 240_000.0 * f64::from(index) + 10_000.0, amplitude, ..Transmission::default() }).collect();
    receiver.record(&transmissions, SAMPLE_RATE as usize)
}

/// Pretends to be `rtl_tcp` for a single client and sends the same second again and again, as fast as a real one.
fn radio() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
    let port = listener.local_addr().expect("a port").port();
    let second = second();
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("Glint connects");
        stream.write_all(b"RTL0\0\0\0\x05\0\0\0\x1D").expect("Glint reads");
        let start = Instant::now();
        for (count, piece) in (1..).zip(second.chunks(second.len() / 20).cycle()) {
            // It ends when Glint does.
            if stream.write_all(piece).is_err() {
                return;
            }
            thread::sleep((Duration::from_millis(50) * count).saturating_sub(start.elapsed()));
        }
    });
    port
}

fn free_ports<const N: usize>() -> [u16; N] {
    // All of them at the same time, so that they are different.
    let listeners = [(); N].map(|()| TcpListener::bind("127.0.0.1:0").expect("a port"));
    listeners.map(|listener| listener.local_addr().expect("a port").port())
}

fn connect(port: u16) -> TcpStream {
    let start = Instant::now();
    loop {
        match TcpStream::connect(("127.0.0.1", port)) {
            Ok(stream) => {
                stream.set_read_timeout(Some(Duration::from_secs(20))).expect("a time");
                return stream;
            }
            Err(error) => assert!(start.elapsed() < Duration::from_secs(20), "port {port}: {error}"),
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn read(stream: &mut TcpStream, count: usize) -> Vec<u8> {
    let mut data = vec![0; count];
    stream.read_exact(&mut data).expect("enough data");
    data
}

/// Waits until a file contains all of this, and returns it.
fn wait_for(file: &Path, wanted: &[&str]) -> String {
    let start = Instant::now();
    loop {
        let text = std::fs::read_to_string(file).unwrap_or_default();
        let missing: Vec<_> = wanted.iter().filter(|wanted| !text.contains(**wanted)).collect();
        if missing.is_empty() {
            return text;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "{missing:?} not found in {}:\n{text}", file.display());
        thread::sleep(Duration::from_millis(50));
    }
}

/// Ends the program whatever happens.
struct Program(Child);

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn folder(name: &str) -> PathBuf {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&folder);
    folder
}

#[test]
fn everything_works_together() {
    let [beast, avr, base_station, input] = free_ports();
    let folder = folder("station");
    let mut arguments: Vec<String> = ["--device-type", "rtltcp", "--device"].map(str::to_owned).into();
    arguments.push(format!("127.0.0.1:{}", radio()));
    for (name, port) in [("--net-bo-port", beast), ("--net-ro-port", avr), ("--net-sbs-port", base_station), ("--net-bi-port", input)] {
        arguments.extend([name.to_owned(), port.to_string()]);
    }
    arguments.extend(["--lat", "51.5", "--lon", "-0.12", "--gain", "40", "--write-json-every", "0.2", "--write-json"].map(str::to_owned));
    arguments.push(folder.display().to_string());
    let _program = Program(Command::new(env!("CARGO_BIN_EXE_glint")).args(&arguments).stdout(Stdio::null()).spawn().expect("the program starts"));
    let (mut beast, mut avr, mut base_station, mut input) = (connect(beast), connect(avr), connect(base_station), connect(input));

    // The map. Everything about the airliner comes from the radio.
    let aircraft = folder.join("aircraft.json");
    let text = wait_for(&aircraft, &["\"hex\":\"40621d\"", "\"flight\":\"GLT42   \"", "\"alt_baro\":12000", "\"gs\":500.0", "\"baro_rate\":1280", "\"squawk\":\"4321\"", "\"lat\":51.7", "\"hex\":\"3c4dd2\""]);
    assert!(text.contains("\"type\":\"adsb_icao\"") && text.contains("\"type\":\"mode_s\"") && !text.contains("\"type\":\"mlat\""), "{text}");
    assert!(std::fs::read_to_string(folder.join("receiver.json")).expect("a file").contains("\"lat\":51.500000"));

    // The place of the old aircraft comes back from a server for multilateration.
    let elsewhere = Place { latitude: 51.2, longitude: 0.3 };
    let start = Instant::now();
    while !std::fs::read_to_string(&aircraft).expect("a file").contains("\"type\":\"mlat\"") {
        assert!(start.elapsed() < Duration::from_secs(20));
        let mut results = Vec::new();
        for odd in [false, true] {
            output::beast(&mut results, 0xFF00_4D4C_4154, 0.0, &frames::squitter(18, 2, OLD_AIRCRAFT, frames::airborne(elsewhere, 8_000, odd)));
        }
        input.write_all(&results).expect("Glint reads");
        thread::sleep(Duration::from_millis(300));
    }
    wait_for(&aircraft, &["\"lat\":51.2", "\"mlat\":[\"lat\",\"lon\""]);

    // Every message has gone out in every format, with its time. Results of multilateration have not.
    let mut heard: Vec<(u64, Vec<u8>)> = Vec::new();
    let mut raw = read(&mut beast, 1500);
    raw.truncate(raw.len() / 2 * 2);
    let mut reader = BeastReader::default();
    reader.read(&raw, |message| heard.push((message.timestamp, message.frame.to_vec())));
    assert!(heard.len() > 40, "{}", heard.len());
    for pair in heard.windows(2) {
        // 100 ms, or 300 ms from the last one of a second to the first one of the next second. The start of the
        // artificial frames may be off by a sample.
        let gap = pair[1].0 - pair[0].0;
        assert!(gap.abs_diff(1_200_000) <= 10 || gap.abs_diff(3_600_000) <= 10, "{gap}");
    }
    assert!(heard.iter().all(|(_, frame)| frame[0] >> 3 != 18));
    let text = String::from_utf8(read(&mut avr, 500)).expect("text");
    assert!(text.lines().filter(|line| line.starts_with("*8D40621D") && line.len() == 30).count() > 5, "{text}");
    let text = String::from_utf8(read(&mut base_station, 2000)).expect("text");
    assert!(text.contains("MSG,1,1,1,40621D,1,") && text.contains(",GLT42") && text.contains("MSG,6,1,1,40621D,1,") && text.contains(",4321,"), "{text}");

    // Statistics come every ten seconds.
    let text = wait_for(&folder.join("stats.json"), &["\"gain_db\":40.2", "\"last15min\"", "\"total\""]);
    assert!(text.contains("\"samples_lost\":0"), "{text}");
    wait_for(&folder.join("status.json"), &["\"aircraft_with_pos\":2", "\"mlat\":1"]);
}

#[test]
fn a_recording_leaves_files() {
    let folder = folder("recording");
    let mut child = Command::new(env!("CARGO_BIN_EXE_glint"))
        .args(["--iq-file", "-", "--lat", "51.5", "--lon", "-0.12", "--write-json"])
        .arg(&folder)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("the program starts");
    child.stdin.take().expect("a pipe").write_all(&second()).expect("the program reads");
    let output = child.wait_with_output().expect("the program ends");
    assert!(output.status.success() && output.stdout.is_empty());
    wait_for(&folder.join("aircraft.json"), &["\"messages\":8", "\"flight\":\"GLT42   \"", "\"lat\":51.7", "\"r_dst\":"]);
    wait_for(&folder.join("stats.json"), &["\"samples_processed\":2400000", "\"global_ok\":1"]);
}

/// The samples of a stick come from the program `rtl_sdr`. Here it is replaced by one that sends a recording.
#[test]
fn a_stick_at_this_computer() {
    use std::os::unix::fs::PermissionsExt;
    let folder = folder("stick");
    std::fs::create_dir_all(&folder).expect("a folder");
    let (program, recording, arguments) = (folder.join("rtl_sdr"), folder.join("recording"), folder.join("arguments"));
    std::fs::write(&recording, second()).expect("a file");
    let script = format!("#!/bin/sh\necho \"$@\" > '{}'\necho 'Tuner gain set to 40.20 dB.' >&2\nwhile cat '{}'; do sleep 0.5; done\n", arguments.display(), recording.display());
    std::fs::write(&program, script).expect("a file");
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).expect("it can be started");
    let path = format!("{}:{}", folder.display(), std::env::var("PATH").expect("a path"));
    let child = Command::new(env!("CARGO_BIN_EXE_glint"))
        .args(["--device-type", "rtlsdr", "--device", "00000001", "--gain", "40", "--ppm", "-3", "--write-json"])
        .arg(&folder)
        .env("PATH", path)
        .stdout(Stdio::null())
        .spawn()
        .expect("the program starts");
    let _program = Program(child);
    wait_for(&folder.join("aircraft.json"), &["\"flight\":\"GLT42   \"", "\"squawk\":\"4321\""]);
    wait_for(&folder.join("stats.json"), &["\"gain_db\":40.2"]);
    assert_eq!(std::fs::read_to_string(arguments).expect("a file"), "-d 00000001 -g 40.2 -p -3 -f 1090000000 -s 2400000 -b 131072 -\n");
}

#[test]
fn a_radio_that_falls_silent_ends_the_program() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
    let port = listener.local_addr().expect("a port").port();
    let start = Instant::now();
    let child = Command::new(env!("CARGO_BIN_EXE_glint"))
        .args(["--device-type", "rtltcp", "--device", &format!("127.0.0.1:{port}")])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the program starts");
    let (mut stream, _) = listener.accept().expect("Glint connects");
    stream.write_all(b"RTL0\0\0\0\x05\0\0\0\x1D").expect("Glint reads");
    let output = child.wait_with_output().expect("the program ends");
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("does not send any samples"));
    assert!(start.elapsed() < Duration::from_secs(20));
}
