// SPDX-FileCopyrightText: 2026 darshan64-bit
// SPDX-License-Identifier: MIT

//! Creates the recordings in `tests/recordings`, each with a list of what was sent. They never change, so that every
//! version of Glint has to find in them what the versions before have found. This only writes those that are missing:
//!
//!     cargo run --release --example recordings
//!
//! Everything in them is artificial, because a recording from a real antenna tells where it stands.

use glint::cpr::Place;
use glint::crc;
use glint::synth::{frames, old_reply, Filter, Random, Receiver, Transmission};
use std::fmt::Write;
use std::path::Path;

const CITY: Place = Place { latitude: 51.5, longitude: -0.12 };
/// Samples from one message to the next, if they do not overlap.
const SLOT: usize = 420;
/// From here on every aircraft is known.
const KNOWN: usize = 40 * SLOT;

struct Aircraft {
    address: u32,
    callsign: String,
    squawk: u16,
    place: Place,
    feet: i32,
    speed: (i32, i32),
}

impl Aircraft {
    /// The addresses follow each other, like those of the aircraft of an airline. So it does not take many wrong bits
    /// to mistake one for the other.
    fn new(index: u32, random: &mut Random) -> Self {
        let mut between = |from: f64, to: f64| from + (to - from) * random.fraction();
        Self {
            address: 0xF0_0001 + index,
            callsign: format!("GLINT{}", index + 1),
            squawk: (0..4).fold(0, |code, _| code << 4 | between(1.0, 7.0) as u16),
            place: Place { latitude: CITY.latitude + between(-0.8, 0.8), longitude: CITY.longitude + between(-1.3, 1.3) },
            feet: between(60.0, 400.0) as i32 * 100,
            speed: (between(-450.0, 450.0) as i32, between(-450.0, 450.0) as i32),
        }
    }

    /// One of the 12 kinds of messages that it sends.
    fn message(&self, kind: usize) -> Vec<u8> {
        let register = frames::callsign_register(&self.callsign);
        match kind % 12 {
            0 => frames::squitter(17, 5, self.address, frames::airborne(self.place, self.feet, false)),
            1 => frames::squitter(17, 5, self.address, frames::airborne(self.place, self.feet, true)),
            2 => frames::squitter(17, 5, self.address, frames::callsign(&self.callsign)),
            3 => frames::squitter(17, 5, self.address, frames::velocity(self.speed.0, self.speed.1, 0)),
            4 => frames::all_call(self.address),
            5 => frames::all_call_of(self.address, 9),
            6 => frames::altitude_reply(self.address, self.feet),
            7 => frames::squawk_reply(self.address, self.squawk),
            8 => frames::air_reply(self.address, self.feet),
            9 => frames::long_air_reply(self.address, self.feet, 0),
            10 => frames::register_reply(self.address, self.feet, register),
            _ => frames::register_squawk_reply(self.address, self.squawk, register),
        }
    }
}

struct Scene {
    name: &'static str,
    receiver: Receiver,
    random: Random,
    aircraft: Vec<Aircraft>,
    transmissions: Vec<Transmission>,
    list: String,
}

impl Scene {
    /// A scene with 12 aircraft, which arrive clearly at first: two positions and an answer to a radar of each.
    fn new(name: &'static str, seed: u64, noise: f64, gusts: f64) -> Self {
        let mut random = Random::new(seed);
        let aircraft: Vec<_> = (0..12).map(|index| Aircraft::new(index, &mut random)).collect();
        let mut list = format!("# {name}.iq: the aircraft, then every message with its start in samples, its strength in dB above the noise and its content.\n# If there is a second content, that is how it was sent: with wrong bits.\n");
        for Aircraft { address, callsign, squawk, place, feet, .. } in &aircraft {
            writeln!(list, "aircraft {address:06X} {callsign} {squawk:04X} {feet} {:.6} {:.6}", place.latitude, place.longitude).expect("a string");
        }
        let receiver = Receiver::new(Filter::Steep, noise, random.bits()).with_gusts(gusts);
        let mut scene = Self { name, receiver, random, aircraft, transmissions: Vec::new(), list };
        for slot in 0..36 {
            let message = scene.aircraft[slot % 12].message([0, 1, 5][slot / 12]);
            scene.send_in(slot, 28.0, message);
        }
        scene
    }

    fn between(&mut self, from: f64, to: f64) -> f64 {
        from + (to - from) * self.random.fraction()
    }

    /// Any message of any aircraft.
    fn any_message(&mut self) -> Vec<u8> {
        let (aircraft, kind) = ((self.random.bits() % 12) as usize, (self.random.bits() % 12) as usize);
        self.aircraft[aircraft].message(kind)
    }

    /// Sends a message on the way to which these bits were turned around.
    fn send(&mut self, start: f64, strength: f64, message: Vec<u8>, wrong: &[usize]) {
        // The generator counts in twentieths of a sample.
        let start = (start * 20.0).round() / 20.0;
        let mut sent = message.clone();
        wrong.iter().for_each(|bit| sent[bit / 8] ^= 0x80 >> (bit % 8));
        let hex = |bytes: &[u8]| bytes.iter().fold(String::new(), |text, byte| format!("{text}{byte:02X}"));
        write!(self.list, "{start:.2} {strength:.1} {}", hex(&message)).expect("a string");
        self.list.push_str(&if wrong.is_empty() { "\n".to_owned() } else { format!(" {}\n", hex(&sent)) });
        self.add(Transmission { frame: sent, start, amplitude: self.receiver.amplitude(strength), ..Transmission::default() });
    }

    /// The same in a slot of its own.
    fn send_in(&mut self, slot: usize, strength: f64, message: Vec<u8>) {
        let start = (slot * SLOT) as f64 + 20.0 + self.between(0.0, 30.0);
        self.send(start, strength, message, &[]);
    }

    /// Transmitters are off frequency, and drift a little. In one of six, every pulse starts at a phase of its own.
    fn add(&mut self, transmission: Transmission) {
        let (offset, phase) = (120_000.0 * self.random.normal().0, self.random.fraction());
        let (drift, steady) = (self.between(-10_000.0, 10_000.0) / 120e-6, self.random.fraction() > 1.0 / 6.0);
        self.transmissions.push(Transmission { offset, drift, phase, steady, ..transmission });
    }

    /// Answers of old transponders that begin between these samples.
    fn add_old_replies(&mut self, count: usize, from: usize, to: usize, strengths: (f64, f64)) {
        for _ in 0..count {
            let (start, strength) = (self.between(from as f64, to as f64), self.between(strengths.0, strengths.1));
            let pulses = old_reply(self.random.bits() as u16 & 0x7777);
            self.add(Transmission { pulses, start, amplitude: self.receiver.amplitude(strength), ..Transmission::default() });
        }
    }

    fn write(mut self, folder: &Path, samples: usize) {
        let [recording, list] = ["iq", "txt"].map(|end| folder.join(format!("{}.{end}", self.name)));
        if recording.exists() {
            println!("{} exists already", recording.display());
            return;
        }
        std::fs::write(&recording, self.receiver.record(&self.transmissions, samples)).expect("the recording is written");
        std::fs::write(list, self.list).expect("the list is written");
        println!("{}: {samples} samples", recording.display());
    }
}

fn main() {
    let folder = Path::new("tests/recordings");
    std::fs::create_dir_all(folder).expect("the folder is there");

    // Every message that Glint knows, at every time between two samples, and too strong for the converter as well. And
    // all formats that it does not know: it must say nothing about them.
    let mut scene = Scene::new("formats", 1, 3.0, 0.0);
    let ground_stations = include_str!("../tests/format18.txt").lines().filter(|line| !line.starts_with('#')).flat_map(|line| line.split(' ').skip(3));
    let digits = |hex: &str| (0..hex.len()).step_by(2).map(|at| u8::from_str_radix(&hex[at..at + 2], 16).expect("digits")).collect::<Vec<u8>>();
    let mut messages: Vec<Vec<u8>> = ground_stations.map(digits).collect();
    messages.extend((0..240).map(|index| scene.aircraft[index % 11].message(index / 20)));
    for format in (0..32).filter(|format| !matches!(format, 0 | 4 | 5 | 11 | 16 | 17 | 18 | 20 | 21)) {
        let mut frame: Vec<u8> = (0..crc::Length::of_format(format).bytes()).map(|_| scene.random.bits() as u8).collect();
        frame[0] = format << 3;
        crc::seal(&mut frame, scene.aircraft[0].address);
        messages.push(frame);
    }
    let count = messages.len();
    for (index, message) in messages.into_iter().enumerate() {
        let strength = scene.between(18.0, 45.0);
        let start = (KNOWN + index * SLOT) as f64 + 20.0 + (index % 20) as f64 / 20.0;
        scene.send(start, strength, message, &[]);
    }
    scene.write(folder, KNOWN + (count + 1) * SLOT);

    // At the edge of the noise.
    let mut scene = Scene::new("weak", 2, 4.0, 0.0);
    for index in 0..540 {
        let (strength, message) = (scene.between(6.0, 13.0), scene.any_message());
        scene.send_in(40 + index, strength, message);
    }
    scene.write(folder, KNOWN + 541 * SLOT);

    // A mobile phone tower nearby.
    let mut scene = Scene::new("gusts", 3, 3.0, 10.0);
    for index in 0..540 {
        let (strength, message) = (scene.between(9.0, 24.0), scene.any_message());
        scene.send_in(40 + index, strength, message);
    }
    scene.write(folder, KNOWN + 541 * SLOT);

    // A very busy sky: 3,000 messages in a second and 10,000 answers of old transponders. Many overlap.
    let mut scene = Scene::new("crowd", 4, 3.0, 0.0);
    let air = 240_000;
    for _ in 0..300 {
        let (start, strength, message) = (scene.between(KNOWN as f64, (KNOWN + air) as f64), scene.between(8.0, 33.0), scene.any_message());
        scene.send(start, strength, message, &[]);
    }
    scene.add_old_replies(1000, KNOWN, KNOWN + air, (5.0, 30.0));
    scene.write(folder, KNOWN + air + SLOT);

    // Clear messages with one to six wrong bits, every third one from an aircraft that nobody knows.
    let mut scene = Scene::new("damaged", 5, 3.0, 0.0);
    for index in 0..480 {
        let mut message = scene.any_message();
        if index % 3 == 2 {
            let stranger = Aircraft { address: 0xF0_0100 + (scene.random.bits() % 0xF00) as u32, ..Aircraft::new(20, &mut scene.random) };
            message = stranger.message(index / 3);
        }
        let mut wrong = Vec::new();
        while wrong.len() < 1 + index / 3 % 6 {
            let bit = (scene.random.bits() % (8 * message.len()) as u64) as usize;
            if !wrong.contains(&bit) {
                wrong.push(bit);
            }
        }
        let start = (KNOWN + index * SLOT) as f64 + 20.0 + scene.between(0.0, 30.0);
        scene.send(start, 22.0, message, &wrong);
    }
    scene.write(folder, KNOWN + 481 * SLOT);

    // Everything but messages: noise in gusts, 20,000 answers of old transponders in a second, carriers, and rows of
    // pulses that have the shape of a message, but no meaning.
    let mut scene = Scene::new("nothing", 6, 4.0, 8.0);
    scene.add_old_replies(2000, KNOWN, KNOWN + air, (5.0, 35.0));
    for index in 0..240 {
        let (start, strength) = (scene.between(KNOWN as f64, (KNOWN + air) as f64), scene.between(5.0, 35.0));
        let pulses = if index % 6 == 0 {
            vec![(0.0, scene.between(5.0, 300.0))]
        } else {
            let random = &mut scene.random;
            (0..112).map(|bit| (f64::from(bit) + 0.5 * (random.bits() % 2) as f64, 0.45)).collect()
        };
        scene.add(Transmission { pulses, start, amplitude: scene.receiver.amplitude(strength), ..Transmission::default() });
    }
    scene.write(folder, KNOWN + air + 2 * SLOT);
}
