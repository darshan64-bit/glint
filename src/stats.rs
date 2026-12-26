// SPDX-FileCopyrightText: 2026 darshan64-bit
// SPDX-License-Identifier: MIT

//! Statistics for `stats.json` and `status.json`: what happened in the last minute, the last 5 and 15 minutes, and
//! since the start.

use crate::aircraft::{Counts as Tracked, Tracker};
use crate::dsp::Counts as Demodulated;
use crate::json::{close, decibels, kind, put, KINDS};
use crate::modes::Source;
use std::collections::VecDeque;
use std::fmt::Write;

/// Computing time in milliseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Computing {
    /// Everything from samples to files.
    pub decoding: f64,
    /// Taking the samples from the radio.
    pub reading: f64,
}

/// What came in and went out over the network, without the radio.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Traffic {
    /// Bytes from other programs.
    pub bytes_in: u64,
    /// Bytes to other programs.
    pub bytes_out: u64,
    /// Messages from other receivers that were believed.
    pub accepted: u64,
    /// Those that were not.
    pub refused: u64,
}

/// What happened in some span of time.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Span {
    /// In seconds since 1970.
    pub start: f64,
    /// See `start`.
    pub end: f64,
    /// Work of the demodulator.
    pub demodulated: Demodulated,
    /// Work of the tracker.
    pub tracked: Tracked,
    /// Work of the network.
    pub traffic: Traffic,
    /// Samples that the radio or the computer has lost.
    pub lost: u64,
    /// Samples that came, but too fast for this computer.
    pub dropped: u64,
    /// Computing time.
    pub computing: Computing,
    /// The sum of the signals of all messages, and the strongest one, as fractions of what fills the converter.
    signals: f64,
    strongest: f32,
    /// Messages so strong that they nearly fill the converter.
    overdriven: u64,
    /// The sum of measurements of the noise, and how many they are.
    noise: f64,
    measured: u64,
}

impl Span {
    /// From this power on, a signal counts as too strong: 3 dB below what fills the converter.
    const STRONG: f32 = 0.5;

    /// Takes in the strength of a message.
    pub fn signal(&mut self, power: f32) {
        self.signals += f64::from(power);
        self.strongest = self.strongest.max(power);
        self.overdriven += u64::from(power > Self::STRONG);
    }

    /// Takes in a measurement of the noise.
    pub fn noise(&mut self, power: f32) {
        self.noise += f64::from(power);
        self.measured += 1;
    }

    /// The mean power of the noise, if it was measured.
    fn mean_noise(&self) -> Option<f32> {
        (self.measured > 0).then(|| (self.noise / self.measured as f64) as f32)
    }

    fn add(&mut self, other: &Self) {
        if self.end == 0.0 {
            self.start = other.start;
        }
        self.end = other.end;
        macro_rules! add {
            ($($($name:ident).+;)*) => { $(self.$($name).+ += other.$($name).+;)* };
        }
        add! {
            demodulated.samples; demodulated.candidates; demodulated.read; demodulated.refused; demodulated.clean; demodulated.address_only;
            traffic.bytes_in; traffic.bytes_out; traffic.accepted; traffic.refused;
            lost; dropped; computing.decoding; computing.reading; signals; overdriven; noise; measured;
        }
        for (count, other) in self.demodulated.repaired.iter_mut().zip(other.demodulated.repaired) {
            *count += other;
        }
        self.strongest = self.strongest.max(other.strongest);
        self.tracked.add(&other.tracked);
    }

    fn write(&self, out: &mut String) {
        let (demodulated, tracked) = (&self.demodulated, &self.tracked);
        let unchanged = demodulated.clean + demodulated.address_only;
        let [one, two, three] = demodulated.repaired;
        let received = unchanged + one + two + three;
        out.push('{');
        put!(out, "start", "{:.1}", self.start);
        put!(out, "end", "{:.1}", self.end);
        out.push_str("\"local\":{");
        put!(out, "samples_processed", "{}", demodulated.samples);
        put!(out, "samples_dropped", "{}", self.dropped);
        put!(out, "samples_lost", "{}", self.lost);
        put!(out, "modeac", "0");
        // Everything that looked like a message, what became of it, and the messages with 0, 1, 2 and 3 repaired bits.
        put!(out, "modes", "{}", demodulated.read);
        put!(out, "bad", "{}", demodulated.read.saturating_sub(received + demodulated.refused));
        put!(out, "unknown_icao", "{}", demodulated.refused);
        put!(out, "accepted", "[{unchanged},{one},{two},{three}]");
        if received > 0 {
            put!(out, "signal", "{:.1}", decibels((self.signals / received as f64) as f32));
            put!(out, "peak_signal", "{:.1}", decibels(self.strongest));
        }
        if let Some(noise) = self.mean_noise() {
            put!(out, "noise", "{:.1}", decibels(noise));
        }
        put!(out, "strong_signals", "{}", self.overdriven);
        close(out, '}');
        out.push(',');
        let messages = tracked.messages + tracked.multilateration;
        put!(out, "messages", "{messages}");
        put!(out, "messages_valid", "{messages}");
        put!(out, "position_count_total", "{}", tracked.places.iter().sum::<u64>());
        out.push_str("\"position_count_by_type\":{");
        for source in [Source::Adsb, Source::AdsbOther, Source::Rebroadcast, Source::Radar, Source::RadarTrack, Source::Multilateration] {
            let _ = write!(out, "\"{}\":{},", kind(source, true), tracked.places[source as usize]);
        }
        close(out, '}');
        out.push(',');
        out.push_str("\"remote\":{");
        put!(out, "modeac", "0");
        put!(out, "modes", "{}", self.traffic.accepted + self.traffic.refused);
        put!(out, "bad", "{}", self.traffic.refused);
        put!(out, "unknown_icao", "0");
        put!(out, "accepted", "[{},0,0]", self.traffic.accepted);
        put!(out, "bytes_in", "{}", self.traffic.bytes_in);
        put!(out, "bytes_out", "{}", self.traffic.bytes_out);
        close(out, '}');
        out.push(',');
        let places: u64 = tracked.places.iter().sum();
        out.push_str("\"cpr\":{");
        put!(out, "surface", "{}", tracked.surface);
        put!(out, "airborne", "{}", tracked.airborne);
        // Places found with an even and an odd message, and those found with the place before.
        put!(out, "global_ok", "{}", tracked.paired);
        put!(out, "global_bad", "{}", tracked.too_far + tracked.too_fast);
        put!(out, "global_range", "{}", tracked.too_far);
        put!(out, "global_speed", "{}", tracked.too_fast);
        put!(out, "global_skipped", "{}", tracked.open);
        put!(out, "local_ok", "{}", places.saturating_sub(tracked.paired));
        put!(out, "local_aircraft_relative", "{}", places.saturating_sub(tracked.paired));
        put!(out, "local_receiver_relative", "0");
        put!(out, "local_skipped", "0");
        put!(out, "local_range", "0");
        put!(out, "local_speed", "0");
        put!(out, "filtered", "0");
        close(out, '}');
        out.push(',');
        out.push_str("\"cpu\":{");
        put!(out, "demod", "{:.0}", self.computing.decoding);
        put!(out, "reader", "{:.0}", self.computing.reading);
        put!(out, "background", "0");
        close(out, '}');
        out.push(',');
        out.push_str("\"tracks\":{");
        put!(out, "all", "{}", tracked.aircraft);
        put!(out, "single_message", "{}", tracked.single);
        close(out, '}');
        out.push(',');
        // Not part of the common format: what Glint has not believed.
        out.push_str("\"glint\":{");
        put!(out, "places_searched", "{}", demodulated.candidates);
        put!(out, "from_similar_addresses", "{}", tracked.mistaken);
        close(out, '}');
        out.push(',');
        put!(out, "max_distance", "{:.0}", tracked.farthest);
        close(out, '}');
    }
}

/// Collects the statistics.
#[derive(Debug, Default)]
pub struct Statistics {
    /// What has happened since the last full minute.
    pub current: Span,
    minutes: VecDeque<Span>,
    total: Span,
}

impl Statistics {
    const KEPT: usize = 15;

    /// Starts at this time, in seconds since 1970.
    pub fn new(now: f64) -> Self {
        let empty = Span { start: now, end: now, ..Span::default() };
        Self { current: empty, minutes: VecDeque::with_capacity(Self::KEPT), total: empty }
    }

    /// When it started, in seconds since 1970.
    pub fn started(&self) -> f64 {
        self.total.start
    }

    /// All messages since the start.
    pub fn messages(&self) -> u64 {
        self.total.tracked.messages + self.current.tracked.messages
    }

    /// Everything since the start.
    pub fn total(&self) -> Span {
        let mut total = self.total;
        total.add(&self.current);
        total
    }

    /// Ends a minute and begins the next one. Returns what happened in it.
    pub fn next_minute(&mut self, now: f64) -> Span {
        let minute = Span { end: now, ..self.current };
        self.current = Span { start: now, end: now, ..Span::default() };
        if self.minutes.len() == Self::KEPT {
            self.minutes.pop_front();
        }
        self.minutes.push_back(minute);
        self.total.add(&minute);
        minute
    }

    /// The last so many full minutes.
    fn last(&self, minutes: usize) -> Span {
        let mut sum = Span::default();
        let skipped = self.minutes.len().saturating_sub(minutes);
        self.minutes.iter().skip(skipped).for_each(|minute| sum.add(minute));
        if self.minutes.is_empty() {
            // Nothing has happened yet, at this time.
            (sum.start, sum.end) = (self.current.start, self.current.end);
        }
        sum
    }

    /// The contents of `stats.json`. `gain` is that of the radio in decibels, `off` how far its clock is off in
    /// millionths.
    pub fn json(&self, tracker: &Tracker, tick: u64, now: f64, gain: Option<f32>, off: Option<f64>) -> String {
        let mut out = String::with_capacity(6000);
        out.push('{');
        put!(out, "now", "{now:.1}");
        if let Some(gain) = gain {
            put!(out, "gain_db", "{gain:.1}");
        }
        if let Some(off) = off {
            put!(out, "estimated_ppm", "{off:.1}");
        }
        count(&mut out, tracker, tick);
        for (name, span) in [("last1min", self.last(1)), ("last5min", self.last(5)), ("last15min", self.last(15))] {
            let _ = write!(out, "\n\"{name}\":");
            span.write(&mut out);
            out.push(',');
        }
        out.push_str("\n\"total\":");
        Span { end: now, ..self.total() }.write(&mut out);
        out.push_str("}\n");
        out
    }

    /// The contents of `status.json`.
    pub fn status(&self, tracker: &Tracker, tick: u64, now: f64) -> String {
        let mut out = String::from("{");
        put!(out, "now", "{now:.1}");
        put!(out, "uptime", "{:.1}", now - self.started());
        count(&mut out, tracker, tick);
        close(&mut out, '}');
        out.push('\n');
        out
    }
}

/// How many aircraft there are at the moment.
fn count(out: &mut String, tracker: &Tracker, tick: u64) {
    let mut kinds = [0; KINDS.len()];
    let mut placed = 0;
    for aircraft in tracker.aircraft(tick) {
        let name = kind(aircraft.source(tick), aircraft.icao);
        kinds[KINDS.iter().position(|kind| *kind == name).unwrap_or(0)] += 1;
        placed += usize::from(aircraft.fix().is_some_and(|fix| tick.saturating_sub(fix.tick) <= 60 * u64::from(crate::dsp::CLOCK_RATE)));
    }
    put!(out, "aircraft_with_pos", "{placed}");
    put!(out, "aircraft_without_pos", "{}", kinds.iter().sum::<usize>() - placed);
    out.push_str("\"aircraft_count_by_type\":{");
    for (kind, count) in KINDS.iter().zip(kinds) {
        let _ = write!(out, "\"{kind}\":{count},");
    }
    close(out, '}');
    out.push(',');
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::check::Json;

    /// A minute with so many messages, the strongest one overdriven.
    fn minute(statistics: &mut Statistics, messages: u64, end: f64) {
        let current = &mut statistics.current;
        current.demodulated = Demodulated { samples: 144_000_000, candidates: 1000, read: 500 + messages, refused: 100, clean: messages - 3, repaired: [1, 1, 1], address_only: 0 };
        current.tracked.messages = messages;
        current.tracked.places[0] = 10;
        current.tracked.paired = 8;
        current.tracked.farthest = end;
        current.computing.decoding = 3000.0;
        for _ in 1..messages {
            current.signal(0.01);
        }
        current.signal(0.9);
        current.noise(0.001);
        statistics.next_minute(end);
    }

    #[test]
    fn minutes_add_up() {
        let start = 1_798_224_000.0;
        let mut statistics = Statistics::new(start);
        for index in 1..=20u32 {
            minute(&mut statistics, 100 * u64::from(index), start + 60.0 * f64::from(index));
        }
        statistics.current.tracked.messages = 7;
        let now = start + 1207.0;
        let json = Json::read(&statistics.json(&Tracker::default(), 0, now, Some(43.4), Some(1.23)));
        assert_eq!((json.number("now"), json.number("gain_db"), json.number("estimated_ppm"), json.number("aircraft_with_pos")), (now, 43.4, 1.2, 0.0));
        for (name, messages, length, minutes) in [("last1min", 2000.0, 60.0, 1.0), ("last5min", 9000.0, 300.0, 5.0), ("last15min", 19_500.0, 900.0, 15.0), ("total", 21_007.0, 1207.0, 20.0)] {
            let span = json.get(name).unwrap();
            assert_eq!((span.number("messages"), span.number("end") - span.number("start")), (messages, length), "{name}");
            let local = span.get("local").unwrap();
            assert_eq!((local.number("samples_processed"), local.number("strong_signals")), (minutes * 144e6, minutes));
            assert_eq!((local.number("noise"), local.number("peak_signal")), (-30.0, -0.5));
            assert_eq!(local.list("accepted")[1..], [Json::Number(minutes), Json::Number(minutes), Json::Number(minutes)]);
            assert_eq!(local.number("bad"), 400.0 * minutes);
            let positions = span.get("cpr").unwrap();
            assert_eq!((span.number("position_count_total"), positions.number("global_ok"), positions.number("local_ok")), (10.0 * minutes, 8.0 * minutes, 2.0 * minutes));
            assert_eq!(span.get("cpu").unwrap().number("demod"), 3000.0 * minutes);
        }
        // The greatest distance is the greatest one, not the sum.
        assert_eq!(json.get("last5min").unwrap().number("max_distance"), start + 1200.0);
        assert_eq!((statistics.messages(), statistics.minutes.len()), (21_007, 15));
    }

    #[test]
    fn right_after_the_start() {
        let statistics = Statistics::new(1000.0);
        let json = Json::read(&statistics.json(&Tracker::default(), 0, 1010.0, None, None));
        assert_eq!((json.get("gain_db"), json.get("last1min").unwrap().number("start"), json.get("total").unwrap().number("end")), (None, 1000.0, 1010.0));
        assert_eq!(json.get("last1min").unwrap().get("local").unwrap().get("signal"), None);
        let status = Json::read(&statistics.status(&Tracker::default(), 0, 1010.0));
        assert_eq!((status.number("uptime"), status.number("aircraft_without_pos")), (10.0, 0.0));
        assert_eq!(status.get("aircraft_count_by_type").unwrap().number("mlat"), 0.0);
    }
}
