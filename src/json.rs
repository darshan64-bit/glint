// SPDX-FileCopyrightText: 2026 darshan64-bit
// SPDX-License-Identifier: MIT

//! The JSON files that maps and statistics read: `aircraft.json`, `receiver.json`, `stats.json` and `status.json`.
//!
//! Names and units of all values are those that have become common among decoders for ADS-B, so that existing
//! programs can read them.

use crate::aircraft::{Aircraft, Tracker, Value};
use crate::cpr::{Place, NAUTICAL_MILE};
use crate::dsp::CLOCK_RATE;
use crate::modes::{self, mode, Position, Source};
use crate::output::level;
use crate::position::Fix;
use std::fmt::Write;
use std::io;
use std::path::Path;

/// Writes `"name":value,`. The comma at the end is taken away by [`close`].
macro_rules! put {
    ($out:expr, $name:literal, $($value:tt)*) => {{
        // Writing to a string cannot fail.
        let _ = write!($out, concat!("\"", $name, "\":"));
        let _ = write!($out, $($value)*);
        $out.push(',');
    }};
}
pub(crate) use put;

/// Ends an object or a list.
pub(crate) fn close(out: &mut String, end: char) {
    if out.ends_with(',') {
        out.pop();
    }
    out.push(end);
}

/// A power as a fraction of what fills the converter, in decibels.
pub(crate) fn decibels(power: f32) -> f32 {
    // A converter with 8 bits cannot measure less.
    (10.0 * power.max(1e-20).log10()).max(-49.5)
}

/// What kind of messages an aircraft is known from.
pub(crate) fn kind(source: Source, icao: bool) -> &'static str {
    match (source, icao) {
        (Source::Adsb, _) => "adsb_icao",
        (Source::AdsbOther, true) => "adsb_icao_nt",
        (Source::AdsbOther, false) => "adsb_other",
        (Source::Rebroadcast, true) => "adsr_icao",
        (Source::Rebroadcast, false) => "adsr_other",
        (Source::Radar, true) => "tisb_icao",
        (Source::Radar, false) => "tisb_other",
        (Source::RadarTrack, _) => "tisb_trackfile",
        (Source::Multilateration, _) => "mlat",
        (Source::Other, _) => "other",
        (Source::Replies, _) => "mode_s",
    }
}

/// All values of [`kind`], as they are counted.
pub(crate) const KINDS: [&str; 11] = ["adsb_icao", "adsb_icao_nt", "adsr_icao", "tisb_icao", "mlat", "other", "mode_s", "adsb_other", "adsr_other", "tisb_other", "tisb_trackfile"];

fn seconds(from: u64, to: u64) -> f64 {
    to.saturating_sub(from) as f64 / f64::from(CLOCK_RATE)
}

/// The place, and how sure it is.
fn place(out: &mut String, aircraft: &Aircraft, fix: &Fix, now: u64) {
    let (nic, radius) = integrity(aircraft, &fix.position);
    put!(out, "lat", "{:.6}", fix.place.latitude);
    put!(out, "lon", "{:.6}", fix.place.longitude);
    put!(out, "nic", "{nic}");
    put!(out, "rc", "{radius}");
    put!(out, "seen_pos", "{:.1}", seconds(fix.tick, now));
}

fn integrity(aircraft: &Aircraft, position: &Position) -> (u8, u32) {
    let set = |value: &Value<bool>| value.last() == Some(true);
    modes::integrity(position, aircraft.version.last().unwrap_or(0), set(&aircraft.supplement_a), set(&aircraft.supplement_c))
}

/// One aircraft as an object of `aircraft.json`, or with a time of its own.
fn aircraft(out: &mut String, aircraft: &Aircraft, station: Option<Place>, now: u64, epoch: Option<f64>) {
    let a = aircraft;
    out.push('{');
    if let Some(epoch) = epoch {
        put!(out, "now", "{epoch:.3}");
    }
    put!(out, "hex", "\"{}{:06x}\"", if a.icao { "" } else { "~" }, a.address);
    put!(out, "type", "\"{}\"", kind(a.source(now), a.icao));
    // The flight does not change its name, however long ago it has told it.
    if let Some(callsign) = a.callsign.last() {
        put!(out, "flight", "\"{}\"", callsign.as_str());
    }
    let ground = a.ground.get(now) == Some(true);
    let altitude = a.altitude.get(now);
    if ground {
        put!(out, "alt_baro", "\"ground\"");
    } else if let Some(altitude) = altitude {
        put!(out, "alt_baro", "{altitude}");
    }
    // Most aircraft only tell how much higher or lower it is than the altitude from the air pressure.
    if let Some(height) = altitude.zip(a.height_above_altitude.get(now)).map(|(altitude, more)| altitude + more).or(a.height.get(now)) {
        put!(out, "alt_geom", "{height}");
    }
    macro_rules! values {
        ($($name:literal $value:expr, $format:literal;)*) => { $(if let Some(value) = $value { put!(out, $name, $format, value); })* };
    }
    values! {
        "gs" a.ground_speed.get(now), "{:.1}";
        "ias" a.indicated.get(now), "{}";
        "tas" a.true_airspeed.get(now), "{}";
        "mach" a.mach.get(now), "{:.3}";
        "wd" a.wind.get(now).map(|(_, direction)| direction.round() % 360.0), "{:.0}";
        "ws" a.wind.get(now).map(|(speed, _)| speed), "{:.0}";
        "oat" a.temperature.get(now).map(|celsius| celsius.round() as i32), "{}";
        // Air that is stopped by the aircraft becomes warmer.
        "tat" a.temperature.get(now).zip(a.mach.get(now)).map(|(celsius, mach)| ((celsius + 273.15) * (1.0 + 0.2 * mach * mach) - 273.15).round() as i32), "{}";
        "track" a.track.get(now), "{:.2}";
    }
    if a.track.get(now).is_none() {
        values! { "calc_track" a.way.get(now), "{:.0}"; }
    }
    values! {
        "track_rate" a.track_rate.get(now), "{:.2}";
        "roll" a.roll.get(now), "{:.2}";
        "mag_heading" a.magnetic_heading.get(now), "{:.2}";
        "true_heading" a.true_heading.get(now), "{:.2}";
        "baro_rate" a.pressure_rate.get(now), "{}";
        "geom_rate" a.height_rate.get(now), "{}";
        "squawk" a.squawk.last(), "\"{:04X}\"";
    }
    if let Some(state) = a.emergency.get(now) {
        const STATES: [&str; 7] = ["none", "general", "lifeguard", "minfuel", "nordo", "unlawful", "downed"];
        put!(out, "emergency", "\"{}\"", STATES.get(usize::from(state)).unwrap_or(&"reserved"));
    }
    values! {
        "category" a.category.last(), "\"{:02X}\"";
        "nav_qnh" a.pressure.get(now), "{:.1}";
        "nav_altitude_mcp" a.selected_altitude.get(now), "{}";
        "nav_altitude_fms" a.planned_altitude.get(now), "{}";
        "nav_heading" a.selected_heading.get(now), "{:.2}";
    }
    if let Some(modes) = a.modes.get(now) {
        out.push_str("\"nav_modes\":[");
        for (bit, name) in [(mode::AUTOPILOT, "autopilot"), (mode::VNAV, "vnav"), (mode::ALTITUDE_HOLD, "althold"), (mode::APPROACH, "approach"), (mode::LNAV, "lnav"), (mode::TCAS, "tcas")] {
            if modes & bit != 0 {
                let _ = write!(out, "\"{name}\",");
            }
        }
        close(out, ']');
        out.push(',');
    }
    let fix = a.fix();
    let current = fix.filter(|fix| seconds(fix.tick, now) <= 60.0);
    if let Some(fix) = current {
        place(out, a, &fix, now);
        if let Some(station) = station {
            put!(out, "r_dst", "{:.3}", station.distance(fix.place) / NAUTICAL_MILE);
            put!(out, "r_dir", "{:.1}", station.direction(fix.place));
        }
    } else if let Some(fix) = fix {
        out.push_str("\"lastPosition\":{");
        place(out, a, &fix, now);
        close(out, '}');
        out.push(',');
    }
    // Not part of the common format: the aircraft tells places where it cannot be. Satellite navigation may be
    // disturbed there, or two aircraft use the same address.
    if a.refused_positions() > 1 {
        put!(out, "refused_positions", "{}", a.refused_positions());
    }
    values! {
        "version" a.version.last(), "{}";
        "nic_baro" a.nic_baro.last(), "{}";
        "nac_p" a.nac_p.last(), "{}";
        "nac_v" a.nac_v.last(), "{}";
        "sil" a.sil.last(), "{}";
    }
    if a.sil.last().is_some() {
        put!(out, "sil_type", "\"{}\"", a.sil_per_sample.last().map_or("unknown", |sample| if sample { "persample" } else { "perhour" }));
    }
    values! {
        "gva" a.gva.last(), "{}";
        "sda" a.sda.last(), "{}";
        "alert" a.alert.get(now).map(u8::from), "{}";
        "spi" a.ident.get(now).map(u8::from), "{}";
    }
    for (name, wanted) in [("mlat", &[Source::Multilateration][..]), ("tisb", &[Source::Radar, Source::RadarTrack, Source::Rebroadcast][..])] {
        let _ = write!(out, "\"{name}\":[");
        let is = |source: Option<Source>| source.is_some_and(|source| wanted.contains(&source));
        for (field, source) in [
            ("alt_baro", a.altitude.source(now)),
            ("alt_geom", a.height.source(now)),
            ("gs", a.ground_speed.source(now)),
            ("track", a.track.source(now)),
            ("baro_rate", a.pressure_rate.source(now)),
            ("geom_rate", a.height_rate.source(now)),
        ] {
            if is(source) {
                let _ = write!(out, "\"{field}\",");
            }
        }
        if is(current.map(|_| a.place_source)) {
            out.push_str("\"lat\",\"lon\",\"nic\",\"rc\",");
        }
        close(out, ']');
        out.push(',');
    }
    put!(out, "messages", "{}", a.messages);
    put!(out, "seen", "{:.1}", seconds(a.seen, now));
    put!(out, "rssi", "{:.1}", decibels(a.signal()));
    close(out, '}');
}

/// Fills `out` with the contents of `aircraft.json`. `now` is the tick that belongs to the time `epoch`, in seconds
/// since 1970. `messages` have been received since the start.
pub fn all_aircraft(out: &mut String, tracker: &Tracker, now: u64, epoch: f64, messages: u64) {
    some_aircraft(out, tracker, now, epoch, messages, |_| true);
}

/// The same with only those aircraft that are `wanted`.
pub fn some_aircraft(out: &mut String, tracker: &Tracker, now: u64, epoch: f64, messages: u64, wanted: impl Fn(&Aircraft) -> bool) {
    out.clear();
    let _ = write!(out, "{{\"now\":{epoch:.3},\n\"messages\":{messages},\n\"aircraft\":[");
    for each in tracker.aircraft(now).filter(|aircraft| wanted(aircraft)) {
        out.push('\n');
        aircraft(out, each, tracker.station().place, now, None);
        out.push(',');
    }
    close(out, '\n');
    out.push_str("]}\n");
}

/// One aircraft in a line of its own, for programs that want to hear about every place at once.
pub fn line(out: &mut String, each: &Aircraft, tracker: &Tracker, now: u64, epoch: f64) {
    out.clear();
    aircraft(out, each, tracker.station().place, now, Some(epoch));
    out.push('\n');
}

/// All aircraft as Virtual Radar Server describes its list of aircraft.
pub fn virtual_radar(out: &mut String, tracker: &Tracker, now: u64, epoch: f64) {
    out.clear();
    out.push_str("{\"acList\":[");
    for a in tracker.aircraft(now) {
        out.push('{');
        macro_rules! values {
            ($($name:literal $value:expr, $format:literal;)*) => { $(if let Some(value) = $value { put!(out, $name, $format, value); })* };
        }
        put!(out, "Id", "{}", a.address);
        put!(out, "Icao", "\"{:06X}\"", a.address);
        put!(out, "CMsgs", "{}", a.messages);
        put!(out, "HasSig", "true");
        put!(out, "Sig", "{}", level(a.signal()));
        values! {
            "Call" a.callsign.last().map(|callsign| callsign.as_str().trim().to_owned()), "\"{}\"";
            "Alt" a.altitude.get(now), "{}";
            "TAlt" a.selected_altitude.get(now), "{}";
            "TTrk" a.selected_heading.get(now), "{:.1}";
            "Sqk" a.squawk.last(), "\"{:04X}\"";
            "Help" a.squawk.last().map(|squawk| matches!(squawk, 0x7500 | 0x7600 | 0x7700)), "{}";
            "Gnd" a.ground.get(now), "{}";
        }
        if let Some(speed) = a.ground_speed.get(now) {
            put!(out, "Spd", "{speed:.1}");
            put!(out, "SpdTyp", "0");
        }
        if let Some(track) = a.track.get(now).or(a.way.get(now)) {
            put!(out, "Trak", "{track:.1}");
            put!(out, "TrkH", "false");
        }
        if let Some((rate, kind)) = a.pressure_rate.get(now).map(|rate| (rate, 0)).or(a.height_rate.get(now).map(|rate| (rate, 1))) {
            put!(out, "Vsi", "{rate}");
            put!(out, "VsiT", "{kind}");
        }
        if let Some(fix) = a.fix().filter(|fix| seconds(fix.tick, now) <= 60.0) {
            put!(out, "Lat", "{:.6}", fix.place.latitude);
            put!(out, "Long", "{:.6}", fix.place.longitude);
            put!(out, "PosTime", "{:.0}", (epoch - seconds(fix.tick, now)) * 1000.0);
            put!(out, "Mlat", "{}", a.place_source == Source::Multilateration);
            put!(out, "IsTisb", "{}", matches!(a.place_source, Source::Radar | Source::RadarTrack));
        }
        // Mode S only, or ADS-B of some version.
        put!(out, "Trt", "{}", if a.source(now) == Source::Adsb { a.version.last().map_or(2, |version| 3 + version.min(2)) } else { 1 });
        close(out, '}');
        out.push(',');
    }
    close(out, ']');
    out.push_str("}\n");
}

/// The contents of `receiver.json`. `interval` is the time between two versions of `aircraft.json` in seconds.
pub fn receiver(place: Option<Place>, interval: f64) -> String {
    let mut out = String::from("{");
    put!(out, "version", "\"{} (Glint)\"", env!("CARGO_PKG_VERSION"));
    put!(out, "decoder", "\"Glint\"");
    put!(out, "refresh", "{:.0}", interval * 1000.0);
    put!(out, "history", "0");
    if let Some(place) = place {
        put!(out, "lat", "{:.6}", place.latitude);
        put!(out, "lon", "{:.6}", place.longitude);
    }
    close(&mut out, '}');
    out.push('\n');
    out
}

/// Replaces a file in one step, so that nobody ever reads half of it.
pub fn replace(directory: &Path, name: &str, contents: &str) -> io::Result<()> {
    let new = directory.join(format!(".{name}.new"));
    std::fs::write(&new, contents)?;
    std::fs::rename(new, directory.join(name))
}

/// A small reader for tests: checks that a text is valid JSON, and finds values in it.
#[cfg(test)]
pub(crate) mod check {
    use std::collections::BTreeMap;

    #[derive(Clone, Debug, PartialEq)]
    pub enum Json {
        Null,
        Bool(bool),
        Number(f64),
        Text(String),
        List(Vec<Json>),
        Object(BTreeMap<String, Json>),
    }

    impl Json {
        pub fn read(text: &str) -> Self {
            let mut rest = text;
            let value = Self::value(&mut rest);
            assert!(rest.trim().is_empty(), "something follows: {rest}");
            value
        }

        pub fn get(&self, name: &str) -> Option<&Self> {
            match self {
                Self::Object(values) => values.get(name),
                _ => None,
            }
        }

        pub fn number(&self, name: &str) -> f64 {
            match self.get(name) {
                Some(Self::Number(value)) => *value,
                other => panic!("{name} is {other:?}"),
            }
        }

        pub fn text(&self, name: &str) -> &str {
            match self.get(name) {
                Some(Self::Text(value)) => value,
                other => panic!("{name} is {other:?}"),
            }
        }

        pub fn list(&self, name: &str) -> &[Self] {
            match self.get(name) {
                Some(Self::List(values)) => values,
                other => panic!("{name} is {other:?}"),
            }
        }

        fn expect(rest: &mut &str, what: &str) {
            *rest = rest.trim_start().strip_prefix(what).unwrap_or_else(|| panic!("{what} expected before {:.40}", rest));
        }

        fn next(rest: &mut &str, end: char) -> bool {
            let trimmed = rest.trim_start();
            if let Some(after) = trimmed.strip_prefix(end) {
                *rest = after;
                return false;
            }
            true
        }

        fn string(rest: &mut &str) -> String {
            Self::expect(rest, "\"");
            let mut out = String::new();
            let mut letters = rest.chars();
            loop {
                match letters.next().expect("the end of the string") {
                    '"' => break,
                    '\\' => match letters.next().unwrap() {
                        'u' => out.push(char::from_u32((0..4).fold(0, |code, _| code * 16 + letters.next().unwrap().to_digit(16).unwrap())).unwrap()),
                        letter => out.push(letter),
                    },
                    letter => {
                        assert!(letter >= ' ');
                        out.push(letter);
                    }
                }
            }
            *rest = letters.as_str();
            out
        }

        fn value(rest: &mut &str) -> Self {
            *rest = rest.trim_start();
            match rest.chars().next().expect("a value") {
                '{' => {
                    Self::expect(rest, "{");
                    let mut values = BTreeMap::new();
                    while Self::next(rest, '}') {
                        if !values.is_empty() {
                            Self::expect(rest, ",");
                        }
                        let name = Self::string(rest);
                        Self::expect(rest, ":");
                        assert!(values.insert(name.clone(), Self::value(rest)).is_none(), "{name} appears twice");
                    }
                    Self::Object(values)
                }
                '[' => {
                    Self::expect(rest, "[");
                    let mut values = Vec::new();
                    while Self::next(rest, ']') {
                        if !values.is_empty() {
                            Self::expect(rest, ",");
                        }
                        values.push(Self::value(rest));
                    }
                    Self::List(values)
                }
                '"' => Self::Text(Self::string(rest)),
                _ => {
                    let end = rest.find(|letter: char| !(letter.is_ascii_alphanumeric() || "+-.".contains(letter))).unwrap_or(rest.len());
                    let (word, after) = rest.split_at(end);
                    *rest = after;
                    match word {
                        "null" => Self::Null,
                        "true" => Self::Bool(true),
                        "false" => Self::Bool(false),
                        // Rust would also take "inf" and "NaN", JSON does not.
                        _ => {
                            assert!(word.ends_with(|letter: char| letter.is_ascii_digit()), "{word:?} is no number");
                            Self::Number(word.parse().unwrap_or_else(|_| panic!("{word:?} is no number")))
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::check::Json;
    use super::*;
    use crate::dsp::{Evidence, Frame};
    use crate::position::Station;
    use crate::synth::frames;

    const SECOND: u64 = CLOCK_RATE as u64;
    const LONDON: Place = Place { latitude: 51.5, longitude: 0.0 };

    fn json(tracker: &Tracker, now: u64) -> Vec<Json> {
        let mut out = String::from("old");
        all_aircraft(&mut out, tracker, now, 1_798_224_203.306_4, 42);
        let read = Json::read(&out);
        assert_eq!((read.number("now"), read.number("messages")), (1_798_224_203.306, 42.0));
        read.list("aircraft").to_vec()
    }

    #[test]
    fn an_aircraft_in_all_its_details() {
        let mut tracker = Tracker::new(Station { place: Some(LONDON), ..Station::default() });
        assert_eq!(json(&tracker, 0), []);
        let place = Place { latitude: 52.25, longitude: -1.5 };
        // An operational status of version 2: supplement A, NACp 9, GVA 2, SIL 3, NICbaro, SDA 2.
        let status = 31 << 51 | (2 << 8) << 16 | 2 << 13 | 1 << 12 | 9 << 8 | 2 << 6 | 3 << 4 | 1 << 3;
        for (index, content) in [frames::airborne(place, 38_000, false), frames::airborne(place, 38_000, true), frames::callsign("GLT42"), frames::velocity(300, 400, -640), status].into_iter().enumerate() {
            let frame = frames::squitter(17, 5, 0x40_621D, content);
            tracker.receive(&Frame::invented(&frame, SECOND + index as u64 * SECOND / 2, Evidence::Clean)).unwrap();
        }
        tracker.receive(&Frame::invented(&frames::squawk_reply(0x40_621D, 0x0672), 4 * SECOND, Evidence::AddressOnly)).unwrap();
        let aircraft = &json(&tracker, 5 * SECOND)[0];
        for (name, expected) in [("hex", "40621d"), ("type", "adsb_icao"), ("flight", "GLT42   "), ("squawk", "0672"), ("category", "A3"), ("sil_type", "perhour")] {
            assert_eq!(aircraft.text(name), expected);
        }
        for (name, expected) in [
            ("alt_baro", 38_000.0),
            ("gs", 500.0),
            ("track", 36.87),
            ("baro_rate", -640.0),
            ("nic", 8.0),
            ("rc", 186.0),
            ("seen_pos", 3.5),
            ("version", 2.0),
            ("nic_baro", 1.0),
            ("nac_p", 9.0),
            ("nac_v", 1.0),
            ("sil", 3.0),
            ("gva", 2.0),
            ("sda", 2.0),
            ("alert", 0.0),
            ("spi", 0.0),
            ("messages", 6.0),
            ("seen", 1.0),
            ("rssi", -20.0),
            ("r_dir", 309.6),
        ] {
            assert_eq!(aircraft.number(name), expected, "{name}");
        }
        assert!((aircraft.number("lat") - 52.25).abs() < 1e-4 && (aircraft.number("lon") + 1.5).abs() < 1e-4);
        assert!((aircraft.number("r_dst") - LONDON.distance(place) / 1852.0).abs() < 0.01);
        assert_eq!((aircraft.list("mlat"), aircraft.list("tisb"), aircraft.get("lastPosition"), aircraft.get("refused_positions")), (&[][..], &[][..], None, None));
        // A minute later only what does not change is left, and where the aircraft was.
        tracker.receive(&Frame::invented(&frames::squawk_reply(0x40_621D, 0x0672), 64 * SECOND, Evidence::AddressOnly)).unwrap();
        let aircraft = &json(&tracker, 65 * SECOND)[0];
        assert_eq!((aircraft.text("flight"), aircraft.text("type"), aircraft.get("alt_baro"), aircraft.get("lat"), aircraft.get("gs")), ("GLT42   ", "mode_s", None, None, None));
        assert_eq!(aircraft.get("lastPosition").unwrap().number("seen_pos"), 63.5);
    }

    #[test]
    fn one_line_and_a_list_for_virtual_radar() {
        let mut tracker = Tracker::new(Station { place: Some(LONDON), ..Station::default() });
        let place = Place { latitude: 52.25, longitude: -1.5 };
        for content in [frames::airborne(place, 38_000, false), frames::airborne(place, 38_000, true), frames::callsign("GLT42"), frames::velocity(300, 400, -640)] {
            tracker.receive(&Frame::invented(&frames::squitter(17, 5, 0x40_621D, content), SECOND, Evidence::Clean)).unwrap();
        }
        tracker.receive(&Frame::invented(&frames::squawk_reply(0x40_621D, 0x0672), SECOND, Evidence::AddressOnly)).unwrap();
        for _ in 0..2 {
            tracker.receive(&Frame::invented(&frames::all_call(0x3C_4DD2), SECOND, Evidence::Clean)).unwrap();
        }
        let mut out = String::from("old");
        line(&mut out, tracker.find(0x40_621D, true).unwrap(), &tracker, 3 * SECOND, 1000.25);
        assert!(out.ends_with("}\n") && out.lines().count() == 1);
        let one = Json::read(&out);
        assert_eq!((one.number("now"), one.text("hex"), one.number("seen_pos")), (1000.25, "40621d", 2.0));
        virtual_radar(&mut out, &tracker, 3 * SECOND, 1000.25);
        assert_eq!(out.lines().count(), 1);
        let list = Json::read(&out).list("acList").to_vec();
        let [airliner, other] = ["40621D", "3C4DD2"].map(|address| list.iter().find(|one| one.text("Icao") == address).unwrap());
        for (name, expected) in [("Id", 4_219_421.0), ("Alt", 38_000.0), ("Spd", 500.0), ("Trak", 36.9), ("Vsi", -640.0), ("VsiT", 0.0), ("CMsgs", 5.0), ("PosTime", 998_250.0), ("Trt", 2.0)] {
            assert_eq!(airliner.number(name), expected, "{name}");
        }
        assert_eq!((airliner.text("Call"), airliner.text("Sqk"), airliner.get("Gnd"), airliner.get("Mlat")), ("GLT42", "0672", Some(&Json::Bool(false)), Some(&Json::Bool(false))));
        assert!((airliner.number("Lat") - 52.25).abs() < 1e-4 && (airliner.number("Long") + 1.5).abs() < 1e-4);
        assert_eq!((other.get("Lat"), other.get("Alt"), other.number("Trt")), (None, None, 1.0));
    }

    #[test]
    fn on_the_ground_and_from_other_sources() {
        let mut tracker = Tracker::new(Station { place: Some(LONDON), ..Station::default() });
        let place = Place { latitude: 51.47, longitude: -0.45 };
        for odd in [false, true] {
            let parked = frames::squitter(18, 1, 0x12_3456, frames::surface(place, odd));
            tracker.receive(&Frame::invented(&parked, SECOND, Evidence::Clean)).unwrap();
            tracker.receive(&Frame::invented(&frames::all_call(0x3C_4DD2), SECOND, Evidence::Clean)).unwrap();
        }
        for (second, odd) in [(1, false), (1, true), (6, false), (6, true)] {
            tracker.receive_multilateration(&frames::squitter(18, 2, 0x3C_4DD2, frames::airborne(Place { latitude: 52.0, longitude: 0.5 }, 10_000, odd)), second * SECOND);
        }
        let mut aircraft = json(&tracker, 6 * SECOND);
        aircraft.sort_by_key(|aircraft| aircraft.text("hex").to_owned());
        let [result, parked] = &aircraft[..] else { panic!("{aircraft:?}") };
        assert_eq!((parked.text("hex"), parked.text("type"), parked.text("alt_baro"), parked.number("gs"), parked.number("nic")), ("~123456", "adsb_other", "ground", 17.0, 8.0));
        assert_eq!((result.text("hex"), result.text("type"), result.number("messages")), ("3c4dd2", "mlat", 2.0));
        let names: Vec<&Json> = result.list("mlat").iter().collect();
        assert_eq!(names, ["alt_baro", "lat", "lon", "nic", "rc"].map(|name| Json::Text(name.to_owned())).iter().collect::<Vec<_>>());
    }

    #[test]
    fn about_the_receiver() {
        let known = Json::read(&receiver(Some(LONDON), 1.0));
        assert_eq!((known.number("refresh"), known.number("lat"), known.number("lon"), known.number("history")), (1000.0, 51.5, 0.0, 0.0));
        assert!(known.text("version").starts_with(env!("CARGO_PKG_VERSION")));
        assert_eq!(Json::read(&receiver(None, 0.5)).get("lat"), None);
    }

    #[test]
    fn strengths() {
        assert_eq!((decibels(1.0), decibels(0.1), decibels(0.0)), (0.0, -10.0, -49.5));
    }

    #[test]
    fn files_are_replaced_in_one_step() {
        let directory = std::env::temp_dir().join(format!("glint-json-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        for contents in ["{}", "{\"a\":1}"] {
            replace(&directory, "a.json", contents).unwrap();
            assert_eq!(std::fs::read_to_string(directory.join("a.json")).unwrap(), contents);
        }
        assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 1);
        std::fs::remove_dir_all(&directory).unwrap();
        assert!(replace(&directory, "a.json", "{}").is_err());
    }
}
