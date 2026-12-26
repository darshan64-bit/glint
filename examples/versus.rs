// SPDX-FileCopyrightText: 2026 darshan64-bit
// SPDX-License-Identifier: MIT

//! Compares Glint with an installed readsb, or with another version of Glint: on synthetic signals, where it
//! is known what was sent, or on a recording.
//!
//!     cargo run --release --example versus -- [name=value ...]
//!
//! readsb=/usr/bin/readsb   the program to compare with; readsb= (empty) for Glint alone
//! other=PROGRAM            another version of Glint, in place of readsb
//! options=--aggressive     more options for the other one, separated by commas
//! threshold=, fix=         settings of Glint
//! file=FILE                a recording of any length: 2.4 million samples per second, 8 bits, as rtl_sdr
//!                          writes it
//! list=1                   lists the frames of the recording that only one of the two has
//!
//! And for synthetic signals:
//!
//! levels=5,6,7,8           strengths of the pulses above the noise in the full 2.4 MHz, in dB
//! frames=1000              frames per level
//! busy=0                   frames per second, at random times, so that many of them overlap; their
//!                          strengths then lie anywhere from the level to 25 dB above it
//! filter=steep             how the receiver limits its bandwidth: steep or mean
//! noise=5                  noise of I and of Q in steps of the converter
//! gusts=0                  half of the time the noise is so many dB stronger, for 70 to 500 µs each, as
//!                          near a mobile phone tower
//! offset=150000            how far the carriers are off, in Hz (standard deviation)
//! drift=0                  how much further they are off at the end of a long frame, in Hz (either way)
//! steady=1                 0: transmitters whose carrier starts anew after every pause
//! silence=0                seconds of nothing but noise after the frames, to count invented frames
//! seed=1                   other random numbers
//! save=FILE                keeps the recording of the last level
//!
//! Every synthetic aircraft first sends two strong DF 17, so both decoders know its address. Then half
//! of the frames are DF 17, a tenth DF 11 from new aircraft, and the rest have the address in the
//! parity. The table shows how many percent of the frames arrive, and how many frames were invented.

use glint::identity::Addresses;
use glint::crc::{self, Length};
use glint::dsp::{Config, Demodulator, Evidence, Frame, Judge};
use glint::synth::{Filter, Random, Receiver, Transmission};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Read, Write};
use std::process::{Command, Stdio};

const KINDS: [&str; 3] = ["DF 17", "DF 11", "address in parity"];
const AIRCRAFT: usize = 30;
const SLOT: usize = 420;

/// A received frame.
struct Line {
    time: u64,
    frame: String,
    /// How far the pulses stand above the noise, in dB. Only Glint tells.
    strength: Option<f32>,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02X}")).collect()
}

fn digits(line: &str) -> impl Iterator<Item = u32> + '_ {
    line.chars().map(|digit| digit.to_digit(16).unwrap_or(0))
}

fn format(line: &str) -> u32 {
    digits(line).take(2).fold(0, |value, digit| 16 * value + digit) >> 3
}

/// Believes frames like the program does, and notes them down.
#[derive(Default)]
struct Listener {
    addresses: Addresses,
    lines: Vec<Line>,
    repaired: usize,
}

impl Judge for Listener {
    fn believe(&mut self, frame: &Frame) -> bool {
        let believed = self.addresses.judge(frame);
        if believed {
            self.repaired += usize::from(matches!(frame.evidence, Evidence::Repaired(_)));
            // The pulses fill half of the time.
            let above = 2.0 * (frame.signal - frame.noise) / frame.noise;
            self.lines.push(Line { time: frame.timestamp(), frame: hex(frame.bytes()), strength: Some(10.0 * above.max(0.1).log10()) });
        }
        believed
    }

    fn expected(&self, format: u8) -> &[u32] {
        self.addresses.expected(format)
    }
}

/// Lets Glint decode a recording and, if there is one, readsb as well. Both get it block by block, so
/// that a long one does not have to fit into memory. In the middle: how many frames Glint repaired.
fn decode(mut recording: impl Read, config: &Config, readsb: Option<Command>) -> (Vec<Line>, usize, Vec<Line>) {
    let mut child = readsb.map(|mut command| {
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().expect("readsb starts")
    });
    let mut input = child.as_mut().and_then(|child| child.stdin.take());
    // Someone has to take what readsb writes, or it waits for ever once the pipe is full.
    let text = child.as_mut().and_then(|child| child.stdout.take()).map(|mut output| {
        std::thread::spawn(move || {
            let mut text = String::new();
            output.read_to_string(&mut text).expect("text from readsb");
            text
        })
    });

    let mut listener = Listener::default();
    let mut demodulator = Demodulator::new(config.clone());
    let mut block = vec![0; 1 << 16];
    loop {
        let length = recording.read(&mut block).expect("the recording can be read");
        if length == 0 {
            break;
        }
        demodulator.push(&block[..length], &mut listener);
        if input.as_mut().is_some_and(|input| input.write_all(&block[..length]).is_err()) {
            eprintln!("readsb stopped before the end of the recording");
            input = None;
        }
    }
    demodulator.finish(&mut listener);
    drop(input); // This tells readsb that nothing more will come.
    let text = text.map_or(String::new(), |text| text.join().expect("text from readsb"));
    if let Some(mut child) = child {
        child.wait().expect("readsb ends");
    }
    // @ and 12 digits of time, then the frame
    let theirs = text
        .lines()
        .filter_map(|line| line.trim().strip_prefix('@')?.strip_suffix(';')?.split_at_checked(12))
        .filter_map(|(time, frame)| Some(Line { time: u64::from_str_radix(time, 16).ok()?, frame: frame.to_uppercase(), strength: None }))
        .collect();
    (listener.lines, listener.repaired, theirs)
}

/// Compares two lists of frames from the same recording.
fn compare(ours: &[Line], theirs: &[Line], opponent: &str, list: bool) {
    let mut places: HashMap<&str, Vec<usize>> = HashMap::new();
    ours.iter().enumerate().for_each(|(place, line)| places.entry(&line.frame).or_default().push(place));
    let same = |line: &Line| places.get(line.frame.as_str()).into_iter().flatten().copied();
    // Both clocks start with the recording, but not at exactly the same moment. Find the difference
    // that most frames agree on, among those of up to 10 ms.
    let mut differences: BTreeMap<i64, usize> = BTreeMap::new();
    for line in theirs {
        for difference in same(line).map(|place| line.time as i64 - ours[place].time as i64).filter(|difference| difference.abs() < 120_000) {
            *differences.entry(difference).or_default() += 1;
        }
    }
    let ahead = differences.keys().copied().max_by_key(|&difference| differences.range(difference - 2..=difference + 2).map(|(_, count)| count).sum::<usize>()).unwrap_or(0);
    let mut matched = HashSet::new();
    let mut late: BTreeMap<i64, usize> = BTreeMap::new();
    let mut only_theirs = Vec::new();
    for line in theirs {
        let off = |place: usize| ours[place].time as i64 + ahead - line.time as i64;
        match same(line).filter(|&place| off(place).abs() <= 12 && !matched.contains(&place)).min_by_key(|&place| off(place).abs()) {
            Some(place) => {
                matched.insert(place);
                *late.entry(off(place)).or_default() += 1;
            }
            None => only_theirs.push(line),
        }
    }
    let only_ours: Vec<&Line> = ours.iter().enumerate().filter(|(place, _)| !matched.contains(place)).map(|(_, line)| line).collect();
    println!("both {}, only Glint {}, only {opponent} {}", matched.len(), only_ours.len(), only_theirs.len());
    println!("the clock of {opponent} is {ahead} ticks of 83 ns ahead; times of Glint after that, in ticks: {late:?}");
    for (name, lines) in [("Glint", ours), (opponent, theirs)] {
        let mut formats: BTreeMap<u32, usize> = BTreeMap::new();
        lines.iter().for_each(|line| *formats.entry(format(&line.frame)).or_default() += 1);
        println!("frames by downlink format, {name}: {formats:?}");
    }
    // In steps of 2 dB: how many frames Glint has, and how many of them readsb has as well.
    let mut strengths: BTreeMap<i32, [usize; 2]> = BTreeMap::new();
    for (place, line) in ours.iter().enumerate() {
        let step = strengths.entry((line.strength.unwrap_or(0.0) / 2.0).floor().min(10.0) as i32 * 2).or_default();
        step[0] += 1;
        step[1] += usize::from(matched.contains(&place));
    }
    println!("pulses above the noise: frames of Glint, and how many of them {opponent} has as well");
    for (level, [all, both]) in strengths.iter().rev() {
        println!("{level:>4} dB{} {all:>7} {both:>7} {:>4.0} %", if *level == 20 { " and more" } else { "         " }, 100.0 * *both as f64 / *all as f64);
    }
    for (name, lines) in [("Glint", only_ours), (opponent, only_theirs)] {
        for Line { time, frame, .. } in lines.iter().filter(|_| list) {
            println!("only {name}: @{time:012X}{frame};");
        }
    }
}

fn frame(random: &mut Random, format: u8, address: u32) -> Vec<u8> {
    let mut frame: Vec<u8> = (0..Length::of_format(format).bytes()).map(|_| random.bits() as u8).collect();
    frame[0] = format << 3 | if matches!(format, 11 | 17) { 5 } else { frame[0] & 7 };
    if matches!(format, 11 | 17) {
        frame[1..4].copy_from_slice(&address.to_be_bytes()[1..]);
    }
    if format == 17 {
        // An airborne position, so that nobody stumbles over an unknown type.
        frame[4] = 11 << 3 | frame[4] & 7;
    }
    crc::seal(&mut frame, if matches!(format, 11 | 17) { 0 } else { address });
    frame
}

fn main() {
    let mut settings: HashMap<String, String> = HashMap::new();
    for argument in std::env::args().skip(1) {
        let (name, value) = argument.split_once('=').expect("name=value");
        settings.insert(name.to_owned(), value.to_owned());
    }
    let setting = |name: &str, default: &str| settings.get(name).cloned().unwrap_or(default.to_owned());
    let number = |name: &str, default: &str| setting(name, default).parse::<f64>().expect("a number");
    let other = setting("other", "");
    let program = if other.is_empty() { setting("readsb", "/usr/bin/readsb") } else { other.clone() };
    let opponent = if other.is_empty() { "readsb" } else { "the other" };
    let options: Vec<String> = setting("options", "").split(',').filter(|option| !option.is_empty()).map(str::to_owned).collect();
    let readsb = || {
        let mut command = Command::new(&program);
        let usual: &[&str] = if other.is_empty() { &["--device-type", "ifile", "--ifile", "-", "--iformat", "UC8", "--no-interactive", "--raw", "--mlat"] } else { &["--iq-file", "-", "--time"] };
        command.args(usual).args(&options);
        (!program.is_empty()).then_some(command)
    };
    let config = Config { threshold: number("threshold", "1.5") as f32, repair: number("fix", "3") as usize };

    if let Some(name) = settings.get("file") {
        let recording = std::fs::File::open(name).expect("the recording can be opened");
        let (ours, repaired, theirs) = decode(recording, &config, readsb());
        println!("Glint: {} frames, {repaired} of them repaired", ours.len());
        if !program.is_empty() {
            println!("{opponent}: {} frames", theirs.len());
            compare(&ours, &theirs, opponent, number("list", "0") > 0.0);
        }
        return;
    }

    let filter = if setting("filter", "steep") == "mean" { Filter::Mean } else { Filter::Steep };
    let frames = number("frames", "1000") as usize;
    let (offset, drift, steady, busy) = (number("offset", "150000"), number("drift", "0"), number("steady", "1") > 0.0, number("busy", "0"));
    println!("{:>5} | {:^35} | {:^35}", "", "Glint: received, repaired, invented", format!("{opponent}: received, invented"));
    println!("{:>5} | {:>6} {:>6} {:>6} {:>6} {:>5} | {:>6} {:>6} {:>6} {:>6}", "dB", "DF 17", "DF 11", "parity", "rep.", "inv.", "DF 17", "DF 11", "parity", "inv.");
    let mut totals = [[0usize; 3]; 2];
    for level in setting("levels", "5,6,7,8,9,10,11,12,14,16").split(',').map(|level| level.parse::<f64>().expect("a level")) {
        let mut random = Random::new(number("seed", "1") as u64 * 1000 + (level * 10.0) as u64);
        let mut receiver = Receiver::new(filter, number("noise", "5"), random.bits()).with_gusts(number("gusts", "0"));
        let addresses: Vec<u32> = (0..AIRCRAFT).map(|_| 0x40_0000 + (random.bits() % 0x40_0000) as u32).collect();
        let mut sent: HashMap<String, usize> = HashMap::new();
        let mut known = HashSet::new();
        let mut transmissions = Vec::new();
        let mut add = |random: &mut Random, frame: Vec<u8>, amplitude: f64| {
            let slot = transmissions.len();
            let mut start = (slot * SLOT) as f64 + 40.0 + 80.0 * random.fraction();
            let mut amplitude = amplitude;
            if busy > 0.0 && slot >= 2 * AIRCRAFT {
                start = (2 * AIRCRAFT * SLOT) as f64 + random.fraction() * frames as f64 / busy * 2.4e6;
                amplitude *= 10f64.powf(random.fraction() * 25.0 / 20.0);
            }
            let drift = drift * (2.0 * random.fraction() - 1.0) / 120e-6;
            transmissions.push(Transmission { frame, start, amplitude, offset: offset * random.normal().0, drift, phase: random.fraction(), steady, ..Transmission::default() });
        };
        for index in 0..2 * AIRCRAFT {
            let frame = frame(&mut random, 17, addresses[index % AIRCRAFT]);
            known.insert(hex(&frame));
            add(&mut random, frame, receiver.amplitude(25.0));
        }
        let amplitude = receiver.amplitude(level);
        let mut numbers = [0; 3];
        for index in 0..frames {
            let aircraft = addresses[(random.bits() % AIRCRAFT as u64) as usize];
            let (kind, frame) = match index % 10 {
                0..=4 => (0, frame(&mut random, 17, aircraft)),
                5 => (1, { let new = 0x80_0000 + (random.bits() % 0x40_0000) as u32; frame(&mut random, 11, new) }),
                _ => (2, { let format = [0, 4, 5, 16, 20, 21][(random.bits() % 6) as usize]; frame(&mut random, format, aircraft) }),
            };
            numbers[kind] += 1;
            sent.insert(hex(&frame), kind);
            add(&mut random, frame, amplitude);
        }
        let air = if busy > 0.0 { (frames as f64 / busy * 2.4e6) as usize } else { frames * SLOT };
        let samples = 2 * AIRCRAFT * SLOT + air + 500 + (number("silence", "0") * 2.4e6) as usize;
        let recording = receiver.record(&transmissions, samples);
        if let Some(name) = settings.get("save") {
            std::fs::write(name, &recording).expect("the recording is written");
        }
        // received per kind, invented
        let judge = |name: &str, lines: Vec<Line>| {
            let mut received = [0usize; 3];
            let mut invented = 0;
            for line in lines.iter().map(|line| &line.frame).collect::<HashSet<_>>() {
                match sent.get(line) {
                    Some(&kind) => received[kind] += 1,
                    None if known.contains(line) => {}
                    None => {
                        invented += 1;
                        // Which frame was it really?
                        let differ = |other: &str| digits(other).zip(digits(line)).map(|(a, b)| (a ^ b).count_ones()).sum::<u32>();
                        let nearest = sent.keys().filter(|other| other.len() == line.len()).min_by_key(|other| differ(other));
                        if let Some(nearest) = nearest {
                            eprintln!("{name} invented {line}, {} bits away from {nearest}", differ(nearest));
                        }
                    }
                }
            }
            (received, invented)
        };
        let (ours, repaired, theirs) = decode(&recording[..], &config, readsb());
        let (received, invented) = judge("Glint", ours);
        let percent = |received: [usize; 3]| [0, 1, 2].map(|kind| 100.0 * received[kind] as f64 / numbers[kind].max(1) as f64);
        let [a, b, c] = percent(received);
        print!("{level:>5} | {a:>6.1} {b:>6.1} {c:>6.1} {repaired:>6} {invented:>5} | ");
        if program.is_empty() {
            println!();
            continue;
        }
        let (theirs, invented) = judge(opponent, theirs);
        let [a, b, c] = percent(theirs);
        println!("{a:>6.1} {b:>6.1} {c:>6.1} {invented:>6}");
        for kind in 0..3 {
            totals[0][kind] += received[kind];
            totals[1][kind] += theirs[kind];
        }
    }
    if !program.is_empty() {
        for (kind, name) in KINDS.iter().enumerate() {
            println!("{name}: Glint {}, {opponent} {}", totals[0][kind], totals[1][kind]);
        }
    }
}
