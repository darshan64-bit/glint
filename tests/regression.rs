// SPDX-FileCopyrightText: 2026 darshan64-bit
// SPDX-License-Identifier: MIT

//! Recordings that never change, each with a list of what was sent. Every version of Glint has to find at least as much
//! in them as the versions before, and nothing that was not sent. The example `recordings` has made them.

use glint::aircraft::Tracker;
use glint::cpr::Place;
use glint::crc;
use glint::dsp::{Config, Demodulator, Frame, Judge};
use glint::position::Station;
use std::collections::BTreeMap;

/// Believes like the program does, and notes down what it believes.
struct Listener {
    tracker: Tracker,
    heard: Vec<(u64, Vec<u8>)>,
}

impl Judge for Listener {
    fn believe(&mut self, frame: &Frame) -> bool {
        let believed = self.tracker.receive(frame).is_some();
        if believed {
            self.heard.push((frame.tick, frame.bytes().to_vec()));
        }
        believed
    }

    fn expected(&self, format: u8) -> &[u32] {
        self.tracker.addresses().expected(format)
    }
}

struct Sent {
    tick: u64,
    message: Vec<u8>,
    found: bool,
}

struct Aircraft<'a> {
    address: u32,
    callsign: &'a str,
    squawk: u16,
    feet: i32,
    place: Place,
}

fn digits(hex: &str) -> Vec<u8> {
    (0..hex.len()).step_by(2).map(|at| u8::from_str_radix(&hex[at..at + 2], 16).expect("digits")).collect()
}

/// Decodes a recording. `before` tells how many messages of each format have been found in it so far. Returns how many
/// answers to a radar name the wrong one: nothing protects its code.
fn check(name: &str, recording: &[u8], list: &str, before: &[(u8, usize)]) -> usize {
    let (mut sent, mut cast) = (Vec::new(), Vec::new());
    for line in list.lines().filter(|line| !line.starts_with('#')) {
        let words: Vec<&str> = line.split(' ').collect();
        if let ["aircraft", address, callsign, squawk, feet, latitude, longitude] = words[..] {
            let number = |text: &str| text.parse::<f64>().expect("a number");
            let place = Place { latitude: number(latitude), longitude: number(longitude) };
            cast.push(Aircraft { address: u32::from_str_radix(address, 16).unwrap(), callsign, squawk: u16::from_str_radix(squawk, 16).unwrap(), feet: number(feet) as i32, place });
        } else {
            sent.push(Sent { tick: (words[0].parse::<f64>().expect("a number") * 5.0).round() as u64, message: digits(words[2]), found: false });
        }
    }
    let tracker = Tracker::new(Station { place: Some(Place { latitude: 51.5, longitude: -0.12 }), ..Station::default() });
    let mut listener = Listener { tracker, heard: Vec::new() };
    let mut demodulator = Demodulator::new(Config::default());
    demodulator.push(recording, &mut listener);
    demodulator.finish(&mut listener);

    let mut found: BTreeMap<u8, usize> = BTreeMap::new();
    let (mut invented, mut other_radar) = (Vec::new(), 0);
    for (tick, bytes) in &listener.heard {
        let format = crc::format(bytes);
        // The code of a radar in a format 11 is in the last bits. The address is protected, unless the code is wrong.
        let same = |sent: &Sent| sent.message == *bytes || format == 11 && sent.message[..4] == bytes[..4];
        match sent.iter_mut().find(|sent| !sent.found && sent.tick.abs_diff(*tick) <= 3 && same(sent)) {
            Some(sent) => {
                sent.found = true;
                other_radar += usize::from(sent.message != *bytes);
                *found.entry(format).or_default() += 1;
            }
            None => invented.push(format!("{bytes:02X?} at {tick}")),
        }
    }
    println!("{name}: {} of {} messages, {other_radar} name another radar, by format: {found:?}", listener.heard.len() - invented.len(), sent.len());
    assert!(invented.is_empty(), "{name}: never sent: {invented:#?}");
    assert!(found.keys().all(|format| matches!(format, 0 | 4 | 5 | 11 | 16 | 17 | 18 | 20 | 21)), "{name}: a format that Glint does not know: {found:?}");
    // Computers round differently, so single messages at the edge may come and go.
    let (now, all) = (found.values().sum::<usize>(), before.iter().map(|(_, count)| count).sum::<usize>());
    assert!(now + all / 100 >= all, "{name}: only {now} messages, not {all}");
    for (format, before) in before {
        let now = found.get(format).copied().unwrap_or(0);
        assert!(now + 1 + before / 50 >= *before, "{name}: only {now} messages of format {format}, not {before}");
    }

    // What is known of the aircraft in the end.
    let now = recording.len() as u64 / 2 * 5;
    for aircraft in listener.tracker.aircraft(now).filter(|aircraft| aircraft.address >> 16 == 0xF0) {
        let real = cast.iter().find(|real| real.address == aircraft.address).unwrap_or_else(|| panic!("{name}: {:06X} does not exist", aircraft.address));
        let away = aircraft.fix().map_or(0.0, |fix| fix.place.distance(real.place));
        assert!(away < 10.0, "{name}: {} is {away} m away from its place", real.callsign);
        assert!(aircraft.altitude.last().is_none_or(|feet| (feet - real.feet).abs() <= 25), "{name}: {}: altitude {:?}", real.callsign, aircraft.altitude.last());
        assert!(aircraft.squawk.last().is_none_or(|squawk| squawk == real.squawk), "{name}: {}: squawk {:?}", real.callsign, aircraft.squawk.last());
        assert!(aircraft.callsign.last().is_none_or(|callsign| callsign.as_str().trim() == real.callsign), "{name}: {}: callsign {:?}", real.callsign, aircraft.callsign.last());
    }
    other_radar
}

macro_rules! check {
    ($name:literal, $($before:expr),*) => {
        check($name, include_bytes!(concat!("recordings/", $name, ".iq")), include_str!(concat!("recordings/", $name, ".txt")), &[$($before),*])
    };
}

#[test]
fn every_format() {
    assert_eq!(check!("formats", (0, 20), (4, 19), (5, 18), (11, 52), (16, 20), (17, 97), (18, 98), (20, 20), (21, 19)), 0);
}

#[test]
fn weak_messages() {
    assert!(check!("weak", (0, 22), (4, 30), (5, 29), (11, 87), (16, 35), (17, 157), (20, 40), (21, 24)) <= 4);
}

#[test]
fn noise_in_gusts() {
    assert!(check!("gusts", (0, 32), (4, 17), (5, 41), (11, 76), (16, 25), (17, 134), (20, 32), (21, 21)) <= 4);
}

#[test]
fn a_busy_sky() {
    assert!(check!("crowd", (0, 12), (4, 12), (5, 9), (11, 33), (16, 20), (17, 85), (20, 12), (21, 10)) <= 2);
}

#[test]
fn damaged_messages() {
    assert!(check!("damaged", (11, 17), (17, 39)) <= 4);
}

#[test]
fn nothing_but_noise() {
    assert_eq!(check!("nothing", (11, 12), (17, 24)), 0);
}
