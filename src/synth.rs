// SPDX-FileCopyrightText: 2026 darshan64-bit
// SPDX-License-Identifier: MIT

//! Test signals: Mode S transmissions as an RTL-SDR stick would deliver them.
//!
//! Only for tests and measurements, the decoder itself never uses this module. Everything comes from
//! a seed, so every run sees exactly the same signals.
//!
//! What is modelled: pulses with sloped edges, any start time (in steps of 1/20 sample), a carrier
//! that is off frequency, the filter of the receiver, noise, and the 8-bit converter with its
//! limits. What is not: echoes, drifting transmitters, Mode A/C replies.

use std::f64::consts::{PI, TAU};

/// Fine steps per sample. The signal is calculated at 48 MHz and then filtered down to 2.4 MHz.
const FINE: usize = 20;
/// Fine steps per half bit (0.5 µs).
const HALF_BIT: usize = 24;
/// Half bits in the preamble (8 µs).
const PREAMBLE: usize = 16;
/// The half bits of the preamble that carry a pulse: 0, 1, 3.5 and 4.5 µs.
const PREAMBLE_PULSES: [usize; 4] = [0, 2, 7, 9];

/// A small random number generator (SplitMix64). Good enough for noise, not for secrets.
pub struct Random(u64);

impl Random {
    /// The same seed always gives the same numbers.
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    /// 64 random bits.
    pub fn bits(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut mixed = self.0;
        mixed = (mixed ^ mixed >> 30).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        mixed = (mixed ^ mixed >> 27).wrapping_mul(0x94D0_49BB_1331_11EB);
        mixed ^ mixed >> 31
    }

    /// A number from 0 up to, but not including, 1.
    pub fn fraction(&mut self) -> f64 {
        (self.bits() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// Two independent normally distributed numbers with mean 0 and standard deviation 1.
    pub fn normal(&mut self) -> (f64, f64) {
        let radius = (-2.0 * (1.0 - self.fraction()).ln()).sqrt();
        let (sin, cos) = (TAU * self.fraction()).sin_cos();
        (radius * cos, radius * sin)
    }
}

/// One frame on its way to the receiver.
#[derive(Clone, Debug)]
pub struct Transmission {
    /// The frame, 7 or 14 bytes.
    pub frame: Vec<u8>,
    /// When the first preamble pulse begins, in samples. Rounded to 1/20 sample.
    pub start: f64,
    /// Strength of a steady carrier as strong as the pulses, in steps of the 8-bit converter.
    pub amplitude: f64,
    /// How far the carrier is off, in Hz.
    pub offset: f64,
    /// How much further it is off after each second, in Hz. Real transmitters drift a little in a frame.
    pub drift: f64,
    /// Phase of the carrier at the start, in turns.
    pub phase: f64,
    /// Whether the carrier swings on between the pulses. If not, every pulse starts at a phase of its own.
    pub steady: bool,
}

impl Default for Transmission {
    fn default() -> Self {
        Self { frame: Vec::new(), start: 0.0, amplitude: 0.0, offset: 0.0, drift: 0.0, phase: 0.0, steady: true }
    }
}

/// How the receiver limits its bandwidth.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    /// Every sample is the mean over its own 0.42 µs. The simplest model there is.
    Mean,
    /// A steep filter, flat to about 1 MHz and closed at 1.4 MHz. Its samples also feel a little of
    /// what comes before and after them, as in the filter of a real RTL2832U.
    Steep,
}

impl Filter {
    /// Weights in fine steps, centred on the middle of a sample. They add up to 1.
    fn weights(self) -> Vec<f32> {
        let weights: Vec<f64> = match self {
            Self::Mean => vec![1.0; FINE],
            Self::Steep => {
                let side = 3.0;
                let count = (2.0 * side) as usize * FINE;
                (0..count)
                    .map(|step| {
                        let at = (step as f64 + 0.5) / FINE as f64 - side;
                        let edge = 1.2 / 2.4 * TAU * at;
                        let wave = if edge == 0.0 { 1.0 } else { edge.sin() / edge };
                        wave * (0.5 + 0.5 * (PI * at / side).cos())
                    })
                    .collect()
            }
        };
        let sum: f64 = weights.iter().sum();
        weights.iter().map(|weight| (weight / sum) as f32).collect()
    }
}

/// A receiver with its own noise.
pub struct Receiver {
    weights: Vec<f32>,
    noise: f64,
    /// So many times stronger the noise is during a gust.
    gusts: f64,
    random: Random,
}

impl Receiver {
    /// `noise` is the standard deviation of I and of Q, in steps of the 8-bit converter.
    pub fn new(filter: Filter, noise: f64, seed: u64) -> Self {
        Self { weights: filter.weights(), noise, gusts: 1.0, random: Random::new(seed) }
    }

    /// The same receiver near something that makes noise in gusts, a mobile phone tower for example: half of
    /// the time its noise is so many decibels stronger, for 70 to 500 µs each.
    pub fn with_gusts(self, stronger: f64) -> Self {
        Self { gusts: 10f64.powf(stronger / 20.0), ..self }
    }

    /// The amplitude that arrives with this signal-to-noise ratio in decibels: the power of a pulse
    /// against the power of the noise in the full 2.4 MHz, without gusts.
    pub fn amplitude(&self, ratio: f64) -> f64 {
        self.noise * (2.0 * 10f64.powf(ratio / 10.0)).sqrt()
    }

    /// Records `samples` samples as I and Q in turns, one byte each, like `rtl_sdr` writes them.
    pub fn record(&mut self, transmissions: &[Transmission], samples: usize) -> Vec<u8> {
        let mut signal = vec![(0f32, 0f32); samples];
        for transmission in transmissions {
            self.add(transmission, &mut signal);
        }
        let mut recording = Vec::with_capacity(2 * samples);
        let (mut strength, mut left) = (self.noise * self.gusts, 0);
        for (i, q) in signal {
            if self.gusts != 1.0 {
                if left == 0 {
                    strength = if strength == self.noise { self.noise * self.gusts } else { self.noise };
                    left = 168 + (self.random.fraction() * 1032.0) as usize;
                }
                left -= 1;
            }
            let (noise_i, noise_q) = self.random.normal();
            for (value, noise) in [(i, noise_i), (q, noise_q)] {
                // The converter has no step for exactly 0: its middle lies between 127 and 128.
                recording.push((127.5 + f64::from(value) + noise * strength).round().clamp(0.0, 255.0) as u8);
            }
        }
        recording
    }

    fn add(&self, transmission: &Transmission, signal: &mut [(f32, f32)]) {
        let wave = modulate(transmission);
        let start = (transmission.start * FINE as f64).round() as i64;
        let middle = (FINE / 2) as i64 - (self.weights.len() / 2) as i64;
        let first = (start - middle - self.weights.len() as i64).div_euclid(FINE as i64).max(0);
        for (index, sample) in signal.iter_mut().enumerate().skip(first as usize) {
            // Where the first weight of this sample lies within the transmission.
            let from = (index * FINE) as i64 + middle - start;
            if from >= wave.len() as i64 {
                break;
            }
            let before = (-from).clamp(0, self.weights.len() as i64) as usize;
            let wave = &wave[from.max(0) as usize..];
            for (weight, (i, q)) in self.weights[before..].iter().zip(wave) {
                sample.0 += weight * i;
                sample.1 += weight * q;
            }
        }
    }
}

/// The transmission in fine steps, as I and Q.
fn modulate(transmission: &Transmission) -> Vec<(f32, f32)> {
    let bits = transmission.frame.len() * 8;
    let mut pulses = vec![false; PREAMBLE + 2 * bits];
    for half in PREAMBLE_PULSES {
        pulses[half] = true;
    }
    for bit in 0..bits {
        // A 1 has its pulse in the first half of the bit, a 0 in the second half.
        let one = transmission.frame[bit / 8] >> (7 - bit % 8) & 1 == 1;
        pulses[PREAMBLE + 2 * bit + usize::from(!one)] = true;
    }
    let on = |half: i64| usize::try_from(half).ok().and_then(|half| pulses.get(half)).copied().unwrap_or(false);
    // Edges of about 0.08 µs, inside what the standard allows, half way up at the nominal time.
    let slope = 4;
    let rate = 2_400_000.0 * FINE as f64;
    let mut random = Random::new(transmission.start.to_bits());
    // Two pulses in a row are one long pulse, so only a pause can change the phase.
    let mut phase = transmission.phase;
    let phases: Vec<f64> = pulses
        .iter()
        .map(|&on| {
            if !on && !transmission.steady {
                phase = random.fraction();
            }
            phase
        })
        .collect();
    (-(slope as i64) / 2..((pulses.len() * HALF_BIT) as i64 + slope as i64 / 2))
        .skip(slope / 2)
        .map(|step| {
            let half = step.div_euclid(HALF_BIT as i64);
            let inside = step.rem_euclid(HALF_BIT as i64) as f64 + 0.5;
            let level = |on: bool| f64::from(u8::from(on));
            let edge = slope as f64 / 2.0;
            let (now, before, after) = (level(on(half)), level(on(half - 1)), level(on(half + 1)));
            let left = inside / edge;
            let right = (HALF_BIT as f64 - inside) / edge;
            let height = if left < 1.0 {
                (now + before) / 2.0 + (now - before) / 2.0 * left
            } else if right < 1.0 {
                (now + after) / 2.0 + (now - after) / 2.0 * right
            } else {
                now
            };
            let time = step as f64 / rate;
            let phase = phases[half.clamp(0, phases.len() as i64 - 1) as usize];
            let (sin, cos) = (TAU * (phase + (transmission.offset + transmission.drift * time / 2.0) * time)).sin_cos();
            let height = height * transmission.amplitude;
            ((height * cos) as f32, (height * sin) as f32)
        })
        .collect()
}

/// Frames as aircraft send them, for tests.
pub mod frames {
    use crate::cpr::{Encoded, Place};
    use crate::{crc, modes};

    fn sealed(mut frame: Vec<u8>, overlay: u32) -> Vec<u8> {
        frame.extend_from_slice(&[0; 3]);
        crc::seal(&mut frame, overlay);
        frame
    }

    /// DF 17 or 18 with this content, 56 bits. `control` is the capability or the control field.
    pub fn squitter(format: u8, control: u8, address: u32, content: u64) -> Vec<u8> {
        let mut frame = vec![format << 3 | control];
        frame.extend_from_slice(&address.to_be_bytes()[1..]);
        frame.extend_from_slice(&content.to_be_bytes()[1..]);
        sealed(frame, 0)
    }

    /// The 13 bits of an altitude in feet, in steps of 25.
    pub fn altitude_code(feet: i32) -> u32 {
        let steps = ((feet + 1000) / 25) as u32;
        (steps & 0x7E0) << 2 | (steps & 0x10) << 1 | 0x10 | steps & 0xF
    }

    /// The content of a position message from the air.
    pub fn airborne(place: Place, feet: i32, odd: bool) -> u64 {
        let code = u64::from(altitude_code(feet));
        let (latitude, longitude) = Encoded::new(place, odd, false).bits();
        11 << 51 | ((code & 0x1F80) >> 1 | code & 0x3F) << 36 | u64::from(odd) << 34 | u64::from(latitude) << 17 | u64::from(longitude)
    }

    /// The content of a position message from the ground, with a speed of 17 knots to the east.
    pub fn surface(place: Place, odd: bool) -> u64 {
        let (latitude, longitude) = Encoded::new(place, odd, true).bits();
        7 << 51 | 41 << 44 | 1 << 43 | 32 << 36 | u64::from(odd) << 34 | u64::from(latitude) << 17 | u64::from(longitude)
    }

    /// The content of a message about the speed above ground, in knots, and the climb in feet per minute.
    pub fn velocity(east: i32, north: i32, climb: i32) -> u64 {
        let part = |value: i32| (u64::from(value < 0), u64::from(value.unsigned_abs()) + 1);
        let ((west, east), (south, north), (sinks, climb)) = (part(east), part(north), part(climb / 64));
        19 << 51 | 1 << 48 | 1 << 43 | west << 42 | east << 32 | south << 31 | north << 21 | 1 << 20 | sinks << 19 | climb << 10
    }

    /// The content of a message with a callsign of capital letters, digits and spaces. The aircraft is a large one.
    pub fn callsign(callsign: &str) -> u64 {
        let text = format!("{callsign:8}");
        text.bytes().take(8).fold(4 << 3 | 3, |bits, letter| bits << 6 | u64::from(letter & 0x3F))
    }

    /// DF 4: the answer to a radar that asks for the altitude.
    pub fn altitude_reply(address: u32, feet: i32) -> Vec<u8> {
        let code = altitude_code(feet).to_be_bytes();
        sealed(vec![4 << 3, 0, code[2], code[3]], address)
    }

    /// DF 5: the answer to a radar that asks for the squawk. Its digits are written as in 0x7700.
    pub fn squawk_reply(address: u32, squawk: u16) -> Vec<u8> {
        let code: u32 = (0..13).map(|bit| 1 << bit).filter(|&bit| modes::squawk(bit) & squawk != 0).sum();
        sealed(vec![5 << 3, 0, (code >> 8) as u8, code as u8], address)
    }

    /// DF 20: an altitude together with 56 bits from a register of the aircraft.
    pub fn register_reply(address: u32, feet: i32, content: u64) -> Vec<u8> {
        let code = altitude_code(feet).to_be_bytes();
        let mut frame = vec![20 << 3, 0, code[2], code[3]];
        frame.extend_from_slice(&content.to_be_bytes()[1..]);
        sealed(frame, address)
    }

    /// DF 11: the answer to a call to all aircraft.
    pub fn all_call(address: u32) -> Vec<u8> {
        let mut frame = vec![11 << 3 | 5];
        frame.extend_from_slice(&address.to_be_bytes()[1..]);
        sealed(frame, 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn amplitude(recording: &[u8], sample: usize) -> f64 {
        let part = |byte: u8| f64::from(byte) - 127.5;
        part(recording[2 * sample]).hypot(part(recording[2 * sample + 1]))
    }

    #[test]
    fn gusts_make_the_noise_stronger_half_of_the_time() {
        let recording = Receiver::new(Filter::Mean, 4.0, 3).with_gusts(10.0).record(&[], 400_000);
        let powers: Vec<f64> = recording.chunks_exact(100).map(|piece| piece.iter().map(|&byte| (f64::from(byte) - 127.5).powi(2)).sum::<f64>() / 100.0).collect();
        // Pieces of 50 samples have a power near 16 or near 160. Some lie across a change.
        let near = |power: f64| powers.iter().filter(|&&piece| piece > 0.5 * power && piece < 2.0 * power).count() as f64 / powers.len() as f64;
        assert!((0.4..0.56).contains(&near(16.0)) && (0.4..0.56).contains(&near(160.0)), "{} {}", near(16.0), near(160.0));
    }

    #[test]
    fn noise_has_the_ordered_strength() {
        let mut receiver = Receiver::new(Filter::Mean, 6.0, 3);
        let recording = receiver.record(&[], 200_000);
        let mean = recording.iter().map(|&byte| f64::from(byte) - 127.5).sum::<f64>() / recording.len() as f64;
        let power = recording.iter().map(|&byte| (f64::from(byte) - 127.5).powi(2)).sum::<f64>() / recording.len() as f64;
        assert!(mean.abs() < 0.05, "mean {mean}");
        // Rounding to whole steps adds a twelfth.
        assert!((power - 36.0 - 1.0 / 12.0).abs() < 0.4, "power {power}");
    }

    #[test]
    fn pulses_stand_where_the_standard_wants_them() {
        for filter in [Filter::Mean, Filter::Steep] {
            // Bits 1 and 0 in turns: pulses at 8, 9.5, 10, 11.5 µs ...
            let transmission = Transmission { frame: vec![0xAA; 7], start: 100.0, amplitude: 100.0, ..Transmission::default() };
            let recording = Receiver::new(filter, 0.0, 0).record(&[transmission], 400);
            let at = |time: f64| amplitude(&recording, 100 + (time * 2.4) as usize);
            // Times whose sample lies completely inside of a pulse, and then completely outside.
            for time in [0.01, 4.6, 9.6, 10.01] {
                assert!(at(time) > 80.0, "{filter:?}: {} at {time} µs", at(time));
            }
            for time in [2.0, 2.5, 6.0, 6.5, 7.0] {
                assert!(at(time) < 15.0, "{filter:?}: {} at {time} µs", at(time));
            }
            assert!(amplitude(&recording, 90) < 1.0 && amplitude(&recording, 260) < 1.0);
        }
    }

    #[test]
    fn strong_signals_hit_the_limits_of_the_converter() {
        let transmission = Transmission { frame: vec![0xFF; 14], start: 10.0, amplitude: 500.0, ..Transmission::default() };
        let recording = Receiver::new(Filter::Mean, 1.0, 0).record(&[transmission], 400);
        assert_eq!(recording.iter().max(), Some(&255));
    }

    #[test]
    fn the_same_seed_gives_the_same_recording() {
        let record = |seed| Receiver::new(Filter::Steep, 5.0, seed).record(&[], 1000);
        assert_eq!(record(7), record(7));
        assert_ne!(record(7), record(8));
    }

    /// What the frames say is what went into them.
    #[test]
    fn frames_say_what_they_should() {
        use crate::cpr::Place;
        use crate::modes::Report;
        let place = Place { latitude: 51.5, longitude: -0.1 };
        let read = |content| Report::read(&frames::squitter(17, 5, 0x40_0001, content));
        let airborne = read(frames::airborne(place, 12_025, true));
        assert_eq!((airborne.altitude, airborne.ground, airborne.position.unwrap().encoded), (Some(12_025), Some(false), crate::cpr::Encoded::new(place, true, false)));
        let surface = read(frames::surface(place, false));
        assert_eq!((surface.ground_speed, surface.track, surface.position.unwrap().encoded), (Some(17.0), Some(90.0), crate::cpr::Encoded::new(place, false, true)));
        let velocity = read(frames::velocity(-300, 400, -1280));
        assert_eq!((velocity.ground_speed, velocity.height_rate, velocity.pressure_rate), (Some(500.0), None, Some(-1280)));
        assert!((velocity.track.unwrap() - 323.13).abs() < 0.01);
        let callsign = read(frames::callsign("GLT42"));
        assert_eq!((callsign.callsign.unwrap().as_str(), callsign.category), ("GLT42   ", Some(0xA3)));
        assert_eq!(Report::read(&frames::altitude_reply(1, 36_000)).altitude, Some(36_000));
        assert_eq!(Report::read(&frames::squawk_reply(1, 0x7421)).squawk, Some(0x7421));
        for (frame, address) in [(frames::altitude_reply(0x40_0001, 0), 0x40_0001), (frames::register_reply(0x40_0002, 1000, 5), 0x40_0002)] {
            assert_eq!(crate::crc::check(&frame), crate::crc::Parity::Address(address));
        }
        assert_eq!(crate::crc::check(&frames::all_call(0x40_0001)), crate::crc::Parity::Whole);
    }
}
