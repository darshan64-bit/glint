// SPDX-FileCopyrightText: 2026 darshan64-bit
// SPDX-License-Identifier: MIT

//! The table of aircraft in the terminal, for `--interactive`.

use crate::aircraft::{Aircraft, Tracker};
use crate::cpr::NAUTICAL_MILE;
use crate::dsp::CLOCK_RATE;
use crate::json::decibels;
use std::fmt::{Display, Write};

/// Clears the screen once, before the first table.
pub const CLEAR: &str = "\x1b[2J";

/// Distance in metres and direction, if the place is less than a minute old.
fn way(aircraft: &Aircraft, tracker: &Tracker, now: u64) -> Option<(f64, f64)> {
    let fix = aircraft.fix().filter(|fix| now.saturating_sub(fix.tick) <= 60 * u64::from(CLOCK_RATE))?;
    let station = tracker.station().place?;
    Some((station.distance(fix.place), station.direction(fix.place)))
}

/// Fills `out` with the table, the nearest aircraft first, and those without a place last. It has at most `height` lines
/// with `width` letters, and covers the table before. `messages` have been received since the start.
pub fn draw(out: &mut String, tracker: &Tracker, now: u64, messages: u64, (width, height): (usize, usize)) {
    let mut rows: Vec<(Option<(f64, f64)>, &Aircraft)> = tracker.aircraft(now).map(|aircraft| (way(aircraft, tracker, now), aircraft)).collect();
    let distance = |row: &(Option<(f64, f64)>, &Aircraft)| row.0.map_or(f64::INFINITY, |(distance, _)| distance);
    rows.sort_by(|a, b| distance(a).total_cmp(&distance(b)).then(a.1.address.cmp(&b.1.address)));
    out.clear();
    out.push_str("\x1b[H");
    let mut left = height;
    // The last line has no line break, or the terminal would scroll.
    let mut line = |text: &str| {
        if left > 0 {
            left -= 1;
            out.extend(text.chars().take(width));
            out.push_str(if left > 0 { "\x1b[K\r\n" } else { "\x1b[K" });
        }
    };
    let placed = rows.iter().filter(|(_, aircraft)| aircraft.fix().is_some_and(|fix| now.saturating_sub(fix.tick) <= 60 * u64::from(CLOCK_RATE))).count();
    line(&format!("Glint  {} aircraft, {placed} with a place, {messages} messages", rows.len()));
    line("");
    line("Address Callsign Code Alt ft   kt  Dir ft/min     nm From Signal  Count  Age");
    let room = height.saturating_sub(4).max(1);
    fn text(value: Option<impl Display>) -> String {
        value.map_or(String::new(), |value| value.to_string())
    }
    for (way, a) in rows.iter().take(if rows.len() > room + 1 { room } else { rows.len() }) {
        let altitude = if a.ground.get(now) == Some(true) { "ground".to_owned() } else { text(a.altitude.get(now)) };
        let mut row = String::new();
        // Writing to a string cannot fail.
        let _ = write!(
            row,
            "{:<7} {:<8} {:>4} {:>6} {:>4} {:>4} {:>6} {:>6} {:>4} {:>6.1} {:>6} {:>4}",
            format!("{}{:06X}", if a.icao { "" } else { "~" }, a.address),
            a.callsign.last().map_or(String::new(), |callsign| callsign.as_str().to_owned()),
            text(a.squawk.last().map(|squawk| format!("{squawk:04X}"))),
            altitude,
            text(a.ground_speed.get(now).map(|speed| speed.round() as i32)),
            text(a.track.get(now).or(a.way.get(now)).map(|degrees| degrees.round() as i32 % 360)),
            text(a.pressure_rate.get(now).or(a.height_rate.get(now))),
            text(way.map(|(distance, _)| format!("{:.1}", distance / NAUTICAL_MILE))),
            text(way.map(|(_, direction)| direction.round() as i32 % 360)),
            decibels(a.signal()),
            a.messages,
            now.saturating_sub(a.seen) / u64::from(CLOCK_RATE),
        );
        line(&row);
    }
    if rows.len() > room + 1 {
        line(&format!("and {} more", rows.len() - room));
    }
    out.push_str("\x1b[J");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpr::Place;
    use crate::dsp::{Evidence, Frame};
    use crate::position::Station;
    use crate::synth::frames;

    const SECOND: u64 = CLOCK_RATE as u64;

    /// The lines without the instructions for the terminal.
    fn lines(tracker: &Tracker, width: usize, height: usize) -> Vec<String> {
        let mut out = String::from("old");
        draw(&mut out, tracker, 5 * SECOND, 42, (width, height));
        assert!(out.starts_with("\x1b[H") && out.ends_with("\x1b[J"));
        let out = out.replace("\x1b[H", "").replace("\x1b[J", "").replace("\x1b[K", "");
        out.trim_end_matches("\r\n").split("\r\n").map(str::to_owned).collect()
    }

    #[test]
    fn the_nearest_first_and_as_many_as_fit() {
        let mut tracker = Tracker::new(Station { place: Some(Place { latitude: 51.5, longitude: 0.0 }), ..Station::default() });
        for (index, latitude) in [(1, 53.5), (2, 52.5)] {
            let place = Place { latitude, longitude: 0.0 };
            for content in [frames::airborne(place, 38_000, false), frames::airborne(place, 38_000, true), frames::callsign("GLT42"), frames::velocity(300, 400, -640)] {
                tracker.receive(&Frame::invented(&frames::squitter(17, 5, 0x40_6210 + index, content), SECOND, Evidence::Clean)).unwrap();
            }
        }
        for _ in 0..2 {
            tracker.receive(&Frame::invented(&frames::all_call(0x40_6200), 2 * SECOND, Evidence::Clean)).unwrap();
        }
        let table = lines(&tracker, 80, 24);
        assert_eq!(table[0], "Glint  3 aircraft, 2 with a place, 42 messages");
        assert_eq!(table[3], "406212  GLT42          38000  500   37   -640   60.0    0  -20.0      4    4");
        assert!(table[4].starts_with("406211 ") && table[5].starts_with("406200 "), "{table:?}");
        assert_eq!(table.len(), 6);
        // Nothing is wider than an old terminal, and the columns stand below their names.
        assert!(table.iter().all(|line| line.len() <= 80));
        assert_eq!(table[2].len(), table[3].len());
        // A small window.
        let table = lines(&tracker, 20, 5);
        assert_eq!((table.len(), table[3].as_str(), table[4].as_str()), (5, "406212  GLT42       ", "and 2 more"));
    }
}
