// SPDX-FileCopyrightText: 2026 darshan64-bit
// SPDX-License-Identifier: MIT

//! What Glint tells other programs over the network, and what they tell Glint.
//!
//! * Beast: binary, with the time of arrival and the strength of every message. Feeders and MLAT need it.
//! * AVR: messages as text in hexadecimal.
//! * BaseStation, also called SBS: decoded values as text, separated by commas.

use crate::aircraft::Message;
use crate::crc;
use crate::modes::Source;
use std::collections::HashMap;
use std::io::Write;
use std::time::{SystemTime, UNIX_EPOCH};

/// Begins every Beast message. Where it appears inside of one, it is written twice.
const ESCAPE: u8 = 0x1A;
/// The time of arrival of results of multilateration: no time at all, but the letters MLAT.
const MULTILATERATION: u64 = 0xFF00_4D4C_4154;

/// The strength of a signal as Beast receivers tell it: its amplitude, 255 if it fills the converter. `signal` is
/// a power, see [`crate::dsp::Frame::signal`].
pub fn level(signal: f32) -> u8 {
    // 0 would mean that it is not known.
    (signal.sqrt() * 255.0).round().clamp(1.0, 255.0) as u8
}

/// Adds a message in the Beast format. `timestamp` counts at 12 MHz.
pub fn beast(out: &mut Vec<u8>, timestamp: u64, signal: f32, frame: &[u8]) {
    out.extend([ESCAPE, if frame.len() == 7 { b'2' } else { b'3' }]);
    for &byte in timestamp.to_be_bytes()[2..].iter().chain(&[level(signal)]).chain(frame) {
        out.push(byte);
        if byte == ESCAPE {
            out.push(byte);
        }
    }
}

/// Introduces the station to a server that collects data from many of them.
pub fn beast_identity(out: &mut Vec<u8>, identity: &str) {
    out.extend([ESCAPE, 0xE4]);
    out.extend(identity.as_bytes());
}

/// Adds a message in the AVR format.
pub fn avr(out: &mut Vec<u8>, frame: &[u8]) {
    out.push(b'*');
    for byte in frame {
        // Writing to memory cannot fail.
        let _ = write!(out, "{byte:02X}");
    }
    out.extend(b";\n");
}

/// A message that says nothing, so that the other side knows that the connection is alive.
pub mod heartbeat {
    /// For Beast: a reply without content to an old kind of radar.
    pub const BEAST: &[u8] = &[super::ESCAPE, b'1', 0, 0, 0, 0, 0, 0, 0, 0, 0];
    /// For AVR.
    pub const AVR: &[u8] = b"*0000;\n";
    /// For BaseStation.
    pub const BASE_STATION: &[u8] = b"\r\n";
}

/// Date and time of day in UTC, as BaseStation writes them.
fn date(time: SystemTime) -> String {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let (days, seconds) = (since.as_secs() / 86_400, since.as_secs() % 86_400);
    // Count from the 1st of March of the year 0: then the leap day comes last, and the pattern of the days repeats
    // every 400, 100, 4 years and every five months.
    let days = days + 719_468;
    let (era, day) = (days / 146_097, days % 146_097);
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let day = day - (153 * month + 2) / 5 + 1;
    let (month, next) = if month < 10 { (month + 3, 0) } else { (month - 9, 1) };
    let year = 400 * era + year + next;
    format!("{year:04}/{month:02}/{day:02},{:02}:{:02}:{:02}.{:03}", seconds / 3600, seconds / 60 % 60, seconds % 60, since.subsec_millis())
}

/// Adds a message in the BaseStation format, if there is something in it that this format has a place for.
pub fn base_station(out: &mut Vec<u8>, message: &Message, frame: &[u8], received: SystemTime, now: SystemTime) {
    let report = &message.report;
    let kind = match (crc::format(frame), frame.get(4).map_or(0, |byte| byte >> 3)) {
        (17 | 18, 1..=4) => 1,
        (17 | 18, 5..=8) => 2,
        (17 | 18, 9..=18 | 20..=22) => 3,
        (17 | 18, 19) => 4,
        (17 | 18, 28) if report.squawk.is_some() => 6,
        (4 | 20, _) => 5,
        (5 | 21, _) => 6,
        (0 | 16, _) => 7,
        (11, _) => 8,
        _ => return,
    };
    fn text<T: ToString>(value: Option<T>) -> String {
        value.map_or(String::new(), |value| value.to_string())
    }
    let flag = |value: Option<bool>| value.map_or("", |value| if value { "-1" } else { "0" });
    let whole = |value: Option<f32>| text(value.map(|value| value.round() as i32));
    let emergency = report.squawk.map(|squawk| matches!(squawk, 0x7500 | 0x7600 | 0x7700));
    let place = |degrees: Option<f64>| degrees.map_or(String::new(), |degrees| format!("{degrees:.5}"));
    let _ = write!(
        out,
        "MSG,{kind},1,1,{}{:06X},1,{},{},{},{},{},{},{},{},{},{},{},{},{},{}\r\n",
        if message.icao { "" } else { "~" },
        message.address,
        date(received),
        date(now),
        report.callsign.as_ref().map_or("", |callsign| callsign.as_str()),
        text(report.altitude),
        whole(report.ground_speed),
        whole(report.track),
        place(message.place.map(|place| place.latitude)),
        place(message.place.map(|place| place.longitude)),
        text(report.pressure_rate.or(report.height_rate)),
        report.squawk.map_or(String::new(), |squawk| format!("{squawk:04X}")),
        flag(report.alert),
        flag(emergency),
        flag(report.ident),
        flag(report.ground),
    );
}

/// Thins out the messages for servers that do not need all of them: of each kind of message from the same
/// aircraft, only one passes in a given time.
#[derive(Debug)]
pub struct Reducer {
    /// When the last message of each kind has passed, for each aircraft.
    passed: HashMap<u32, [u64; Self::KINDS]>,
    /// The shortest time between two of the same kind, in ticks.
    interval: u64,
}

impl Reducer {
    const KINDS: usize = 12;

    /// At least so many seconds shall lie between two messages of the same kind.
    pub fn new(seconds: f64) -> Self {
        Self { passed: HashMap::new(), interval: (seconds * f64::from(crate::dsp::CLOCK_RATE)) as u64 }
    }

    /// Whether this message passes.
    pub fn passes(&mut self, message: &Message, frame: &[u8], tick: u64) -> bool {
        let odd = message.report.position.is_some_and(|position| position.encoded.odd);
        let kind = match (crc::format(frame), frame.get(4).map_or(0, |byte| byte >> 3)) {
            // Even and odd positions are of use only together.
            (17 | 18, 5..=8) => usize::from(odd),
            (17 | 18, 9..=18 | 20..=22) => 2 + usize::from(odd),
            (17 | 18, 19) => 4,
            (17 | 18, 1..=4) => 5,
            (17 | 18, 28 | 29 | 31) => 6,
            (17 | 18, _) => 7,
            (4 | 20, _) => 8,
            (5 | 21, _) => 9,
            (11, _) => 10,
            _ => 11,
        };
        let last = &mut self.passed.entry(message.address | u32::from(!message.icao) << 24).or_default()[kind];
        // Things that change slowly are not needed as often.
        let interval = self.interval * if kind < 5 { 1 } else { 4 };
        if *last != 0 && tick.saturating_sub(*last) < interval {
            return false;
        }
        *last = tick.max(1);
        true
    }

    /// Forgets the aircraft that have not been heard for a minute.
    pub fn tidy(&mut self, now: u64) {
        self.passed.retain(|_, kinds| kinds.iter().any(|&tick| now.saturating_sub(tick) < 60 * u64::from(crate::dsp::CLOCK_RATE)));
    }
}

/// A message that has come in over the network.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Received<'a> {
    /// 7 or 14 bytes.
    pub frame: &'a [u8],
    /// When it arrived there, counted at 12 MHz. Nobody knows from when on.
    pub timestamp: u64,
    /// Its strength as a fraction of the power that fills the converter, 0 if it is not known.
    pub signal: f32,
    /// [`Source::Multilateration`] if it is not a message at all, but a result of multilateration.
    pub source: Option<Source>,
}

/// Finds the messages in a stream of Beast data. However broken it is, only a few bytes are kept.
#[derive(Debug, Default)]
pub struct BeastReader {
    record: Vec<u8>,
    /// Length of the current record with its type, or 0 while waiting for the next one.
    length: usize,
    escaped: bool,
}

impl BeastReader {
    /// Takes in some bytes, cut anywhere, and hands over every message that is complete.
    pub fn read(&mut self, bytes: &[u8], mut take: impl FnMut(Received)) {
        for &byte in bytes {
            if self.escaped && byte != ESCAPE {
                // A new record begins, whatever became of the last one. It has a time, a strength and a content.
                self.length = 1 + 6 + 1 + match byte {
                    b'2' => 7,
                    b'3' => 14,
                    // Replies to old radars, settings and extensions. The next message begins with an escape again.
                    _ => 0,
                };
                self.record.clear();
                self.record.push(byte);
                if self.length == 8 {
                    self.length = 0;
                }
                self.escaped = false;
                continue;
            }
            if byte == ESCAPE && !self.escaped {
                self.escaped = true;
                continue;
            }
            self.escaped = false;
            if self.length == 0 {
                continue;
            }
            self.record.push(byte);
            if self.record.len() == self.length {
                self.length = 0;
                let time = self.record[1..7].iter().fold(0, |time, &byte| time << 8 | u64::from(byte));
                let signal = (f32::from(self.record[7]) / 255.0).powi(2);
                let source = (time == MULTILATERATION).then_some(Source::Multilateration);
                take(Received { frame: &self.record[8..], timestamp: time, signal, source });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpr::Place;
    use crate::modes::Report;
    use crate::synth::{frames, Random};
    use std::time::Duration;

    fn message(frame: &[u8]) -> Message {
        Message { address: 0x40_621D, icao: true, report: Report::read(frame), place: None }
    }

    #[test]
    fn beast_there_and_back() {
        let mut random = Random::new(5);
        let mut stream = Vec::new();
        let sent: Vec<(Vec<u8>, f32)> = (0..500)
            .map(|index| {
                // Many of these bytes have to be written twice.
                let length = if index % 3 == 0 { 7 } else { 14 };
                let frame: Vec<u8> = (0..length).map(|_| if random.bits() % 4 == 0 { ESCAPE } else { random.bits() as u8 }).collect();
                let signal = random.fraction() as f32;
                beast(&mut stream, 0x1A1A_0000 + index, signal, &frame);
                if index % 50 == 0 {
                    stream.extend(heartbeat::BEAST);
                    beast_identity(&mut stream, "00000000-1111-2222-3333-444444444444");
                }
                (frame, signal)
            })
            .collect();
        for size in [1, 2, 7, 100, 1 << 16] {
            let (mut reader, mut received) = (BeastReader::default(), Vec::new());
            for piece in stream.chunks(size) {
                reader.read(piece, |message| received.push((message.frame.to_vec(), message.signal, message.source)));
            }
            assert_eq!(received.len(), sent.len());
            for ((frame, signal, source), (expected, strength)) in received.iter().zip(&sent) {
                assert_eq!((frame, *source), (expected, None));
                assert!((signal.sqrt() - strength.sqrt()).abs() < 0.0021 || *strength < 1e-4, "{signal} {strength}");
            }
        }
    }

    #[test]
    fn the_layout_of_a_beast_message() {
        let mut out = Vec::new();
        beast(&mut out, 0x0102_031A_0506, 0.25, &[0x20, 0x00, 0x17, 0x18, 0x06, 0xA9, 0x1A]);
        assert_eq!(out, [0x1A, b'2', 1, 2, 3, 0x1A, 0x1A, 5, 6, 128, 0x20, 0x00, 0x17, 0x18, 0x06, 0xA9, 0x1A, 0x1A]);
        assert_eq!((level(0.0), level(1e-9), level(1.0), level(2.0)), (1, 1, 255, 255));
        // What a client for multilateration sends: this time is no time.
        let mut result = vec![0x1A, b'3', 0xFF, 0x00, b'M', b'L', b'A', b'T', 0];
        result.extend(frames::squitter(18, 2, 0x40_621D, 7 << 20));
        let mut sources = Vec::new();
        BeastReader::default().read(&result, |message| sources.push((message.source, message.frame.len(), message.signal)));
        assert_eq!(sources, [(Some(Source::Multilateration), 14, 0.0)]);
    }

    #[test]
    fn broken_beast_data_does_no_harm() {
        let mut random = Random::new(6);
        let (mut reader, mut count) = (BeastReader::default(), 0);
        for _ in 0..200_000 {
            let byte = if random.bits() % 3 == 0 { ESCAPE } else { random.bits() as u8 & 0x3F };
            reader.read(&[byte], |message| {
                assert!(matches!(message.frame.len(), 7 | 14));
                count += 1;
            });
            assert!(reader.record.capacity() <= 64);
        }
        assert!(count > 0);
        // After all that, a good message comes through.
        let mut good = Vec::new();
        beast(&mut good, 1, 0.5, &[1; 7]);
        let mut received = 0;
        reader.read(&good, |message| received += usize::from(message.frame == [1; 7]));
        assert_eq!(received, 1);
    }

    #[test]
    fn text_formats() {
        let mut out = Vec::new();
        avr(&mut out, &[0x02, 0xE1, 0x97, 0xB0, 0x0A, 0x51, 0x70]);
        assert_eq!(out, b"*02E197B00A5170;\n");
        // 2026-12-25 18:43:23.306 UTC
        let (received, now) = (UNIX_EPOCH + Duration::from_millis(1_798_224_203_306), UNIX_EPOCH + Duration::from_millis(1_798_224_203_315));
        let times = "2026/12/25,18:43:23.306,2026/12/25,18:43:23.315";
        let place = Place { latitude: 52.25720, longitude: -3.91937 };
        let line = |message: Message, frame: &[u8]| {
            let mut out = Vec::new();
            base_station(&mut out, &message, frame, received, now);
            String::from_utf8(out).unwrap().replace(times, "TIMES")
        };
        for (frame, expected) in [
            (frames::squitter(17, 5, 0x40_621D, frames::callsign("GLT42")), "MSG,1,1,1,40621D,1,TIMES,GLT42   ,,,,,,,,,,,0\r\n"),
            (frames::squitter(17, 4, 0x40_621D, frames::surface(place, false)), "MSG,2,1,1,40621D,1,TIMES,,,17,90,52.25720,-3.91937,,,,,,-1\r\n"),
            (frames::squitter(17, 5, 0x40_621D, frames::airborne(place, 38_000, false)), "MSG,3,1,1,40621D,1,TIMES,,38000,,,52.25720,-3.91937,,,0,,0,0\r\n"),
            (frames::squitter(17, 5, 0x40_621D, frames::velocity(300, -400, 640)), "MSG,4,1,1,40621D,1,TIMES,,,500,143,,,640,,,,,0\r\n"),
            (frames::altitude_reply(0x40_621D, 12_000), "MSG,5,1,1,40621D,1,TIMES,,12000,,,,,,,0,,0,0\r\n"),
            (frames::squawk_reply(0x40_621D, 0x7700), "MSG,6,1,1,40621D,1,TIMES,,,,,,,,7700,0,-1,0,0\r\n"),
            (frames::squawk_reply(0x40_621D, 0x0672), "MSG,6,1,1,40621D,1,TIMES,,,,,,,,0672,0,0,0,0\r\n"),
            (frames::all_call(0x40_621D), "MSG,8,1,1,40621D,1,TIMES,,,,,,,,,,,,0\r\n"),
        ] {
            let report = Report::read(&frame);
            let place = report.position.map(|_| place);
            let text = line(Message { place, ..message(&frame) }, &frame);
            assert_eq!(text, expected);
            // TIMES stands for four of the 22 fields.
            assert_eq!(text.split(',').count(), 19);
        }
        // Nothing in it that this format knows.
        assert_eq!(line(message(&frames::squitter(17, 5, 1, 0)), &frames::squitter(17, 5, 1, 31 << 51)), "");
        let marked = Message { icao: false, ..message(&frames::all_call(1)) };
        assert!(line(marked, &frames::all_call(1)).starts_with("MSG,8,1,1,~40621D,"));
    }

    #[test]
    fn dates() {
        for (seconds, expected) in [
            (0, "1970/01/01,00:00:00.000"),
            (951_782_399, "2000/02/28,23:59:59.000"),
            (951_782_400, "2000/02/29,00:00:00.000"),
            (951_868_800, "2000/03/01,00:00:00.000"),
            (1_735_689_599, "2024/12/31,23:59:59.000"),
            (1_735_689_600, "2025/01/01,00:00:00.000"),
            (4_107_542_400, "2100/03/01,00:00:00.000"),
        ] {
            assert_eq!(date(UNIX_EPOCH + Duration::from_secs(seconds)), expected);
        }
    }

    #[test]
    fn fewer_messages_for_servers() {
        const SECOND: u64 = crate::dsp::CLOCK_RATE as u64;
        let mut reducer = Reducer::new(0.5);
        let place = Place { latitude: 52.0, longitude: 1.0 };
        let mut passed = [0; 3];
        // For ten seconds an aircraft sends 20 even and 20 odd positions per second, and its callsign as often.
        for index in 0..200u64 {
            for (kind, content) in [frames::airborne(place, 1000, false), frames::airborne(place, 1000, true), frames::callsign("GLT42")].into_iter().enumerate() {
                let frame = frames::squitter(17, 5, 0x40_621D, content);
                passed[kind] += usize::from(reducer.passes(&message(&frame), &frame, SECOND + index * SECOND / 20));
            }
        }
        assert_eq!(passed, [20, 20, 5]);
        reducer.tidy(100 * SECOND);
        assert!(reducer.passed.is_empty());
    }
}
