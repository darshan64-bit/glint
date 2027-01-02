// SPDX-FileCopyrightText: 2026 darshan64-bit
// SPDX-License-Identifier: MIT

//! A complete station: an artificial radio on one side, other programs on the other side, and the files for maps.

use glint::cpr::Place;
use glint::dsp::SAMPLE_RATE;
use glint::output::{self, BeastReader};
use glint::synth::{frames, Filter, Receiver, Transmission};
use std::io::{BufRead, BufReader, Read, Write};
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
    record(&[
        frames::squitter(17, 5, AIRLINER, frames::airborne(PLACE, 12_000, false)),
        frames::squitter(17, 5, AIRLINER, frames::callsign("GLT42")),
        frames::squitter(17, 5, AIRLINER, frames::velocity(300, 400, 1280)),
        frames::squitter(17, 5, AIRLINER, frames::airborne(PLACE, 12_000, true)),
        frames::squawk_reply(AIRLINER, 0x4321),
        frames::all_call(OLD_AIRCRAFT),
        frames::altitude_reply(OLD_AIRCRAFT, 8_000),
        frames::all_call(OLD_AIRCRAFT),
    ])
}

/// One second with these messages.
fn record(messages: &[Vec<u8>]) -> Vec<u8> {
    let mut receiver = Receiver::new(Filter::Steep, 3.0, 4);
    let amplitude = receiver.amplitude(18.0);
    // Every 100 ms.
    let transmissions: Vec<_> = (0..).zip(messages.iter().cloned()).map(|(index, frame)| Transmission { frame, start: 240_000.0 * f64::from(index) + 10_000.0, amplitude, ..Transmission::default() }).collect();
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
    // One aircraft in the north-west, so one point.
    let outline = wait_for(&folder.join("outline.json"), &["{\"actualRange\":{\"last24h\":{\"points\":[", "[51.7500,-0.4500,12000]"]);
    assert_eq!(outline.matches(",12000]").count(), 1, "{outline}");
}

/// Asks for a page, and returns the answer with its description.
fn ask(port: u16, target: &str) -> String {
    let mut stream = connect(port);
    write!(stream, "GET {target} HTTP/1.1\r\nHost: localhost\r\n\r\n").expect("Glint reads");
    let mut answer = String::new();
    stream.read_to_string(&mut answer).expect("text");
    answer
}

/// No radio at all: text comes in from other programs, and goes out again in all the newer ways.
#[test]
fn text_in_and_everything_out() {
    let [avr, base_station, json, list, http, beast] = free_ports();
    let folder = folder("text");
    std::fs::create_dir_all(&folder).expect("a folder");
    let metrics = folder.join("glint.prom");
    let mut arguments: Vec<String> = ["--device-type", "none", "--lat", "51.5", "--lon", "-0.12", "--net-vrs-interval", "0.5", "--write-prom"].map(str::to_owned).into();
    arguments.push(metrics.display().to_string());
    for (name, port) in [("--net-ri-port", avr), ("--net-sbs-in-port", base_station), ("--net-json-port", json), ("--net-vrs-port", list), ("--net-http-port", http), ("--net-bo-port", beast)] {
        arguments.extend([name.to_owned(), port.to_string()]);
    }
    let _program = Program(Command::new(env!("CARGO_BIN_EXE_glint")).args(&arguments).stdout(Stdio::null()).spawn().expect("the program starts"));
    let (mut avr, mut base_station, json, list, mut beast) = (connect(avr), connect(base_station), connect(json), connect(list), connect(beast));
    // Until all of them are really connected, nothing gets lost that matters: the messages come again and again.
    thread::spawn(move || {
        for count in 0..200u32 {
            let mut text = Vec::new();
            output::avr(&mut text, &frames::squitter(17, 5, AIRLINER, frames::airborne(PLACE, 12_000, count % 2 == 1)));
            output::avr(&mut text, &frames::squitter(17, 5, AIRLINER, frames::callsign("GLT42")));
            let decoded = format!("MSG,3,1,1,{OLD_AIRCRAFT:06X},1,,,,,,8000,,,51.2,0.3,,,,,,0\r\n");
            if avr.write_all(&text).is_err() || base_station.write_all(decoded.as_bytes()).is_err() {
                return;
            }
            thread::sleep(Duration::from_millis(100));
        }
    });
    let find = |stream: TcpStream, wanted: &[&str]| {
        let found = BufReader::new(stream).lines().map(|line| line.expect("text")).take(500).find(|line| wanted.iter().all(|wanted| line.contains(wanted)));
        assert!(found.is_some(), "{wanted:?}");
    };
    let (json_again, airliner, old) = (json.try_clone().expect("a copy"), "\"hex\":\"40621d\",\"type\":\"adsb_icao\",\"flight\":\"GLT42", "\"hex\":\"3c4dd2\",\"type\":\"other\"");
    find(json, &["{\"now\":", airliner, "\"lat\":51.7", "\"r_dst\":"]);
    find(json_again, &["{\"now\":", old, "\"lat\":51.2"]);
    find(list, &["{\"acList\":[", "\"Icao\":\"40621D\"", "\"Icao\":\"3C4DD2\"", "\"Lat\":51.2"]);
    // Messages go on as messages. Decoded values are none.
    let mut heard = Vec::new();
    BeastReader::default().read(&read(&mut beast, 500), |message| heard.push(message.frame.to_vec()));
    assert!(heard.len() > 10 && heard.iter().all(|frame| frame[..4] == [0x8D, 0x40, 0x62, 0x1D]), "{heard:?}");

    let all = ask(http, "/aircraft.json");
    assert!(all.starts_with("HTTP/1.1 200 OK\r\n") && all.contains(airliner) && all.contains(old) && all.ends_with("]}\n"), "{all}");
    let one = ask(http, "/aircraft.json?callsign=GLT");
    assert!(one.contains(airliner) && !one.contains(old), "{one}");
    assert!(ask(http, "/aircraft.json?within=everywhere").starts_with("HTTP/1.1 400 "));
    assert!(ask(http, "/etc/passwd").starts_with("HTTP/1.1 404 "));
    assert!(ask(http, "/metrics").contains("\nglint_aircraft{type=\"other\"} 1\n"));
    assert!(ask(http, "/").contains("/outline.json"));
    for page in ["/receiver.json", "/stats.json", "/status.json", "/outline.json"] {
        assert!(ask(http, page).contains("\r\nContent-Type: application/json\r\n"), "{page}");
    }
    wait_for(&metrics, &["glint_aircraft_with_position 2\n", "glint_network_messages_total{believed=\"yes\"}"]);
}

/// Writes a script that takes the place of a program, and runs in the folder.
fn replace(program: &str, folder: &Path, script: &str) {
    use std::os::unix::fs::PermissionsExt;
    let program = folder.join(program);
    std::fs::write(&program, format!("#!/bin/sh\ncd '{}'\n{script}", folder.display())).expect("a file");
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).expect("it can be started");
}

/// The samples of a stick come from the program `rtl_sdr` or `rtl_tcp`. This replaces it by a script, and starts Glint.
/// What it says goes to the file `log`.
fn with_driver(folder: &Path, driver: &str, script: &str, arguments: &[&str]) -> Program {
    replace(driver, folder, script);
    let child = Command::new(env!("CARGO_BIN_EXE_glint"))
        .args(["--device-type", "rtlsdr", "--write-json"])
        .arg(folder)
        .args(arguments)
        .env("PATH", format!("{}:{}", folder.display(), std::env::var("PATH").expect("a path")))
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(folder.join("log")).expect("a file"))
        .spawn()
        .expect("the program starts");
    Program(child)
}

#[test]
fn a_stick_at_this_computer() {
    let folder = folder("stick");
    std::fs::create_dir_all(&folder).expect("a folder");
    std::fs::write(folder.join("recording"), second()).expect("a file");
    let script = "echo \"$@\" > arguments\necho 'Tuner gain set to 40.20 dB.' >&2\nwhile cat recording; do sleep 0.5; done\n";
    let _program = with_driver(&folder, "rtl_sdr", script, &["--device", "00000001", "--gain", "40", "--ppm", "-3"]);
    wait_for(&folder.join("aircraft.json"), &["\"flight\":\"GLT42   \"", "\"squawk\":\"4321\""]);
    wait_for(&folder.join("stats.json"), &["\"gain_db\":40.2"]);
    assert_eq!(std::fs::read_to_string(folder.join("arguments")).expect("a file"), "-d 00000001 -g 40.2 -f 1090000000 -s 2400000 -p -3 -b 131072 -\n");
}

/// The stick is unplugged for a moment, and later its driver hangs. The other programs stay connected all the time, and
/// nothing is forgotten. An amplifier at the antenna gets its power again every time.
#[test]
fn the_radio_comes_back() {
    const POWER: &str = "
echo \"power $@\" >> events
[ $(wc -l < events) != 3 ] || { echo 'No stick for the power.' >&2; exit 1; }
";
    const SCRIPT: &str = "
echo driver >> events
case $(grep -c driver events) in
1) cat recording; echo 'The stick is gone.' >&2;;
2) echo 'No stick.' >&2;;
3) cat recording; echo 'It hangs.' >&2; exec sleep 60;;
*) while cat later; do sleep 0.5; done;;
esac
";
    let folder = folder("back");
    std::fs::create_dir_all(&folder).expect("a folder");
    std::fs::write(folder.join("recording"), second()).expect("a file");
    std::fs::write(folder.join("later"), record(&[frames::squitter(17, 5, AIRLINER, frames::callsign("GLT43"))])).expect("a file");
    let [port] = free_ports();
    replace("rtl_biast", &folder, POWER);
    let _program = with_driver(&folder, "rtl_sdr", SCRIPT, &["--gain", "40", "--enable-biastee", "--net-sbs-port", &port.to_string()]);
    let client = connect(port);
    let log = folder.join("log");
    wait_for(&log, &["the radio has stopped, starting it again. Its driver says: The stick is gone.\n", "the radio works again after "]);
    let text = wait_for(&log, &["the radio has stopped, starting it again. Its driver says: It hangs.\n"]);
    assert!(!text.contains("No stick"), "{text}");
    // This comes over the same connection as everything before.
    let mut lines = BufReader::new(client).lines();
    assert!(lines.by_ref().map(|line| line.expect("a line")).any(|line| line.contains("GLT42")));
    assert!(lines.map(|line| line.expect("a line")).any(|line| line.contains("GLT43")));
    wait_for(&folder.join("aircraft.json"), &["\"flight\":\"GLT43   \"", "\"squawk\":\"4321\""]);
    assert_eq!(std::fs::read_to_string(log).expect("a file").matches("the radio works again after ").count(), 2);
    let (power, driver) = ("power -d 0 -b 1\n", "driver\n");
    assert_eq!(std::fs::read_to_string(folder.join("events")).expect("a file"), [power, driver, power, power, driver, power, driver, power, driver].concat());
}

/// Without a fixed gain, the driver is `rtl_tcp`. The script only notes down how it was started. The test itself takes
/// its place at the port that Glint has chosen, and its noise follows the gain.
#[test]
fn the_gain_changes_without_a_break() {
    let folder = folder("gain");
    std::fs::create_dir_all(&folder).expect("a folder");
    let program = with_driver(&folder, "rtl_tcp", "trap '' TERM; echo $$ > process; echo \"$@\" > new; mv new arguments; exec sleep 60\n", &["--ppm", "2"]);
    let arguments = folder.join("arguments");
    // Sends samples until this is true, as fast as a real one. Returns how it was started and the orders.
    let serve = |enough: &dyn Fn(&[[u8; 5]]) -> bool| {
        let started = wait_for(&arguments, &["-n 32\n"]);
        std::fs::remove_file(&arguments).expect("a file");
        let port = started.split_once("-p ").and_then(|(_, rest)| rest.split(' ').next()?.parse::<u16>().ok()).expect("a port");
        let (mut stream, _) = TcpListener::bind(("127.0.0.1", port)).expect("the port is free").accept().expect("Glint connects");
        stream.write_all(b"RTL0\0\0\0\x05\0\0\0\x1D").expect("Glint reads");
        stream.set_nonblocking(true).expect("no waiting");
        let (mut orders, mut noise, start) = (Vec::new(), Vec::new(), Instant::now());
        for count in 1.. {
            let mut order = [0; 5];
            while stream.read_exact(&mut order).is_ok() {
                orders.push(order);
                // The gains 42.1, 43.4, 43.9, 44.5, 48.0 and 49.6 dB. At the first one, the noise is 4.7 dB too weak.
                let more = [0.0, 1.3, 1.8, 2.4, 5.9, 7.5][usize::from(order[4]) - 23];
                noise = Receiver::new(Filter::Steep, 0.6 * 10f64.powf(more / 20.0), 4).record(&[], SAMPLE_RATE as usize / 20);
            }
            if enough(&orders) {
                return (started.replace(&port.to_string(), "PORT"), orders);
            }
            stream.set_nonblocking(false).and_then(|()| stream.write_all(&noise)).and_then(|()| stream.set_nonblocking(true)).expect("Glint reads");
            thread::sleep((Duration::from_millis(50) * count).saturating_sub(start.elapsed()));
        }
        unreachable!()
    };
    let stats = folder.join("stats.json");
    let (started, orders) = serve(&|_| std::fs::read_to_string(&stats).is_ok_and(|text| text.contains("\"gain_db\":48.0") && text.contains("\"samples_lost\":0")));
    assert_eq!(started, "-d 0 -g 42.1 -f 1090000000 -s 2400000 -P 2 -a 127.0.0.1 -p PORT -b 8 -n 32\n");
    assert_eq!(orders, [[13, 0, 0, 0, 23], [13, 0, 0, 0, 27]]);
    // The connection has ended. Glint starts the driver again, and remembers the gain.
    let (started, orders) = serve(&|_| std::fs::read_to_string(folder.join("log")).is_ok_and(|text| text.contains("the radio works again after ")));
    assert!(started.starts_with("-d 0 -g 48 ") && orders == [[13, 0, 0, 0, 27]], "{started} {orders:?}");
    // Glint is killed without a chance to clean up. The driver must not keep the stick for itself, even if it does not
    // end when it is asked to.
    let process = std::fs::read_to_string(folder.join("process")).expect("a file");
    drop(program);
    let start = Instant::now();
    while Path::new("/proc").join(process.trim()).exists() {
        assert!(start.elapsed() < Duration::from_secs(10), "the driver is still there");
        thread::sleep(Duration::from_millis(50));
    }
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
