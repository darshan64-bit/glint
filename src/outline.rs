// SPDX-FileCopyrightText: 2026 darshan64-bit
// SPDX-License-Identifier: MIT

//! The outline of the range: how far the antenna has heard aircraft in each direction in the last hours.

use crate::cpr::Place;
use crate::dsp::CLOCK_RATE;
use crate::json::close;
use std::collections::VecDeque;
use std::fmt::Write;

/// One for each degree.
const DIRECTIONS: usize = 360;
const HOUR: u64 = 3600 * CLOCK_RATE as u64;

/// The farthest place in one direction.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Reach {
    /// In metres. 0 if nothing was heard there.
    distance: f32,
    latitude: f32,
    longitude: f32,
    /// In feet.
    altitude: i32,
}

/// Remembers the farthest places, hour by hour, so that old ones can be forgotten.
#[derive(Debug)]
pub struct Outline {
    /// The number of each hour since the start, and what was heard in it.
    hours: VecDeque<(u64, Box<[Reach; DIRECTIONS]>)>,
    /// So many of them are kept, the current one included.
    kept: u64,
}

impl Outline {
    /// Keeps the places for so many hours.
    pub fn new(hours: u32) -> Self {
        Self { hours: VecDeque::new(), kept: u64::from(hours.max(1)) }
    }

    /// Takes in a place where an aircraft was heard. `altitude` is in feet.
    pub fn add(&mut self, station: Place, place: Place, altitude: i32, tick: u64) {
        let hour = tick / HOUR;
        if self.hours.back().is_none_or(|(last, _)| *last < hour) {
            self.hours.push_back((hour, Box::new([Reach::default(); DIRECTIONS])));
            self.hours.retain(|(number, _)| number + self.kept > hour);
        }
        let Some((_, farthest)) = self.hours.back_mut() else { return };
        let distance = station.distance(place) as f32;
        let reach = &mut farthest[station.direction(place) as usize % DIRECTIONS];
        if distance > reach.distance {
            *reach = Reach { distance, latitude: place.latitude as f32, longitude: place.longitude as f32, altitude };
        }
    }

    /// The contents of `outline.json`: latitude, longitude and altitude of the farthest place in each direction, once
    /// around the station.
    pub fn json(&self, tick: u64) -> String {
        let now = tick / HOUR;
        let mut out = String::from("{\"actualRange\":{\"last24h\":{\"points\":[");
        for direction in 0..DIRECTIONS {
            let heard = self.hours.iter().filter(|(hour, _)| hour + self.kept > now).map(|(_, farthest)| farthest[direction]);
            let Some(farthest) = heard.max_by(|a, b| a.distance.total_cmp(&b.distance)).filter(|reach| reach.distance > 0.0) else { continue };
            // Writing to a string cannot fail.
            let _ = write!(out, "\n[{:.4},{:.4},{}],", farthest.latitude, farthest.longitude, farthest.altitude);
        }
        close(&mut out, '\n');
        out.push_str("]}}}\n");
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::check::Json;

    const LONDON: Place = Place { latitude: 51.5, longitude: 0.0 };

    fn points(outline: &Outline, hour: u64) -> Vec<Vec<f64>> {
        let json = Json::read(&outline.json(hour * HOUR));
        let list = json.get("actualRange").and_then(|range| range.get("last24h")).unwrap().list("points").to_vec();
        let numbers = |point: Json| match point {
            Json::List(values) => values.iter().map(|value| if let Json::Number(value) = value { *value } else { panic!("{value:?}") }).collect(),
            other => panic!("{other:?}"),
        };
        list.into_iter().map(numbers).collect()
    }

    #[test]
    fn the_farthest_place_in_each_direction() {
        let mut outline = Outline::new(3);
        assert_eq!(points(&outline, 0), Vec::<Vec<f64>>::new());
        let mut hear = |latitude, longitude, altitude, hour: u64| outline.add(LONDON, Place { latitude, longitude }, altitude, hour * HOUR + 5);
        // North, farther north, and not so far. Then something in the west.
        hear(52.5, 0.0, 10_000, 0);
        hear(53.5, 0.0, 38_000, 1);
        hear(52.0, 0.0, 5_000, 2);
        hear(51.5, -2.0, 20_000, 2);
        assert_eq!(points(&outline, 2), [[53.5, 0.0, 38_000.0], [51.5, -2.0, 20_000.0]]);
        // After three hours the farthest one is forgotten, even if nothing else was heard since.
        assert_eq!(points(&outline, 4), [[52.0, 0.0, 5_000.0], [51.5, -2.0, 20_000.0]]);
        assert_eq!(points(&outline, 5), Vec::<Vec<f64>>::new());
        outline.add(LONDON, Place { latitude: 50.0, longitude: 0.0 }, 1000, 100 * HOUR);
        assert_eq!((outline.hours.len(), points(&outline, 100).len()), (1, 1));
    }

    #[test]
    fn the_points_go_once_around() {
        let mut outline = Outline::new(24);
        for index in 0..720 {
            let (sin, cos) = (f64::from(index * 7 % 720) / 2.0 + 0.25).to_radians().sin_cos();
            outline.add(LONDON, Place { latitude: 51.5 + cos, longitude: 1.6 * sin }, 30_000, 7);
        }
        let points = points(&outline, 0);
        let directions: Vec<f64> = points.iter().map(|point| LONDON.direction(Place { latitude: point[0], longitude: point[1] })).collect();
        assert!(points.len() > 350 && directions.windows(2).all(|two| two[0] < two[1] + 0.02), "{directions:?}");
    }
}
