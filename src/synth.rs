// SPDX-FileCopyrightText: 2026 darshan64-bit
// SPDX-License-Identifier: MIT

//! Test signals: Mode S transmissions as an RTL-SDR stick would deliver them.
//!
//! Only for tests and measurements, the decoder itself never uses this module. Everything comes from
//! a seed, so every run sees exactly the same signals.
//!
//! What is modelled: pulses with sloped edges, any start time (in steps of 1/20 sample), a carrier
//! that is off frequency, the filter of the receiver, noise, and the 8-bit converter with its
//! limits. Mode A/C replies as well, because they get in the way. What is not: echoes.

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
    /// Pulses of something else in place of a frame: when each one starts, and how long it is, in microseconds.
    pub pulses: Vec<(f64, f64)>,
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
        Self { frame: Vec::new(), pulses: Vec::new(), start: 0.0, amplitude: 0.0, offset: 0.0, drift: 0.0, phase: 0.0, steady: true }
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

/// When the pulses of this transmission begin and end, in fine steps. Those that touch are a single one.
fn pulses(transmission: &Transmission) -> Vec<(usize, usize)> {
    if !transmission.pulses.is_empty() {
        let steps = |time: f64| (time * (2 * HALF_BIT) as f64).round() as usize;
        return transmission.pulses.iter().map(|&(start, length)| (steps(start), steps(start) + steps(length))).collect();
    }
    let bits = (0..transmission.frame.len() * 8).map(|bit| {
        // A 1 has its pulse in the first half of the bit, a 0 in the second half.
        let one = transmission.frame[bit / 8] >> (7 - bit % 8) & 1 == 1;
        PREAMBLE + 2 * bit + usize::from(!one)
    });
    let mut pulses: Vec<(usize, usize)> = Vec::new();
    for half in PREAMBLE_PULSES.into_iter().chain(bits) {
        let (start, end) = (half * HALF_BIT, (half + 1) * HALF_BIT);
        match pulses.last_mut() {
            Some(last) if last.1 == start => last.1 = end,
            _ => pulses.push((start, end)),
        }
    }
    pulses
}

/// The transmission in fine steps, as I and Q.
fn modulate(transmission: &Transmission) -> Vec<(f32, f32)> {
    // Edges of about 0.08 µs, inside what the standard allows, half way up at the nominal time.
    const SLOPE: usize = 4;
    let rate = 2_400_000.0 * FINE as f64;
    let pulses = pulses(transmission);
    let mut wave = vec![(0.0, 0.0); pulses.last().map_or(0, |last| last.1 + SLOPE / 2)];
    let mut random = Random::new(transmission.start.to_bits());
    let mut phase = transmission.phase;
    for (start, end) in pulses {
        for (step, sample) in wave.iter_mut().enumerate().take(end + SLOPE / 2).skip(start.saturating_sub(SLOPE / 2)) {
            let middle = step as f64 + 0.5;
            let height = ((middle - start as f64).min(end as f64 - middle) / SLOPE as f64 + 0.5).clamp(0.0, 1.0) * transmission.amplitude;
            let time = step as f64 / rate;
            let (sin, cos) = (TAU * (phase + (transmission.offset + transmission.drift * time / 2.0) * time)).sin_cos();
            *sample = ((height * cos) as f32, (height * sin) as f32);
        }
        if !transmission.steady {
            phase = random.fraction();
        }
    }
    wave
}

/// The pulses of an old transponder that knows only Mode A and C, as [`Transmission::pulses`]. The code is a squawk,
/// written as in 0x7700, or an altitude in the same form. Such replies are the most frequent signals on 1090 MHz.
pub fn old_reply(code: u16) -> Vec<(f64, f64)> {
    // In the order in which they are sent, between two pulses that are always there. One place stays empty.
    let bits = [0x10, 0x1000, 0x20, 0x2000, 0x40, 0x4000, 0, 0x100, 0x1, 0x200, 0x2, 0x400, 0x4];
    let sent = (1..).zip(bits).filter(|(_, bit)| code & bit != 0).map(|(place, _)| place);
    std::iter::once(0).chain(sent).chain([14]).map(|place| (1.45 * f64::from(place), 0.45)).collect()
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
        longer(altitude_reply(address, feet), 20, address, content)
    }

    /// DF 21: a squawk together with 56 bits from a register of the aircraft.
    pub fn register_squawk_reply(address: u32, squawk: u16, content: u64) -> Vec<u8> {
        longer(squawk_reply(address, squawk), 21, address, content)
    }

    /// DF 0: the answer to another aircraft that wants to avoid a collision. It tells the altitude.
    pub fn air_reply(address: u32, feet: i32) -> Vec<u8> {
        let code = altitude_code(feet).to_be_bytes();
        sealed(vec![0, 0, code[2], code[3]], address)
    }

    /// DF 16: the same with 56 bits more.
    pub fn long_air_reply(address: u32, feet: i32, content: u64) -> Vec<u8> {
        longer(altitude_reply(address, feet), 16, address, content)
    }

    /// The first 32 bits of this reply with another format and 56 bits behind them.
    fn longer(mut reply: Vec<u8>, format: u8, address: u32, content: u64) -> Vec<u8> {
        reply.truncate(4);
        reply[0] = format << 3;
        reply.extend_from_slice(&content.to_be_bytes()[1..]);
        sealed(reply, address)
    }

    /// The content of the register with the callsign.
    pub fn callsign_register(text: &str) -> u64 {
        0x20 << 48 | callsign(text) & 0xFFFF_FFFF_FFFF
    }

    /// DF 11: the answer to a call to all aircraft.
    pub fn all_call(address: u32) -> Vec<u8> {
        all_call_of(address, 0)
    }

    /// DF 11: the answer to the call of a radar with this code.
    pub fn all_call_of(address: u32, radar: u8) -> Vec<u8> {
        let mut frame = vec![11 << 3 | 5];
        frame.extend_from_slice(&address.to_be_bytes()[1..]);
        sealed(frame, u32::from(radar))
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
    fn old_replies_have_the_pulses_of_their_code() {
        // The first and the last pulse frame the code. 0x7777 has all of them but the one in the middle.
        let starts = |code: u16| old_reply(code).iter().map(|&(start, _)| (start / 1.45).round() as u32).collect::<Vec<_>>();
        assert_eq!((starts(0), starts(0x7777)), (vec![0, 14], (0..15).filter(|&place| place != 7).collect()));
        assert_eq!(starts(0x4001), [0, 6, 9, 14]);
        let transmission = Transmission { pulses: old_reply(0x4001), start: 100.0, amplitude: 100.0, ..Transmission::default() };
        let recording = Receiver::new(Filter::Mean, 0.0, 0).record(&[transmission], 400);
        // The mean over the time of the reply: 4 pulses of 0.45 µs in 20.75 µs.
        let mean = (100..150).map(|sample| amplitude(&recording, sample)).sum::<f64>() / 50.0;
        // In silence, the converter still shows half a step for I and for Q.
        assert!((mean / (100.0 * 4.0 * 0.45 * 2.4 / 50.0 + 0.64) - 1.0).abs() < 0.04, "{mean}");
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
        let register = frames::callsign_register("GLT42");
        for (format, frame, altitude, squawk) in [
            (0, frames::air_reply(0x40_0001, 0), Some(0), None),
            (4, frames::altitude_reply(0x40_0001, 0), Some(0), None),
            (5, frames::squawk_reply(0x40_0001, 0x1234), None, Some(0x1234)),
            (16, frames::long_air_reply(0x40_0001, 9000, 0), Some(9000), None),
            (20, frames::register_reply(0x40_0001, 1000, register), Some(1000), None),
            (21, frames::register_squawk_reply(0x40_0001, 0x4321, register), None, Some(0x4321)),
        ] {
            assert_eq!((crate::crc::format(&frame), crate::crc::check(&frame)), (format, crate::crc::Parity::Address(0x40_0001)));
            let report = Report::read(&frame);
            assert_eq!((report.altitude, report.squawk), (altitude, squawk), "DF {format}");
        }
        assert_eq!(crate::modes::Register::Callsign.read(&frames::register_reply(1, 0, register)[4..11]).unwrap().callsign.unwrap().as_str(), "GLT42   ");
        assert_eq!(crate::crc::check(&frames::all_call(0x40_0001)), crate::crc::Parity::Whole);
        assert_eq!(crate::crc::check(&frames::all_call_of(0x40_0001, 9)), crate::crc::Parity::Interrogator(9));
    }
}
