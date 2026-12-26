// SPDX-FileCopyrightText: 2026 darshan64-bit
// SPDX-License-Identifier: MIT

//! Compact Position Reporting: from the 34 bits of a position message to a place on Earth.
//!
//! To save bits, an aircraft does not send its latitude and longitude, but only where it is inside a cell of
//! about 360 by 360 nautical miles (a quarter of that on the ground), in 131,072 steps each way. Which one of the
//! many cells it is remains open. There are two ways to find out:
//!
//! * [`pair`]: every other message uses cells of a slightly different size. Only one place on Earth fits both.
//! * [`nearest`]: if it is known where the aircraft must be roughly, the place closest to that is the right one.
//!
//! Everything in here is arithmetic. Whether a place is plausible is decided in [`crate::position`].

use std::f64::consts::TAU;

/// Steps in a cell, each way.
const STEPS: i32 = 1 << 17;
/// Cells from pole to pole and back for even messages. Odd ones have one less.
const CELLS: i32 = 60;
/// The mean radius of the Earth in metres.
const RADIUS: f64 = 6_371_008.8;
/// Metres in a nautical mile.
pub const NAUTICAL_MILE: f64 = 1852.0;

/// A place on Earth in degrees, north and east positive.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    /// From -90 to 90.
    pub latitude: f64,
    /// From -180 to 180.
    pub longitude: f64,
}

impl Place {
    /// The shortest way to another place in metres, on a sphere.
    pub fn distance(self, to: Self) -> f64 {
        let half = |degrees: f64| (degrees.to_radians() / 2.0).sin().powi(2);
        let square = half(to.latitude - self.latitude) + half(to.longitude - self.longitude) * self.latitude.to_radians().cos() * to.latitude.to_radians().cos();
        2.0 * RADIUS * square.sqrt().min(1.0).asin()
    }

    /// The direction in which the shortest way to another place begins, in degrees from true north.
    pub fn direction(self, to: Self) -> f64 {
        let (from_sin, from_cos) = self.latitude.to_radians().sin_cos();
        let (to_sin, to_cos) = to.latitude.to_radians().sin_cos();
        let (turn_sin, turn_cos) = (to.longitude - self.longitude).to_radians().sin_cos();
        (turn_sin * to_cos).atan2(from_cos * to_sin - from_sin * to_cos * turn_cos).to_degrees().rem_euclid(360.0)
    }

    fn new(latitude: f64, longitude: f64) -> Option<Self> {
        (latitude.abs() <= 90.0).then(|| Self { latitude, longitude: (longitude + 180.0).rem_euclid(360.0) - 180.0 })
    }
}

/// A position as it was sent: where in a cell the aircraft is, in steps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Encoded {
    /// Which of the two sizes the cells have.
    pub odd: bool,
    latitude: i32,
    longitude: i32,
}

/// The cells of messages from the ground are a quarter as large, because their steps are four times finer.
fn circle(surface: bool) -> f64 {
    if surface { 90.0 } else { 360.0 }
}

/// How many cells fit side by side around the Earth at this latitude in even messages. They get fewer towards the
/// poles, so that all of them are about equally wide. Odd messages have one less.
fn cells_around(latitude: f64) -> i32 {
    if latitude.abs() > 87.0 {
        return 1;
    }
    // The definition of the standard, solved for the number of cells. For 87 degrees, rounding may lead to
    // something that is not a number, which becomes 0 and then 2.
    let narrowing = (1.0 - (TAU / f64::from(CELLS)).cos()) / latitude.to_radians().cos().powi(2);
    ((TAU / (1.0 - narrowing).acos()) as i32).clamp(2, CELLS - 1)
}

impl Encoded {
    /// From the bits of a message.
    pub fn read(odd: u32, latitude: u32, longitude: u32) -> Self {
        Self { odd: odd & 1 == 1, latitude: latitude as i32 % STEPS, longitude: longitude as i32 % STEPS }
    }

    /// What an aircraft at this place sends.
    pub fn new(place: Place, odd: bool, surface: bool) -> Self {
        let steps = |degrees: f64, cell: f64| ((degrees / cell).rem_euclid(1.0) * f64::from(STEPS)).round() as i32;
        let height = circle(surface) / f64::from(CELLS - i32::from(odd));
        let latitude = steps(place.latitude, height);
        // The width depends on the latitude that the receiver will work out.
        let received = height * ((place.latitude / height).floor() + f64::from(latitude) / f64::from(STEPS));
        let width = circle(surface) / f64::from((cells_around(received) - i32::from(odd)).max(1));
        Self { odd, latitude: latitude % STEPS, longitude: steps(place.longitude, width) % STEPS }
    }

    /// The bits for the latitude and the longitude, 17 each.
    pub fn bits(self) -> (u32, u32) {
        (self.latitude as u32, self.longitude as u32)
    }
}

/// The place of the newer one of two messages, if one is even and the other one odd.
///
/// They must be so close in time that the aircraft has moved less than 3 nautical miles in between, or 0.75 on
/// the ground. On the ground the place repeats every 90 degrees, so that `near` must tell roughly where it is.
/// `None` also if the aircraft has just crossed a line where the number of cells changes. The next message helps.
pub fn pair(older: Encoded, newer: Encoded, surface: bool, near: Option<Place>) -> Option<Place> {
    let (even, odd) = match (older.odd, newer.odd) {
        (false, true) => (older, newer),
        (true, false) => (newer, older),
        _ => return None,
    };
    let circle = circle(surface);
    // From the south pole up, the two sizes of cells shift against each other by one cell in all. The difference
    // of the two values tells how far this has gone, and so in which cell the aircraft is.
    let cell = |even: i32, odd: i32, cells: i32| ((cells - 1) * even - cells * odd + STEPS / 2).div_euclid(STEPS);
    let index = cell(even.latitude, odd.latitude, CELLS);
    let latitude = |message: Encoded| {
        let cells = CELLS - i32::from(message.odd);
        let north = circle / f64::from(cells) * (f64::from(index.rem_euclid(cells)) + f64::from(message.latitude) / f64::from(STEPS));
        match near {
            // The southern half has the same values.
            Some(near) if surface => north + circle * ((near.latitude - north) / circle).round(),
            _ => north - if north >= 270.0 { 360.0 } else { 0.0 },
        }
    };
    if surface && near.is_none() {
        return None;
    }
    let around = cells_around(latitude(even));
    if around != cells_around(latitude(odd)) {
        return None;
    }
    let index = cell(even.longitude, odd.longitude, around);
    let cells = (around - i32::from(newer.odd)).max(1);
    let mut longitude = circle / f64::from(cells) * (f64::from(index.rem_euclid(cells)) + f64::from(newer.longitude) / f64::from(STEPS));
    if let (true, Some(near)) = (surface, near) {
        longitude += circle * ((near.longitude - longitude) / circle).round();
    }
    Place::new(latitude(newer), longitude)
}

/// The place closest to `near` that a message can mean. It is the right one if the aircraft is less than half a
/// cell away from there, see [`reach`].
pub fn nearest(message: Encoded, surface: bool, near: Place) -> Option<Place> {
    let closest = |steps: i32, cell: f64, near: f64| {
        let part = f64::from(steps) / f64::from(STEPS);
        cell * ((near / cell - part).round() + part)
    };
    let latitude = closest(message.latitude, circle(surface) / f64::from(CELLS - i32::from(message.odd)), near.latitude);
    let cells = (cells_around(latitude) - i32::from(message.odd)).max(1);
    Place::new(latitude, closest(message.longitude, circle(surface) / f64::from(cells), near.longitude))
}

/// How far away in metres a place may be for [`nearest`] to be sure.
pub fn reach(surface: bool) -> f64 {
    NAUTICAL_MILE * if surface { 45.0 } else { 180.0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modes::Report;
    use crate::synth::Random;

    fn message(hex: &str) -> Encoded {
        let frame: Vec<u8> = (0..14).map(|index| u8::from_str_radix(&hex[2 * index..2 * index + 2], 16).unwrap()).collect();
        Report::read(&frame).position.unwrap().encoded
    }

    fn assert_near(place: Option<Place>, latitude: f64, longitude: f64) {
        let place = place.unwrap();
        assert!((place.latitude - latitude).abs() < 6e-6 && (place.longitude - longitude).abs() < 6e-6, "{place:?} instead of {latitude}, {longitude}");
    }

    // The frames are published examples: J. Sun, "The 1090 Megahertz Riddle", 2nd edition, 2021.

    #[test]
    fn a_pair_in_the_air() {
        let (even, odd) = (message("8D40621D58C382D690C8AC2863A7"), message("8D40621D58C386435CC412692AD6"));
        assert_near(pair(odd, even, false, None), 52.257_20, 3.919_37);
        assert_near(pair(even, odd, false, None), 52.265_78, 3.938_91);
        assert_eq!((pair(even, even, false, None), pair(odd, odd, false, None)), (None, None));
        // The same place from one message, if it is known roughly.
        assert_near(nearest(even, false, Place { latitude: 52.258, longitude: 3.918 }), 52.257_20, 3.919_37);
        assert_near(nearest(even, false, Place { latitude: 50.0, longitude: 6.0 }), 52.257_20, 3.919_37);
    }

    #[test]
    fn a_pair_on_the_ground() {
        let (even, odd) = (message("8C4841753AAB238733C8CD4020B1"), message("8C4841753A8A35323FAEBDAC702D"));
        let near = Place { latitude: 51.990, longitude: 4.375 };
        assert_near(pair(even, odd, true, Some(near)), 52.320_61, 4.734_73);
        assert_near(pair(odd, even, true, Some(near)), 52.323_04, 4.730_47);
        assert_near(nearest(odd, true, near), 52.320_61, 4.734_73);
        assert_eq!(pair(odd, even, true, None), None);
    }

    /// The table of the standard: up to this latitude there are so many cells.
    #[test]
    fn cells_get_fewer_towards_the_poles() {
        for (latitude, cells) in [(10.470_471_30, 59), (14.828_174_37, 58), (29.911_356_86, 52), (45.546_267_23, 42), (53.095_161_53, 36), (59.954_592_77, 30), (70.454_510_75, 20), (79.294_282_25, 11), (86.535_369_98, 3), (87.0, 2)] {
            for latitude in [latitude, -latitude] {
                assert_eq!((cells_around(latitude * 0.999_999), cells_around(latitude * 1.000_001)), (cells, cells - 1), "{latitude}");
            }
        }
        assert_eq!((cells_around(0.0), cells_around(87.0), cells_around(90.0)), (59, 2, 1));
    }

    /// Everywhere on Earth, what an aircraft encodes leads back to where it is, within the size of a step.
    #[test]
    fn there_and_back() {
        let mut random = Random::new(11);
        let mut between = |least: f64, most: f64| least + (most - least) * random.fraction();
        let mut missed = 0;
        for index in 0..200_000 {
            // Equally many places everywhere, and many around the poles and the line where the date changes.
            let place = match index % 4 {
                0 => Place { latitude: between(-90.0, 90.0), longitude: 180.0 - between(0.0, 0.001) * between(-1.0, 1.0).signum() },
                1 => Place { latitude: between(85.0, 90.0) * between(-1.0, 1.0).signum(), longitude: between(-180.0, 180.0) },
                _ => Place { latitude: between(-1.0, 1.0).asin().to_degrees(), longitude: between(-180.0, 180.0) },
            };
            let place = Place::new(place.latitude, place.longitude).unwrap();
            let surface = index % 8 > 3;
            // Up to 10 seconds later it is up to 1.6 nautical miles away, or 0.4 on the ground.
            let moved = if surface { 0.0066 } else { 0.026 };
            let later = Place::new((place.latitude + between(-moved, moved)).clamp(-90.0, 90.0), place.longitude + between(-moved, moved)).unwrap();
            let (rough_north, rough_east) = (between(-0.7, 0.7), between(-0.7, 0.7));
            let near = Place::new((place.latitude + rough_north).clamp(-90.0, 90.0), place.longitude + rough_east).unwrap();
            let odd = index % 3 == 0;
            let (first, second) = (Encoded::new(place, odd, surface), Encoded::new(later, !odd, surface));
            // A step is 5.1 m high in the air and 1.3 m on the ground. The widest ones are where a cell reaches all
            // around the Earth, near the poles: 18.5 m. Rounding makes at most half of that.
            let most = if surface { 2.5 } else { 10.0 };
            match pair(first, second, surface, Some(near)) {
                Some(found) => assert!(found.distance(later) < most, "{later:?} became {found:?}, first {place:?}"),
                None => missed += 1,
            }
            let found = nearest(second, surface, near).unwrap();
            assert!(found.distance(later) < most, "{later:?} became {found:?} near {near:?}");
        }
        // Rarely, a line where the number of cells changes lies between the two.
        assert!(missed < 2_000, "{missed}");
    }

    #[test]
    fn distances_and_directions() {
        // From the Equator to a pole it is a quarter of the way around.
        let origin = Place { latitude: 0.0, longitude: 0.0 };
        assert!((origin.distance(Place { latitude: 90.0, longitude: 0.0 }) - RADIUS * TAU / 4.0).abs() < 1.0);
        assert!((origin.distance(Place { latitude: 0.0, longitude: 180.0 }) - RADIUS * TAU / 2.0).abs() < 1.0);
        // One minute of latitude is about a nautical mile.
        assert!((origin.distance(Place { latitude: 1.0 / 60.0, longitude: 0.0 }) - NAUTICAL_MILE).abs() < 2.0);
        for (latitude, longitude, direction) in [(1.0, 0.0, 0.0), (0.0, 1.0, 90.0), (-1.0, 0.0, 180.0), (0.0, -1.0, 270.0)] {
            assert!((origin.direction(Place { latitude, longitude }) - direction).abs() < 1e-9);
        }
        // Across the line where the date changes the way is short.
        let (west, east) = (Place { latitude: 10.0, longitude: 179.9 }, Place { latitude: 10.0, longitude: -179.9 });
        assert!(west.distance(east) < 22_000.0 && (west.direction(east) - 90.0).abs() < 0.1);
    }
}
