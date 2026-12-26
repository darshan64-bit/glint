// SPDX-FileCopyrightText: 2026 darshan64-bit
// SPDX-License-Identifier: MIT

//! Format 18, which others than transponders use: vehicles, gliders, and ground stations that pass on what a radar sees
//! or what aircraft send on another frequency. What the bits mean depends on who sends them.

use glint::aircraft::Tracker;
use glint::cpr::Place;
use glint::dsp::CLOCK_RATE;
use glint::json;
use glint::modes::Source;
use glint::position::Station;

const PLACE: Place = Place { latitude: 51.6, longitude: -0.3 };
const SECOND: u64 = CLOCK_RATE as u64;

/// What is known after these frames, which come in twice, one every second. Also returns when that is.
fn receive(frames: &[&str]) -> (Tracker, u64) {
    let mut tracker = Tracker::new(Station { place: Some(Place { latitude: 51.5, longitude: -0.12 }), ..Station::default() });
    let mut now = 0;
    for hex in frames.iter().chain(frames) {
        let bytes: Vec<_> = (0..hex.len()).step_by(2).map(|at| u8::from_str_radix(&hex[at..at + 2], 16).expect("digits")).collect();
        now += SECOND;
        assert!(tracker.receive_remote(&bytes, 0.1, now).is_some(), "{hex}");
    }
    (tracker, now)
}

/// What maps are told, without the time.
fn told(tracker: &Tracker, now: u64) -> String {
    let mut out = String::new();
    json::all_aircraft(&mut out, tracker, now, 0.0, 0);
    out.split_once("\"aircraft\"").expect("a list").1.to_owned()
}

fn contains(text: &str, wanted: &[&str], line: &str) {
    for wanted in wanted {
        assert!(text.contains(wanted), "{wanted} is missing for {line}\n{text}");
    }
}

#[test]
fn every_control_field_with_every_kind_of_message() {
    let mut count = 0;
    for line in include_str!("format18.txt").lines().filter(|line| !line.starts_with('#')) {
        let parts: Vec<_> = line.split(' ').collect();
        let [control, kind, mark, frames @ ..] = &parts[..] else { panic!("{line}") };
        let (tracker, now) = receive(frames);
        let text = told(&tracker, now);
        count += 1;
        // Who it is, and whether the address is one of ICAO.
        let (source, icao, name) = match (*control, *mark) {
            ("0", _) => (Source::AdsbOther, true, "adsb_icao_nt"),
            ("1", _) => (Source::AdsbOther, false, "adsb_other"),
            ("2", "0") => (Source::Radar, true, "tisb_icao"),
            ("2", _) => (Source::RadarTrack, false, "tisb_trackfile"),
            ("5", _) => (Source::Radar, false, "tisb_other"),
            ("6", "0") => (Source::Rebroadcast, true, "adsr_icao"),
            ("6", _) => (Source::Rebroadcast, false, "adsr_other"),
            _ => {
                // Not about one aircraft, or not understood. Such messages are only passed on.
                assert_eq!((tracker.aircraft(now).count(), tracker.counts.messages), (0, 2 * frames.len() as u64), "{line}");
                continue;
            }
        };
        let address = u32::from_str_radix(&frames[0][2..8], 16).expect("digits");
        assert!(tracker.find(address, !icao).is_none(), "{line}");
        let aircraft = tracker.find(address, icao).expect(line);
        assert_eq!((aircraft.source(now), tracker.aircraft(now).count()), (source, 1), "{line}");
        contains(&text, &[&format!("\"hex\":\"{}{address:06x}\",\"type\":\"{name}\"", if icao { "" } else { "~" })], line);
        // The mark must not change what is said, or how good it is.
        let wanted: &[&str] = match *kind {
            "position" => &["\"alt_baro\":5000,", "\"nic\":8,\"rc\":186,"],
            "surface" => &["\"alt_baro\":\"ground\"", "\"gs\":16.0,", "\"track\":90.0", "\"nic\":8,\"rc\":186,"],
            // The same bits: how exact the speed is, or if a radar says so, the position.
            "velocity" if matches!(*control, "2" | "5") => &["\"gs\":223.6,", "\"track\":26.57,", "\"baro_rate\":-640,", "\"nac_p\":10,"],
            "velocity" => &["\"gs\":223.6,", "\"track\":26.57,", "\"baro_rate\":-640,", "\"nac_v\":2,"],
            "callsign" => &["\"flight\":\"GLT12   \"", "\"category\":\"A3\""],
            "emergency" => &["\"emergency\":\"general\"", "\"squawk\":\"7701\""],
            "target" => &["\"nav_altitude_mcp\":9984,", "\"nav_qnh\":1012.8,", "\"nav_heading\":90.0", "\"nac_p\":9,"],
            "status" => &["\"version\":2,", "\"nac_p\":9,", "\"sil\":3,"],
            _ => panic!("{line}"),
        };
        contains(&text, wanted, line);
        if matches!(*kind, "position" | "surface") {
            assert!(aircraft.fix().expect(line).place.distance(PLACE) < 10.0, "{line}");
        }
        if *kind == "velocity" {
            assert_eq!((aircraft.nac_v.last().is_none(), aircraft.height_above_altitude.last().is_none()), (matches!(source, Source::Radar | Source::RadarTrack), matches!(source, Source::Radar | Source::RadarTrack)), "{line}");
        }
    }
    assert_eq!(count, 80);
}

/// Messages that ground stations in the USA have really sent, from the tests of the project adsb_deku.
#[test]
fn messages_from_real_ground_stations() {
    for (hex, wanted) in [
        // The callsign is the registration that belongs to this address.
        ("96A082FB213B1CF2113820D6EDDF", &["\"hex\":\"a082fb\",\"type\":\"adsr_icao\",\"flight\":\"N132DS  \"", "\"category\":\"A1\""][..]),
        ("96A6C24699141E0E8018074AA959", &["\"hex\":\"a6c246\",\"type\":\"adsr_icao\"", "\"gs\":118.6,", "\"track\":345.85,", "\"geom_rate\":320,", "\"nac_v\":2,"]),
        // On the ground.
        ("96A4D01FF900210600493075E234", &["\"hex\":\"a4d01f\",\"type\":\"adsr_icao\"", "\"alt_baro\":\"ground\"", "\"version\":2,", "\"nac_p\":9,", "\"sil\":3,", "\"sda\":2,"]),
        // For the speed of an aircraft, there is no accuracy 7. For the position of a radar, it is usual.
        ("92A24528993C238900062053CDEF", &["\"hex\":\"a24528\",\"type\":\"tisb_icao\"", "\"gs\":78.7,", "\"track\":205.59,", "\"nac_p\":7,"]),
        ("95298FCA680946499671468C7ACA", &["\"hex\":\"~298fca\",\"type\":\"tisb_other\"", "\"alt_baro\":700,"]),
    ] {
        let (tracker, now) = receive(&[hex]);
        contains(&told(&tracker, now), wanted, hex);
    }
}
