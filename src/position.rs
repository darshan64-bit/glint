// SPDX-FileCopyrightText: 2026 darshan64-bit
// SPDX-License-Identifier: MIT

//! Where an aircraft is: from encoded positions to a place that can be believed.
//!
//! A position message on its own fits many places on Earth (see [`crate::cpr`]). And even a message that arrived
//! without an error can be wrong: satellite navigation is disturbed in many regions, transponders are faulty, and
//! now and then two aircraft use the same address. So every place has to pass two tests: this receiver must be
//! able to hear the aircraft there, and the aircraft must be able to have flown there since the last place.
//!
//! What fails is not thrown away blindly. The last place that passed stays, and the other one becomes its rival.
//! If the following messages agree with the rival, it was right, and takes over.
//!
//! For aircraft that do not tell their place, other computers work it out from the times at which several receivers
//! heard them. That can go wrong by hundreds of kilometres, and nothing in the result shows it. So a place that was
//! calculated only counts when the next result agrees with it.

use crate::cpr::{self, Place};
use crate::dsp::CLOCK_RATE;
use crate::modes::Position;

/// What the receiver knows about itself.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Station {
    /// Where the antenna stands, if that is known.
    pub place: Option<Place>,
    /// No aircraft can be heard from further away than this, in metres.
    pub range: f64,
}

impl Default for Station {
    /// Nobody knows where. An aircraft at 45,000 feet is behind the horizon after 300 nautical miles at the latest,
    /// unless the antenna stands on a mountain.
    fn default() -> Self {
        Self { place: None, range: 450.0 * cpr::NAUTICAL_MILE }
    }
}

impl Station {
    fn hears(&self, place: Place) -> bool {
        self.place.is_none_or(|station| station.distance(place) <= self.range)
    }
}

/// A position as it was received, not a place yet.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Observation {
    /// When, on the clock of [`crate::dsp::Frame::tick`].
    pub tick: u64,
    /// What was received.
    pub position: Position,
    /// Whether it arrived without an error, so that nothing had to be repaired.
    pub clean: bool,
    /// By how many metres it may be wrong. A radar or a calculation from several receivers is less exact than the
    /// aircraft itself.
    pub margin: f64,
    /// The speed of the aircraft in knots, if it was heard lately.
    pub speed: Option<f32>,
    /// Whether the aircraft did not tell it, but other computers have worked it out.
    pub calculated: bool,
}

/// A place at which an aircraft was at some time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fix {
    /// When.
    pub tick: u64,
    /// Where.
    pub place: Place,
    /// The message it comes from.
    pub position: Position,
    /// How fast it was then in knots, if that was known.
    pub speed: Option<f32>,
}

/// What became of a position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// It is not known yet in which cell the aircraft is. That takes a second message.
    Open,
    /// The place has passed all tests.
    Accepted,
    /// The aircraft cannot have flown there since the last place.
    TooFast,
    /// The receiver cannot hear an aircraft there.
    TooFar,
}

/// Follows the position of one aircraft.
#[derive(Clone, Debug, Default)]
pub struct Locator {
    /// The last even and the last odd message.
    last: [Option<Observation>; 2],
    fix: Option<Fix>,
    /// A place that contradicts `fix` or needs a confirmation, and how many messages in a row agree with it.
    rival: Option<(Fix, u8)>,
    /// Positions refused since the last one that was accepted.
    refused: u32,
    paired: bool,
}

fn seconds(from: u64, to: u64) -> f64 {
    to.saturating_sub(from) as f64 / f64::from(CLOCK_RATE)
}

impl Locator {
    /// So many messages in a row must agree with a place that contradicts the last one.
    const CONVINCING: u8 = 3;
    /// Calculated places that arrive within so many seconds are the same result: it comes as an even and an odd one.
    const SAME: f64 = 0.5;
    /// After so many seconds, a rival confirms nothing any more, because the aircraft could be anywhere by then. For the
    /// same reason a calculated place needs a confirmation again.
    const FRESH: f64 = 60.0;

    /// The last place that has passed all tests.
    pub fn fix(&self) -> Option<Fix> {
        self.fix
    }

    /// How many positions in a row have failed since then.
    pub fn refused(&self) -> u32 {
        self.refused
    }

    /// Whether the last position had a partner, an even one an odd one or the other way round, close enough in time.
    pub fn paired(&self) -> bool {
        self.paired
    }

    /// Forgets the last messages, but not the place.
    pub fn forget_messages(&mut self) {
        self.last = [None; 2];
    }

    /// Takes in a position.
    pub fn observe(&mut self, new: Observation, station: &Station) -> Verdict {
        let Position { encoded, surface, .. } = new.position;
        let partner = self.last[usize::from(!encoded.odd)].filter(|old| old.position.surface == surface && seconds(old.tick, new.tick) <= Self::patience(&new));
        self.last[usize::from(encoded.odd)] = Some(new);
        self.paired = partner.is_some();
        let fix = |place| Fix { tick: new.tick, place, position: new.position, speed: new.speed };

        // Usually this is simple: the aircraft is still around where it was.
        let valid = self.fix.filter(|old| Self::way(old, &new) < cpr::reach(surface) && !(new.calculated && seconds(old.tick, new.tick) > Self::FRESH));
        if let Some(place) = valid.and_then(|old| Self::next(&old, &new)).filter(|&place| station.hears(place)) {
            self.fix = Some(fix(place));
            self.rival = None;
            self.refused = 0;
            return Verdict::Accepted;
        }

        // Otherwise it takes two messages to find a place, or one that agrees with the rival.
        self.rival = self.rival.filter(|(rival, _)| seconds(rival.tick, new.tick) <= Self::FRESH);
        let near = valid.map(|old| old.place).or(station.place);
        let (place, clean) = match partner.and_then(|old| Some((cpr::pair(old.position.encoded, encoded, surface, near)?, old.clean && new.clean))) {
            Some(found) => found,
            None => match self.rival.and_then(|(rival, _)| Self::next(&rival, &new)) {
                Some(place) => (place, new.clean),
                None if valid.is_some() => return self.refuse(Verdict::TooFast),
                None => return Verdict::Open,
            },
        };
        if !station.hears(place) {
            return self.refuse(Verdict::TooFar);
        }
        let known = self.rival.filter(|(rival, _)| rival.place.distance(place) <= Self::way(rival, &new));
        // Both halves of a result agree, of course. That does not count.
        let repeated = known.filter(|(rival, _)| new.calculated && seconds(rival.tick, new.tick) < Self::SAME);
        let agreeing = known.map_or(1, |(_, agreeing)| agreeing + 1);
        // Without a place that it contradicts, a clean pair is enough, or two of them if one was repaired or if they
        // were calculated.
        let needed = if valid.is_some() { Self::CONVINCING } else { 2 - u8::from(clean && !new.calculated) };
        if repeated.is_none() && agreeing >= needed {
            (self.fix, self.rival, self.refused) = (Some(fix(place)), None, 0);
            return Verdict::Accepted;
        }
        self.rival = repeated.or(Some((fix(place), agreeing)));
        if valid.is_some() { self.refuse(Verdict::TooFast) } else { Verdict::Open }
    }

    fn refuse(&mut self, verdict: Verdict) -> Verdict {
        self.refused = self.refused.saturating_add(1);
        verdict
    }

    /// For how many seconds an even and an odd message belong together. The standard says so.
    fn patience(new: &Observation) -> f64 {
        match (new.position.surface, new.speed) {
            _ if new.calculated => Self::SAME,
            (false, _) => 10.0,
            (true, Some(speed)) if speed <= 25.0 => 50.0,
            (true, _) => 25.0,
        }
    }

    /// The way that the aircraft can have made since it was at `old`, in metres.
    fn way(old: &Fix, new: &Observation) -> f64 {
        const KNOT: f64 = cpr::NAUTICAL_MILE / 3600.0;
        // It may have been faster in the meantime. If the speed is unknown, no airliner and hardly any other
        // aircraft is faster than this.
        let knots = |speed: Option<f32>, surface: bool| match speed {
            Some(speed) => f64::from(speed) * 1.25 + 50.0,
            None if surface => 150.0,
            None => 900.0,
        };
        let fastest = knots(old.speed, old.position.surface).max(knots(new.speed, new.position.surface));
        // A position may be two seconds old when it is sent.
        new.margin + fastest * KNOT * (seconds(old.tick, new.tick) + 2.0)
    }

    /// Where the aircraft is now if it was at `old` before, unless it cannot have come so far.
    fn next(old: &Fix, new: &Observation) -> Option<Place> {
        let way = Self::way(old, new);
        if way >= cpr::reach(new.position.surface) {
            return None;
        }
        cpr::nearest(new.position.encoded, new.position.surface, old.place).filter(|place| place.distance(old.place) <= way)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpr::Encoded;

    const SECOND: f64 = CLOCK_RATE as f64;
    const LONDON: Place = Place { latitude: 51.5, longitude: 0.0 };

    /// An aircraft that sends its position, and a receiver that listens.
    struct Scene {
        locator: Locator,
        station: Station,
        odd: bool,
    }

    impl Scene {
        fn new() -> Self {
            Self { locator: Locator::default(), station: Station { place: Some(LONDON), ..Station::default() }, odd: false }
        }

        fn observation(&mut self, second: f64, latitude: f64, longitude: f64, surface: bool) -> Observation {
            self.odd = !self.odd;
            let encoded = Encoded::new(Place { latitude, longitude }, self.odd, surface);
            let position = Position { encoded, surface, type_code: if surface { 7 } else { 11 }, supplement_b: false };
            Observation { tick: (second * SECOND) as u64, position, clean: true, margin: 1000.0, speed: Some(if surface { 20.0 } else { 450.0 }), calculated: false }
        }

        /// Sends a clean position in the air. Even and odd ones take turns.
        fn send(&mut self, second: f64, latitude: f64, longitude: f64) -> Verdict {
            let observation = self.observation(second, latitude, longitude, false);
            self.locator.observe(observation, &self.station)
        }

        fn assert_at(&self, latitude: f64, longitude: f64) {
            let place = self.locator.fix().unwrap().place;
            assert!(place.distance(Place { latitude, longitude }) < 10.0, "{place:?} instead of {latitude}, {longitude}");
        }
    }

    #[test]
    fn two_messages_make_a_place_and_one_continues_it() {
        let mut scene = Scene::new();
        assert_eq!((scene.send(0.0, 52.0, 1.0), scene.locator.fix()), (Verdict::Open, None));
        assert_eq!(scene.send(0.5, 52.001, 1.0), Verdict::Accepted);
        scene.assert_at(52.001, 1.0);
        // 450 knots north for 10 minutes without a message are 75 nautical miles.
        assert_eq!(scene.send(600.0, 53.25, 1.0), Verdict::Accepted);
        scene.assert_at(53.25, 1.0);
        // After an hour it could be in any cell again.
        assert_eq!(scene.send(4200.0, 52.0, 1.0), Verdict::Open);
        scene.assert_at(53.25, 1.0);
        assert_eq!(scene.send(4201.0, 52.0, 1.0), Verdict::Accepted);
        scene.assert_at(52.0, 1.0);
    }

    #[test]
    fn a_pair_must_not_be_too_far_apart_in_time() {
        for (surface, speed, together, apart) in [(false, Some(450.0), 9.9, 10.1), (true, Some(20.0), 49.0, 51.0), (true, Some(60.0), 24.0, 26.0), (true, None, 24.0, 26.0)] {
            for (time, verdict) in [(together, Verdict::Accepted), (apart, Verdict::Open)] {
                let mut scene = Scene::new();
                for (second, expected) in [(0.0, Verdict::Open), (time, verdict)] {
                    let observation = Observation { speed, ..scene.observation(second, 51.6, 0.1, surface) };
                    assert_eq!(scene.locator.observe(observation, &scene.station), expected, "{surface} {speed:?} {time}");
                }
            }
        }
    }

    #[test]
    fn a_wrong_position_does_not_move_the_aircraft() {
        let mut scene = Scene::new();
        scene.send(0.0, 52.0, 1.0);
        scene.send(0.5, 52.0, 1.0);
        // It would have to fly 60 nautical miles in a second. Together with the last right one, the first wrong one
        // even leads to the other side of the Earth.
        assert_eq!((scene.send(1.5, 53.0, 1.0), scene.send(2.0, 53.0, 1.0)), (Verdict::TooFar, Verdict::TooFast));
        assert_eq!(scene.locator.refused(), 2);
        scene.assert_at(52.0, 1.0);
        assert_eq!((scene.send(2.5, 52.003, 1.0), scene.locator.refused()), (Verdict::Accepted, 0));
        scene.assert_at(52.003, 1.0);
    }

    #[test]
    fn a_place_that_goes_on_convinces() {
        let mut scene = Scene::new();
        scene.send(0.0, 52.0, 1.0);
        scene.send(0.5, 52.0, 1.0);
        // The first one finds no partner that fits: together with the last one before, it leads nowhere.
        let verdicts: Vec<_> = (0..6).map(|index| scene.send(1.0 + f64::from(index) * 0.5, 54.0 + f64::from(index) * 0.001, 3.0)).collect();
        let changed = verdicts.iter().position(|verdict| *verdict == Verdict::Accepted).unwrap();
        assert!((2..=4).contains(&changed) && verdicts[changed..].iter().all(|verdict| *verdict == Verdict::Accepted), "{verdicts:?}");
        scene.assert_at(54.005, 3.0);
    }

    /// Two aircraft with one address: the first one stays until it falls silent.
    #[test]
    fn two_aircraft_with_the_same_address() {
        let mut scene = Scene::new();
        scene.send(0.0, 52.0, 1.0);
        for index in 1..100 {
            let second = f64::from(index);
            scene.send(second, 52.0 + 0.002 * second, 1.0);
            scene.odd = !scene.odd;
            assert_ne!(scene.send(second + 0.5, 50.0, -1.0), Verdict::Accepted, "{second}");
            scene.assert_at(52.0 + 0.002 * second, 1.0);
        }
        for index in 0..5 {
            scene.send(100.0 + f64::from(index), 50.0, -1.0);
        }
        scene.assert_at(50.0, -1.0);
    }

    #[test]
    fn repaired_messages_need_a_confirmation() {
        let mut scene = Scene::new();
        let mut send = |second: f64, clean| {
            let observation = Observation { clean, ..scene.observation(second, 52.0, 1.0, false) };
            scene.locator.observe(observation, &scene.station)
        };
        assert_eq!((send(0.0, false), send(0.5, true), send(1.0, false)), (Verdict::Open, Verdict::Open, Verdict::Accepted));
    }

    /// This is how it happened at a station: the first result was 213 km away from the truth, the next one came after
    /// 95 seconds, and up to then the aircraft was at the wrong end of the map.
    #[test]
    fn one_calculated_place_is_not_enough() {
        /// Two messages at the same time, an even and an odd one.
        fn result(scene: &mut Scene, second: f64, latitude: f64, longitude: f64) -> [Verdict; 2] {
            [(); 2].map(|()| {
                let observation = Observation { calculated: true, margin: 5000.0, speed: None, ..scene.observation(second, latitude, longitude, false) };
                scene.locator.observe(observation, &scene.station)
            })
        }
        let mut scene = Scene::new();
        assert_eq!(result(&mut scene, 0.0, 50.1, 1.3), [Verdict::Open; 2]);
        assert_eq!(result(&mut scene, 95.0, 51.5, 0.0), [Verdict::Open; 2]);
        assert_eq!(scene.locator.fix(), None);
        assert_eq!(result(&mut scene, 106.0, 51.504, -0.008), [Verdict::Accepted; 2]);
        scene.assert_at(51.504, -0.008);
        // From now on one is enough, and a wrong one does no harm.
        assert_eq!(result(&mut scene, 111.0, 51.506, -0.012), [Verdict::Accepted; 2]);
        assert_eq!(result(&mut scene, 116.0, 50.1, 1.3), [Verdict::TooFast; 2]);
        scene.assert_at(51.506, -0.012);
        assert_eq!(result(&mut scene, 121.0, 51.51, -0.02), [Verdict::Accepted; 2]);
        // Ten minutes later, the aircraft could have flown to the wrong place. So it takes two again.
        assert_eq!(result(&mut scene, 721.0, 50.1, 1.3), [Verdict::Open; 2]);
        assert_eq!(result(&mut scene, 726.0, 51.7, -0.4), [Verdict::Open; 2]);
        scene.assert_at(51.51, -0.02);
        assert_eq!(result(&mut scene, 731.0, 51.702, -0.404), [Verdict::Accepted; 2]);
        scene.assert_at(51.702, -0.404);

        // Whoever says the same thing again at once does not confirm it.
        let mut scene = Scene::new();
        assert_eq!([0.0, 0.1, 0.3, 0.4].map(|second| result(&mut scene, second, 51.5, 0.0)), [[Verdict::Open; 2]; 4]);
        assert_eq!(result(&mut scene, 0.6, 51.5, 0.0), [Verdict::Accepted; 2]);
    }

    #[test]
    fn an_old_rival_confirms_nothing() {
        for (later, verdict) in [(50.0, Verdict::Accepted), (70.0, Verdict::Open)] {
            let mut scene = Scene::new();
            let mut send = |second: f64, latitude: f64| {
                let observation = Observation { clean: false, ..scene.observation(second, latitude, 1.0, false) };
                scene.locator.observe(observation, &scene.station)
            };
            assert_eq!((send(0.0, 52.0), send(0.5, 52.0), send(later, 52.05)), (Verdict::Open, Verdict::Open, verdict), "{later}");
        }
    }

    #[test]
    fn nothing_beyond_the_range() {
        let mut scene = Scene::new();
        scene.station.range = 200.0 * cpr::NAUTICAL_MILE;
        scene.send(0.0, 55.5, 0.0);
        assert_eq!((scene.send(0.5, 55.5, 0.0), scene.locator.fix()), (Verdict::TooFar, None));
        assert_eq!(scene.locator.refused(), 1);
        // A receiver that does not know where it is cannot judge that.
        scene.station.place = None;
        assert_eq!(scene.send(1.0, 55.5, 0.0), Verdict::Accepted);
    }

    #[test]
    fn landing_and_taking_off() {
        let mut scene = Scene::new();
        scene.send(0.0, 51.48, -0.40);
        scene.send(0.5, 51.48, -0.40);
        // On the ground one message is enough if the aircraft was seen landing.
        let landed = scene.observation(10.0, 51.477, -0.43, true);
        assert_eq!(scene.locator.observe(landed, &scene.station), Verdict::Accepted);
        scene.assert_at(51.477, -0.43);
        assert_eq!(scene.send(300.0, 51.47, -0.45), Verdict::Accepted);
        // If it was not, the place of the receiver tells which quarter of the Earth is meant.
        for station in [Some(LONDON), None] {
            let mut scene = Scene::new();
            scene.station.place = station;
            let verdicts = [0.0, 1.0].map(|second| {
                let parked = scene.observation(second, 51.477, -0.43, true);
                scene.locator.observe(parked, &scene.station)
            });
            assert_eq!(verdicts, [Verdict::Open, if station.is_some() { Verdict::Accepted } else { Verdict::Open }]);
        }
    }

    /// Around the Earth in all directions, across the poles and the line where the date changes: once found, an
    /// aircraft is never lost.
    #[test]
    fn a_long_flight() {
        for step in [(0.004, 0.0), (0.0, 0.008), (-0.003, -0.006), (0.002, 0.008)] {
            let mut scene = Scene::new();
            scene.station.place = None;
            let (mut latitude, mut longitude) = (-60.0f64, 179.0);
            scene.send(0.0, latitude, longitude);
            for index in 1..20_000 {
                (latitude, longitude) = (latitude + step.0, longitude + step.1 / latitude.to_radians().cos().max(0.05));
                if latitude.abs() > 89.0 {
                    break;
                }
                let place = (latitude, (longitude + 180.0).rem_euclid(360.0) - 180.0);
                let verdict = scene.send(f64::from(index) * 4.0, place.0, place.1);
                // Only the first pair may lie across a line where the number of cells changes.
                assert!(verdict == Verdict::Accepted || index < 4, "{index}: {verdict:?} at {place:?}");
                if verdict == Verdict::Accepted {
                    scene.assert_at(place.0, place.1);
                }
            }
        }
    }
}
