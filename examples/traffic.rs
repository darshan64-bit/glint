// SPDX-FileCopyrightText: 2026 darshan64-bit
// SPDX-License-Identifier: MIT

//! Creates the signals of a few aircraft over London, in the format of `rtl_sdr`: to try Glint and the programs
//! that work with it without a radio.
//!
//!     cargo run --release --example traffic -- [name=value ...] | glint --iq-file - --throttle ...
//!
//! seconds=60     how long
//! aircraft=12    how many; the first one is on the ground, the second one does not tell its place
//! seed=1         other aircraft
//! steady=0       1: not faster than a real stick
//!
//! The aircraft do not exist. Their addresses are from the range that is reserved for temporary use.

use glint::cpr::Place;
use glint::dsp::SAMPLE_RATE;
use glint::synth::{frames, Filter, Random, Receiver, Transmission};
use std::io::Write;
use std::time::{Duration, Instant};

const CITY: Place = Place { latitude: 51.5, longitude: -0.12 };
const NOISE: f64 = 4.0;

struct Aircraft {
    address: u32,
    callsign: String,
    squawk: u16,
    place: Place,
    feet: i32,
    /// Speed to the east and to the north, in knots.
    speed: (i32, i32),
    /// In feet per minute.
    climb: i32,
    /// Strength of its pulses above the noise, in dB.
    strength: f64,
    /// The next position is an odd one.
    odd: bool,
}

impl Aircraft {
    fn new(index: u32, random: &mut Random) -> Self {
        let mut between = |from: f64, to: f64| from + (to - from) * random.fraction();
        let (track, speed) = (between(0.0, std::f64::consts::TAU), between(250.0, 480.0));
        Self {
            address: 0xF0_0001 + index,
            callsign: format!("GLINT{}", index + 1),
            // Digits from 0 to 7.
            squawk: (0..4).fold(0, |code, _| code << 4 | between(1.0, 8.0) as u16),
            place: Place { latitude: CITY.latitude + between(-0.8, 0.8), longitude: CITY.longitude + between(-1.3, 1.3) },
            feet: between(100.0, 400.0) as i32 * 100,
            speed: ((speed * track.sin()) as i32, (speed * track.cos()) as i32),
            climb: between(-20.0, 20.0) as i32 * 64,
            strength: between(12.0, 28.0),
            odd: false,
        }
    }

    /// What it sends in one second.
    fn messages(&mut self, index: u32, second: u32) -> Vec<Vec<u8>> {
        let squitter = |content| frames::squitter(17, 5, self.address, content);
        let mut messages = vec![frames::all_call(self.address), frames::altitude_reply(self.address, self.feet), frames::squawk_reply(self.address, self.squawk)];
        if index == 1 {
            return messages;
        }
        for _ in 0..2 {
            messages.push(squitter(if index == 0 { frames::surface(CITY, self.odd) } else { frames::airborne(self.place, self.feet, self.odd) }));
            self.odd = !self.odd;
        }
        if index > 0 {
            messages.extend([(); 2].map(|()| squitter(frames::velocity(self.speed.0, self.speed.1, self.climb))));
        }
        if second % 5 == index % 5 {
            messages.push(squitter(frames::callsign(&self.callsign)));
        }
        messages
    }

    /// One second later.
    fn fly(&mut self) {
        // One minute of latitude is one nautical mile.
        self.place.latitude += f64::from(self.speed.1) / 3600.0 / 60.0;
        self.place.longitude += f64::from(self.speed.0) / 3600.0 / 60.0 / self.place.latitude.to_radians().cos();
    }
}

fn main() {
    let (mut seconds, mut count, mut seed, mut steady) = (60, 12, 1, 0);
    for argument in std::env::args().skip(1) {
        let number = |text: &str| text.parse().unwrap_or_else(|_| panic!("{text:?} is not a number"));
        match argument.split_once('=') {
            Some(("seconds", value)) => seconds = number(value),
            Some(("aircraft", value)) => count = number(value),
            Some(("seed", value)) => seed = number(value),
            Some(("steady", value)) => steady = number(value),
            _ => panic!("unknown: {argument:?}. The first lines of examples/traffic.rs tell what is possible"),
        }
    }
    let mut random = Random::new(u64::from(seed));
    let mut aircraft: Vec<_> = (0..count).map(|index| Aircraft::new(index, &mut random)).collect();
    let mut receiver = Receiver::new(Filter::Steep, NOISE, u64::from(seed) + 1);
    let mut out = std::io::stdout().lock();
    let start = Instant::now();
    for second in 0..seconds {
        let mut transmissions = Vec::new();
        for (index, aircraft) in (0..).zip(&mut aircraft) {
            for frame in aircraft.messages(index, second) {
                transmissions.push(Transmission {
                    frame,
                    // None is cut off at the end of the second.
                    start: random.fraction() * f64::from(SAMPLE_RATE - 400),
                    amplitude: receiver.amplitude(aircraft.strength),
                    offset: 100_000.0 * (random.fraction() - 0.5),
                    phase: random.fraction(),
                    ..Transmission::default()
                });
            }
            aircraft.fly();
        }
        let recording = receiver.record(&transmissions, SAMPLE_RATE as usize);
        for (part, samples) in (0..20).zip(recording.chunks(recording.len() / 20)) {
            if steady > 0 {
                std::thread::sleep((Duration::from_secs(second.into()) + Duration::from_millis(50 * part)).saturating_sub(start.elapsed()));
            }
            if out.write_all(samples).is_err() {
                // Nobody wants to have more.
                return;
            }
        }
    }
}
