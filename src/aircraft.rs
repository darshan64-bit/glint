// SPDX-FileCopyrightText: 2026 darshan64-bit
// SPDX-License-Identifier: MIT

//! The aircraft on the air, and what is known about each of them.
//!
//! [`Tracker::receive`] gets every possible frame. It decides whether to believe it, whom it is from, and takes in
//! what it says. Three rules keep mistakes out:
//!
//! * An aircraft exists once a frame without any error has proved its address, see [`crate::identity`].
//! * Airlines get their addresses in a row, so that aircraft on the air at the same time often differ in one or two
//!   bits. If these bits of a frame are damaged, it seems to come from the wrong one. So if a frame could be from
//!   a similar address as well, its content has to decide.
//! * Everything that jumps, like an altitude or a place, has to be heard again before it is believed.

use crate::cpr::{Encoded, Place};
use crate::crc::{self, Parity};
use crate::dsp::{Evidence, Frame, CLOCK_RATE};
use crate::identity::{Addresses, Standing, Table};
use crate::magnetic;
use crate::modes::{self, Callsign, Heading, Position, Register, Report, Source};
use crate::output::Decoded;
use crate::position::{Fix, Locator, Observation, Station, Verdict};
use std::collections::hash_map::Entry;

const SECOND: u64 = CLOCK_RATE as u64;

#[derive(Clone, Copy, Debug)]
struct Known<T> {
    value: T,
    tick: u64,
    source: Source,
    rank: u8,
}

/// Something that an aircraft has told, and when.
#[derive(Clone, Copy, Debug)]
pub struct Value<T>(Option<Known<T>>);

impl<T> Default for Value<T> {
    fn default() -> Self {
        Self(None)
    }
}

impl<T: Copy> Value<T> {
    /// After a minute the aircraft may have changed it without this receiver hearing about it.
    const VALID: u64 = 60 * SECOND;
    /// So long a value from a worse source does not replace one from a better source.
    const HOLD: u64 = 30 * SECOND;

    fn known(&self, now: u64) -> Option<&Known<T>> {
        self.0.as_ref().filter(|known| now.saturating_sub(known.tick) <= Self::VALID)
    }

    /// The value, if it is less than a minute old.
    pub fn get(&self, now: u64) -> Option<T> {
        self.known(now).map(|known| known.value)
    }

    /// The value, however old it is.
    pub fn last(&self) -> Option<T> {
        self.0.map(|known| known.value)
    }

    /// Where the value comes from, if it is less than a minute old.
    pub fn source(&self, now: u64) -> Option<Source> {
        self.known(now).map(|known| known.source)
    }

    /// The value if it is not older than so many seconds.
    fn within(&self, now: u64, seconds: u64) -> Option<T> {
        self.0.filter(|known| now.saturating_sub(known.tick) <= seconds * SECOND).map(|known| known.value)
    }

    fn take(&mut self, value: Option<T>, tick: u64, source: Source, rank: u8) {
        let Some(value) = value else { return };
        if self.0.is_some_and(|known| known.rank < rank && tick.saturating_sub(known.tick) < Self::HOLD) {
            return;
        }
        self.0 = Some(Known { value, tick, source, rank });
    }
}

/// How good values from a source are. Lower is better.
fn rank(source: Source) -> u8 {
    match source {
        Source::Adsb | Source::AdsbOther => 0,
        Source::Rebroadcast => 1,
        Source::Radar | Source::RadarTrack | Source::Replies => 2,
        Source::Multilateration => 3,
        Source::Other => 4,
    }
}

/// The difference between two directions in degrees, at most 180.
fn apart(a: f32, b: f32) -> f32 {
    let turn = (a - b).rem_euclid(360.0);
    turn.min(360.0 - turn)
}

/// The Mach number that belongs to this indicated airspeed in knots at this altitude in feet, in still and dry
/// standard air.
fn mach(indicated: f32, altitude: i32) -> f32 {
    let feet = altitude as f32;
    let pressure = if feet < 36_089.0 { (1.0 - 6.875_6e-6 * feet).powf(5.2559) } else { 0.22336 * ((36_089.0 - feet) / 20_806.0).exp() };
    let impact = (1.0 + 0.2 * (indicated / 661.47).powi(2)).powf(3.5) - 1.0;
    (5.0 * ((impact / pressure + 1.0).powf(2.0 / 7.0) - 1.0)).sqrt()
}

/// One aircraft, or something else with an address of its own: a vehicle, a balloon, a target of a radar.
#[derive(Clone, Debug)]
pub struct Aircraft {
    /// The address, 24 bits.
    pub address: u32,
    /// Whether this is an address of ICAO, and not one that a ground station has made up.
    pub icao: bool,
    /// Messages received from it.
    pub messages: u64,
    /// When the last one was received.
    pub seen: u64,
    /// The last signals as fractions of the power that fills the converter.
    signals: [f32; 8],
    /// How many signals there were. Messages from other programs may have none.
    measured: u64,
    /// When something was heard from each [`Source`].
    heard: [Option<u64>; 8],
    /// See [`Report`] for the meaning of all these values.
    pub altitude: Value<i32>,
    /// See [`Report::height`].
    pub height: Value<i32>,
    /// See [`Report::height_above_altitude`].
    pub height_above_altitude: Value<i32>,
    /// See [`Report::ground`].
    pub ground: Value<bool>,
    /// See [`Report::squawk`].
    pub squawk: Value<u16>,
    /// See [`Report::callsign`].
    pub callsign: Value<Callsign>,
    /// See [`Report::category`].
    pub category: Value<u8>,
    /// See [`Report::emergency`].
    pub emergency: Value<u8>,
    /// See [`Report::alert`].
    pub alert: Value<bool>,
    /// See [`Report::ident`].
    pub ident: Value<bool>,
    /// See [`Report::ground_speed`].
    pub ground_speed: Value<f32>,
    /// See [`Report::track`].
    pub track: Value<f32>,
    /// See [`Report::track_rate`].
    pub track_rate: Value<f32>,
    /// The heading from true north.
    pub true_heading: Value<f32>,
    /// The heading from magnetic north.
    pub magnetic_heading: Value<f32>,
    /// See [`Report::indicated`].
    pub indicated: Value<u16>,
    /// See [`Report::true_airspeed`].
    pub true_airspeed: Value<u16>,
    /// See [`Report::mach`].
    pub mach: Value<f32>,
    /// See [`Report::roll`].
    pub roll: Value<f32>,
    /// See [`Report::pressure_rate`].
    pub pressure_rate: Value<i32>,
    /// See [`Report::height_rate`].
    pub height_rate: Value<i32>,
    /// See [`Report::selected_altitude`].
    pub selected_altitude: Value<i32>,
    /// See [`Report::planned_altitude`].
    pub planned_altitude: Value<i32>,
    /// See [`Report::selected_heading`].
    pub selected_heading: Value<f32>,
    /// See [`Report::pressure`].
    pub pressure: Value<f32>,
    /// See [`Report::modes`].
    pub modes: Value<u8>,
    /// See [`modes::Quality::version`].
    pub version: Value<u8>,
    /// See [`modes::Quality::supplement_a`].
    pub supplement_a: Value<bool>,
    /// See [`modes::Quality::supplement_c`].
    pub supplement_c: Value<bool>,
    /// See [`modes::Quality::nac_p`].
    pub nac_p: Value<u8>,
    /// See [`modes::Quality::nac_v`].
    pub nac_v: Value<u8>,
    /// See [`modes::Quality::sil`].
    pub sil: Value<u8>,
    /// See [`modes::Quality::sil_per_sample`].
    pub sil_per_sample: Value<bool>,
    /// See [`modes::Quality::gva`].
    pub gva: Value<u8>,
    /// See [`modes::Quality::sda`].
    pub sda: Value<u8>,
    /// See [`modes::Quality::nic_baro`].
    pub nic_baro: Value<u8>,
    magnetic: Value<bool>,
    /// The wind in knots, and where it comes from in degrees. Worked out from speeds and directions.
    pub wind: Value<(f32, f32)>,
    /// The temperature of the air in degrees Celsius. Worked out from airspeed and Mach number.
    pub temperature: Value<f32>,
    /// The direction between the last places, for aircraft that do not tell their track.
    pub way: Value<f32>,
    /// Where the last `way` ended.
    way_from: Option<Fix>,
    locator: Locator,
    /// Where the last place comes from.
    pub place_source: Source,
    /// Where the last encoded position came from.
    position_source: Source,
    /// An altitude and a squawk that contradict the last ones, and when they were received.
    other_altitude: Option<(i32, u64)>,
    other_squawk: Option<(u16, u64)>,
}

impl Aircraft {
    fn new(address: u32, icao: bool, source: Source) -> Self {
        Self {
            address,
            icao,
            messages: 0,
            seen: 0,
            signals: [0.0; 8],
            measured: 0,
            heard: [None; 8],
            altitude: Value::default(),
            height: Value::default(),
            height_above_altitude: Value::default(),
            ground: Value::default(),
            squawk: Value::default(),
            callsign: Value::default(),
            category: Value::default(),
            emergency: Value::default(),
            alert: Value::default(),
            ident: Value::default(),
            ground_speed: Value::default(),
            track: Value::default(),
            track_rate: Value::default(),
            true_heading: Value::default(),
            magnetic_heading: Value::default(),
            indicated: Value::default(),
            true_airspeed: Value::default(),
            mach: Value::default(),
            roll: Value::default(),
            pressure_rate: Value::default(),
            height_rate: Value::default(),
            selected_altitude: Value::default(),
            planned_altitude: Value::default(),
            selected_heading: Value::default(),
            pressure: Value::default(),
            modes: Value::default(),
            version: Value::default(),
            supplement_a: Value::default(),
            supplement_c: Value::default(),
            nac_p: Value::default(),
            nac_v: Value::default(),
            sil: Value::default(),
            sil_per_sample: Value::default(),
            gva: Value::default(),
            sda: Value::default(),
            nic_baro: Value::default(),
            magnetic: Value::default(),
            wind: Value::default(),
            temperature: Value::default(),
            way: Value::default(),
            way_from: None,
            locator: Locator::default(),
            place_source: source,
            position_source: source,
            other_altitude: None,
            other_squawk: None,
        }
    }

    /// The last place that has passed all tests, however old.
    pub fn fix(&self) -> Option<Fix> {
        self.locator.fix()
    }

    /// How many positions have failed the tests since the last one that passed.
    pub fn refused_positions(&self) -> u32 {
        self.locator.refused()
    }

    /// The mean of the last signals, as a fraction of the power that fills the converter.
    pub fn signal(&self) -> f32 {
        let count = self.measured.clamp(1, 8) as usize;
        self.signals[..count].iter().sum::<f32>() / count as f32
    }

    /// The best way in which the aircraft was heard within the last minute. If its place is known, that is the
    /// one the place comes from.
    pub fn source(&self, now: u64) -> Source {
        if self.fix().is_some_and(|fix| now.saturating_sub(fix.tick) <= Value::<Fix>::VALID) {
            return self.place_source;
        }
        const ALL: [Source; 8] = [Source::Adsb, Source::AdsbOther, Source::Rebroadcast, Source::Radar, Source::RadarTrack, Source::Multilateration, Source::Other, Source::Replies];
        let recently = |source: &&Source| self.heard[**source as usize].is_some_and(|tick| now.saturating_sub(tick) <= Value::<Fix>::VALID);
        ALL.iter().find(recently).copied().unwrap_or(self.position_source)
    }

    /// Whether two altitudes can belong to the same aircraft so many ticks apart. It climbs or sinks by 9,000 feet
    /// per minute at most, hardly ever more.
    fn same_level(a: i32, b: i32, ticks: u64) -> bool {
        f64::from((a - b).abs()) <= 250.0 + 150.0 * ticks as f64 / SECOND as f64
    }

    /// Whether what a frame says fits to what is known about this aircraft. `None` if there is nothing to compare.
    fn agrees(&self, report: &Report, tick: u64) -> Option<bool> {
        let altitude = report.altitude.zip(self.altitude.known(tick)).map(|(new, known)| Self::same_level(new, known.value, tick.abs_diff(known.tick)));
        let squawk = report.squawk.zip(self.squawk.last()).map(|(new, known)| new == known);
        let callsign = report.callsign.zip(self.callsign.last()).map(|(new, known)| new == known);
        [altitude, squawk, callsign].into_iter().flatten().reduce(|a, b| a && b)
    }

    /// Takes in everything that a frame says, except for the position.
    fn update(&mut self, report: &Report, tick: u64, source: Source, rank: u8) {
        macro_rules! take {
            ($from:expr, $($name:ident)*) => { $(self.$name.take($from.$name, tick, source, rank);)* };
        }
        take!(report, height height_above_altitude callsign category emergency alert ident ground_speed track track_rate indicated true_airspeed);
        take!(report, mach roll pressure_rate height_rate selected_altitude planned_altitude selected_heading pressure modes);
        take!(report.quality, version supplement_a supplement_c nac_p nac_v sil sil_per_sample gva sda nic_baro magnetic);
        // A position in one of the two formats tells for sure whether the aircraft is on the ground.
        let certain = report.position.is_some();
        self.ground.take(report.ground, tick, source, if certain { rank } else { rank.max(1) });
        match report.heading {
            Some(Heading::Magnetic(degrees)) => self.magnetic_heading.take(Some(degrees), tick, source, rank),
            Some(Heading::True(degrees)) => self.true_heading.take(Some(degrees), tick, source, rank),
            // Most aircraft mean magnetic north, unless they say otherwise.
            Some(Heading::Unclear(degrees)) if self.magnetic.last() == Some(false) && self.version.last().is_some_and(|version| version > 0) => {
                self.true_heading.take(Some(degrees), tick, source, rank);
            }
            Some(Heading::Unclear(degrees)) => self.magnetic_heading.take(Some(degrees), tick, source, rank),
            None => {}
        }
        // The altitude and the squawk are the same in all formats that the aircraft itself sends.
        let rank = if source == Source::Replies { 0 } else { rank };
        if let Some(new) = report.altitude {
            let jumps = self.altitude.known(tick).is_some_and(|known| !Self::same_level(new, known.value, tick.saturating_sub(known.tick)));
            let confirmed = self.other_altitude.is_some_and(|(other, when)| Self::same_level(new, other, tick.saturating_sub(when)) && tick.saturating_sub(when) < 60 * SECOND);
            if !jumps || confirmed {
                self.other_altitude = None;
                self.altitude.take(Some(new), tick, source, rank);
            } else {
                self.other_altitude = Some((new, tick));
            }
        }
        if let Some(new) = report.squawk {
            // Nobody shall be alarmed by a mistake.
            let doubtful = self.squawk.last().map_or(matches!(new, 0x7500 | 0x7600 | 0x7700), |known| known != new);
            let confirmed = self.other_squawk.is_some_and(|(other, when)| other == new && tick.saturating_sub(when) < 60 * SECOND);
            if !doubtful || confirmed {
                self.other_squawk = None;
                self.squawk.take(Some(new), tick, source, rank);
            } else {
                self.other_squawk = Some((new, tick));
            }
        }
    }

    /// Takes in a position. `None` if a better source has told one lately.
    fn locate(&mut self, report: &Report, tick: u64, source: Source, clean: bool, station: &Station) -> Option<Verdict> {
        let position = report.position?;
        let recent = self.fix().is_some_and(|fix| tick.saturating_sub(fix.tick) < Value::<Fix>::HOLD);
        if recent && rank(self.place_source) < rank(source) {
            return None;
        }
        if source != self.position_source {
            // Even and odd ones only belong together if they come from the same source.
            self.locator.forget_messages();
            self.position_source = source;
        }
        let calculated = matches!(source, Source::Multilateration | Source::Other);
        let margin = if calculated || matches!(source, Source::Radar | Source::RadarTrack) { 5000.0 } else { 1000.0 };
        let speed = report.ground_speed.or(self.ground_speed.get(tick));
        let verdict = self.locator.observe(Observation { tick, position, clean, margin, speed, calculated }, station);
        if verdict == Verdict::Accepted {
            self.place_source = source;
            self.follow(position.surface, tick, source);
        }
        Some(verdict)
    }

    /// Works out the direction from the last places. They must be far enough apart to make it exact.
    fn follow(&mut self, surface: bool, tick: u64, source: Source) {
        let (Some(fix), apart) = (self.fix(), if surface { 40.0 } else { 800.0 }) else { return };
        match self.way_from.filter(|from| tick.saturating_sub(from.tick) <= 60 * SECOND) {
            Some(from) if from.place.distance(fix.place) >= apart => {
                self.way.take(Some(from.place.direction(fix.place) as f32), tick, source, 0);
                self.way_from = Some(fix);
            }
            Some(_) => {}
            None => self.way_from = Some(fix),
        }
    }

    /// What a reply contains besides altitude or squawk. The reply does not tell which register of the aircraft it
    /// is. So all of them are tried, and it only counts if exactly one makes sense.
    fn register(&self, content: &[u8], tick: u64) -> Option<(Register, Report)> {
        let mut possible = Register::ALL.into_iter().filter_map(|register| {
            let report = register.read(content)?;
            let sensible = match self.fits(register, &report, tick) {
                Some(fits) => fits,
                // Without anything to compare, only a complete register is convincing.
                None => match register {
                    Register::Callsign => true,
                    Register::Selection => report.selected_altitude.is_some() && report.pressure.is_some(),
                    Register::Track => report.roll.is_some() && report.track.is_some() && report.ground_speed.is_some() && report.track_rate.is_some() && report.true_airspeed.is_some(),
                    Register::Heading => report.heading.is_some() && report.indicated.is_some() && report.mach.is_some() && report.pressure_rate.is_some() && report.height_rate.is_some(),
                },
            };
            sensible.then_some((register, report))
        });
        let first = possible.next()?;
        possible.next().is_none().then_some(first)
    }

    /// Whether a register fits to what is known otherwise. `None` if there is nothing to compare.
    fn fits(&self, register: Register, report: &Report, tick: u64) -> Option<bool> {
        let near = |a: Option<f32>, b: Option<f32>, most: f32| a.zip(b).map(|(a, b)| (a - b).abs() <= most);
        let track = self.track.within(tick, 20);
        let checks = match register {
            Register::Callsign => [None; 3],
            Register::Selection => {
                // Altitudes are selected in steps of 100 feet, and sent in steps of 16.
                let round = |feet: Option<i32>| feet.map(|feet| (feet + 16) % 100 <= 32);
                [round(report.selected_altitude).filter(|round| !round), round(report.planned_altitude).filter(|round| !round), None]
            }
            Register::Track => [
                near(report.ground_speed, self.ground_speed.within(tick, 20), 50.0),
                report.track.zip(track).map(|(new, known)| apart(new, known) <= 40.0),
                None,
            ],
            Register::Heading => {
                let heading = match report.heading {
                    Some(Heading::Magnetic(degrees)) => Some(degrees),
                    _ => None,
                };
                let expected = report.indicated.zip(self.altitude.get(tick)).map(|(speed, altitude)| mach(f32::from(speed), altitude));
                [heading.zip(track).map(|(new, known)| apart(new, known) <= 70.0), near(report.mach, expected, 0.06), None]
            }
        };
        checks.into_iter().flatten().reduce(|a, b| a && b)
    }

    /// Works out what follows from several values: the heading from true north, the wind and the temperature.
    /// `year` counts with its fraction, because the magnetic poles wander.
    pub fn derive(&mut self, now: u64, year: f64) {
        let fresh = 10;
        if let (Some(heading), Some(fix), None) = (self.magnetic_heading.within(now, fresh), self.fix(), self.true_heading.0.filter(|known| known.rank < 9 && now.saturating_sub(known.tick) <= Value::<f32>::VALID)) {
            let height = f64::from(self.altitude.last().unwrap_or(0)) * 0.3048;
            let degrees = f64::from(heading) + magnetic::declination(fix.place, height, year);
            self.true_heading = Value(Some(Known { value: degrees.rem_euclid(360.0) as f32, tick: now, source: Source::Replies, rank: 9 }));
        }
        let speeds = self.ground_speed.within(now, fresh).zip(self.true_airspeed.within(now, fresh));
        let directions = self.track.within(now, fresh).zip(self.true_heading.within(now, fresh));
        // In a turn the values change too fast to belong together.
        let straight = self.roll.within(now, fresh).is_none_or(|roll| roll.abs() < 5.0) && self.track_rate.within(now, fresh).is_none_or(|rate| rate.abs() < 0.4);
        if let (Some((ground, air)), Some((track, heading)), true) = (speeds, directions, straight) {
            let vector = |length: f32, degrees: f32| (length * degrees.to_radians().sin(), length * degrees.to_radians().cos());
            let (over_ground, through_air) = (vector(ground, track), vector(f32::from(air), heading));
            // Wind is named after where it comes from.
            let (east, north) = (through_air.0 - over_ground.0, through_air.1 - over_ground.1);
            let strength = east.hypot(north);
            if air > 80 && strength < 250.0 {
                self.wind.take(Some((strength, east.atan2(north).to_degrees().rem_euclid(360.0))), now, Source::Replies, 0);
            }
        }
        if let (Some(speed), Some(mach)) = (self.true_airspeed.within(now, fresh), self.mach.within(now, fresh)) {
            // Both are rounded. For slow aircraft that makes too much of a difference.
            if mach >= 0.4 {
                let kelvin = (f32::from(speed) / mach / 38.967_85).powi(2);
                self.temperature.take(Some(kelvin - 273.15).filter(|celsius| (-100.0..60.0).contains(celsius)), now, Source::Replies, 0);
            }
        }
    }
}

/// What has happened since the last time somebody asked, for statistics.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Counts {
    /// Messages that were believed, without results of multilateration.
    pub messages: u64,
    /// Results of multilateration.
    pub multilateration: u64,
    /// Frames that were not believed because they are rather from an aircraft with a similar address.
    pub mistaken: u64,
    /// Encoded positions, from the air and from the ground.
    pub airborne: u64,
    /// See `airborne`.
    pub surface: u64,
    /// Places that were accepted, for each [`Source`].
    pub places: [u64; 8],
    /// How many of those had an even and an odd message close together.
    pub paired: u64,
    /// Positions that are not places yet.
    pub open: u64,
    /// Places that the aircraft cannot have reached.
    pub too_fast: u64,
    /// Places that the receiver cannot hear.
    pub too_far: u64,
    /// New aircraft, and how many of them were gone after a single message.
    pub aircraft: u64,
    /// See `aircraft`.
    pub single: u64,
    /// The greatest distance of an aircraft in metres.
    pub farthest: f64,
}

impl Counts {
    /// Adds what has happened in another span of time.
    pub fn add(&mut self, other: &Self) {
        macro_rules! add {
            ($($name:ident)*) => { $(self.$name += other.$name;)* };
        }
        add!(messages multilateration mistaken airborne surface paired open too_fast too_far aircraft single);
        for (count, other) in self.places.iter_mut().zip(other.places) {
            *count += other;
        }
        self.farthest = self.farthest.max(other.farthest);
    }
}

/// A message that was believed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Message {
    /// Whom it is from, or whom it is about.
    pub address: u32,
    /// Whether this is an address of ICAO.
    pub icao: bool,
    /// What it says.
    pub report: Report,
    /// The place that its position led to, if it was accepted.
    pub place: Option<Place>,
}

/// Follows all aircraft.
#[derive(Debug, Default)]
pub struct Tracker {
    addresses: Addresses,
    aircraft: Table<Aircraft>,
    station: Station,
    /// What has happened. Whoever wants to know what happens from now on replaces it.
    pub counts: Counts,
}

impl Tracker {
    /// Aircraft are forgotten so long after their last message.
    const MEMORY: u64 = 300 * SECOND;
    /// More than any receiver hears at once. Keeps the memory limited.
    const MOST: usize = 4096;
    /// Marks addresses that are not of ICAO.
    const MADE_UP: u32 = 1 << 24;
    /// Whether to believe a frame with its address in the parity, if it could be from a similar address as well.
    /// The limits are for [`Frame::doubt_against`]: if the content speaks for the other one, if it does not decide,
    /// and if nobody knows. Found by letting aircraft with addresses in a row send in all kinds of noise.
    const DOUBTS: [f32; 3] = [100.0, 15.0, 4.0];

    /// No aircraft yet.
    pub fn new(station: Station) -> Self {
        Self { station, ..Self::default() }
    }

    /// What the receiver knows about itself.
    pub fn station(&self) -> &Station {
        &self.station
    }

    /// Which addresses are real.
    pub fn addresses(&self) -> &Addresses {
        &self.addresses
    }

    /// The aircraft with at least two messages, one of them within the last minute. Noise can look like a single
    /// message of an aircraft that does not exist, but not like two.
    pub fn aircraft(&self, now: u64) -> impl Iterator<Item = &Aircraft> {
        self.aircraft.values().filter(move |aircraft| aircraft.messages > 1 && now.saturating_sub(aircraft.seen) <= 60 * SECOND)
    }

    /// One aircraft.
    pub fn find(&self, address: u32, icao: bool) -> Option<&Aircraft> {
        self.aircraft.get(&Self::key(address, icao))
    }

    fn key(address: u32, icao: bool) -> u32 {
        address | if icao { 0 } else { Self::MADE_UP }
    }

    /// Decides whether to believe a frame from the antenna. If so, takes in what it says.
    pub fn receive(&mut self, frame: &Frame) -> Option<Message> {
        if !self.addresses.judge(frame) {
            return None;
        }
        let report = Report::read(frame.bytes());
        if frame.has_address_in_parity() && self.is_mistaken(frame, &report) {
            self.counts.mistaken += 1;
            return None;
        }
        self.counts.messages += 1;
        Some(self.take_in(frame.bytes(), frame.address(), report, frame.tick, frame.evidence == Evidence::Clean, Some(frame.signal)))
    }

    /// The same for a message that comes from another receiver or program over the network. `signal` is 0 if it is
    /// not known.
    pub fn receive_remote(&mut self, bytes: &[u8], signal: f32, now: u64) -> Option<Message> {
        let address = match crc::check(bytes) {
            Parity::Whole => crc::announced_address(bytes),
            // Without the signal, there is no way to tell how sure these are.
            Parity::Interrogator(_) => Some(crc::announced_address(bytes)).filter(|&address| self.addresses.standing(address, now) >= Standing::Heard)?,
            Parity::Address(address) => Some(address).filter(|&address| self.addresses.standing(address, now) >= Standing::Heard)?,
            _ => return None,
        };
        if crc::check(bytes) == Parity::Whole && matches!(crc::format(bytes), 11 | 17) {
            self.addresses.prove(address, now);
        }
        self.counts.messages += 1;
        Some(self.take_in(bytes, address, Report::read(bytes), now, true, Some(signal).filter(|signal| *signal > 0.0)))
    }

    /// Takes in a result of multilateration: a place that other computers have worked out from the times at which
    /// several receivers heard the aircraft. It comes in the form of a frame of format 18. Returns what was believed.
    pub fn receive_multilateration(&mut self, bytes: &[u8], now: u64) -> Option<Message> {
        if bytes.len() != 14 || crc::format(bytes) != 18 || crc::check(bytes) != Parity::Whole {
            return None;
        }
        let icao = modes::source_of_df18(bytes).is_none_or(|(_, icao)| icao);
        self.take_in_multilateration(crc::announced_address(bytes), icao, Report::read(bytes), now)
    }

    /// Takes in what another program says about an aircraft in decoded values. Nobody knows how sure they are, so they
    /// only count as long as nothing better is known, and a place needs a second one that agrees with it. Returns what
    /// was believed.
    pub fn receive_decoded(&mut self, decoded: &Decoded, now: u64) -> Option<Message> {
        let Decoded { address, icao, report, place, multilateration } = *decoded;
        // All places have to pass the same tests, in the form in which aircraft send them: as an even and an odd one.
        // That moves them by a few metres at most.
        let halves = place.map(|place| [false, true].map(|odd| Position { encoded: Encoded::new(place, odd, false), surface: false, type_code: 0, supplement_b: false }));
        if multilateration {
            let first = Report { position: halves.map(|[even, _]| even), ..report };
            let believed = self.take_in_multilateration(address, icao, first, now);
            return match halves {
                Some([_, odd]) => self.take_in_multilateration(address, icao, Report { position: Some(odd), ..report }, now).or(believed),
                None => believed,
            };
        }
        let source = Source::Other;
        let aircraft = Self::find_or_add(&mut self.aircraft, &mut self.counts, address, icao, source)?;
        aircraft.messages += 1;
        aircraft.seen = aircraft.seen.max(now);
        aircraft.heard[source as usize] = Some(now);
        aircraft.update(&report, now, source, rank(source));
        self.counts.messages += 1;
        let mut message = Message { address, icao, report, place: None };
        for position in halves.into_iter().flatten() {
            match aircraft.locate(&Report { position: Some(position), ..report }, now, source, true, &self.station) {
                Some(Verdict::Accepted) => message.place = aircraft.fix().map(|fix| fix.place),
                // Both halves are the same place, so it only counts once.
                Some(Verdict::TooFast) if position.encoded.odd => self.counts.too_fast += 1,
                Some(Verdict::TooFar) if position.encoded.odd => self.counts.too_far += 1,
                _ => {}
            }
        }
        self.counts.places[source as usize] += u64::from(message.place.is_some());
        Some(message)
    }

    fn take_in_multilateration(&mut self, address: u32, icao: bool, report: Report, now: u64) -> Option<Message> {
        // Only aircraft that this receiver hears itself. The results come a little late.
        let aircraft = self.aircraft.get_mut(&Self::key(address, icao))?;
        self.counts.multilateration += 1;
        let source = Source::Multilateration;
        let verdict = aircraft.locate(&report, now, source, true, &self.station);
        // As long as the place is not confirmed, nothing else that was worked out with it can be believed. That also
        // holds for the speed that follows a refused place.
        let placed = aircraft.refused_positions() == 0 && aircraft.fix().is_some_and(|fix| now.saturating_sub(fix.tick) <= Value::<Fix>::VALID);
        if verdict.map_or(placed, |verdict| verdict == Verdict::Accepted) {
            aircraft.heard[source as usize] = Some(now);
            aircraft.update(&report, now, source, rank(source));
            self.counts.places[source as usize] += u64::from(verdict.is_some());
            let place = verdict.and(aircraft.fix()).map(|fix| fix.place);
            return Some(Message { address, icao, report, place });
        }
        None
    }

    /// The aircraft with this address, a new one if necessary. `None` if there are too many.
    fn find_or_add<'a>(all: &'a mut Table<Aircraft>, counts: &mut Counts, address: u32, icao: bool, source: Source) -> Option<&'a mut Aircraft> {
        let full = all.len() >= Self::MOST;
        match all.entry(Self::key(address, icao)) {
            Entry::Occupied(entry) => Some(entry.into_mut()),
            Entry::Vacant(_) if full => None,
            Entry::Vacant(entry) => {
                counts.aircraft += 1;
                Some(entry.insert(Aircraft::new(address, icao, source)))
            }
        }
    }

    /// Whether a frame that seems to come from one aircraft is more likely from another one with a similar address.
    fn is_mistaken(&self, frame: &Frame, report: &Report) -> bool {
        let agrees = |address| self.find(address, true).and_then(|aircraft| aircraft.agrees(report, frame.tick));
        let own = agrees(frame.address());
        if own == Some(true) {
            return false;
        }
        // Without a single wrong bit, an aircraft may surprise. But a repair that leads to a contradiction is wrong.
        if own == Some(false) && matches!(frame.evidence, Evidence::Repaired(_)) {
            return true;
        }
        let [other_fits, undecided, unknown] = Self::DOUBTS;
        self.addresses.any_similar(frame.address(), frame.tick, |address| {
            let most = match (own, agrees(address)) {
                (Some(false), Some(true)) => other_fits,
                (None, Some(true)) | (Some(false), None) => undecided,
                (None, None) => unknown,
                (_, Some(false)) | (Some(true), _) => return false,
            };
            frame.doubt_against(address) < most
        })
    }

    fn take_in(&mut self, bytes: &[u8], address: u32, report: Report, tick: u64, clean: bool, signal: Option<f32>) -> Message {
        let (source, icao) = match crc::format(bytes) {
            17 => (Source::Adsb, true),
            // Some messages of ground stations are not about one aircraft.
            18 => match modes::source_of_df18(bytes) {
                Some(found) => found,
                None => return Message { address, icao: false, report, place: None },
            },
            _ => (Source::Replies, true),
        };
        let mut message = Message { address, icao, report, place: None };
        let Some(aircraft) = Self::find_or_add(&mut self.aircraft, &mut self.counts, address, icao, source) else { return message };
        if let Some(signal) = signal {
            aircraft.signals[(aircraft.measured % 8) as usize] = signal;
            aircraft.measured += 1;
        }
        aircraft.messages += 1;
        aircraft.seen = aircraft.seen.max(tick);
        aircraft.heard[source as usize] = Some(tick);
        aircraft.update(&report, tick, source, rank(source));
        if matches!(crc::format(bytes), 20 | 21) {
            if let Some((register, more)) = aircraft.register(&bytes[4..11], tick) {
                aircraft.update(&more, tick, source, if register == Register::Callsign { 0 } else { rank(source) });
            }
        }
        if let Some(position) = report.position {
            *if position.surface { &mut self.counts.surface } else { &mut self.counts.airborne } += 1;
            match aircraft.locate(&report, tick, source, clean, &self.station) {
                Some(Verdict::Accepted) => {
                    self.counts.places[source as usize] += 1;
                    self.counts.paired += u64::from(aircraft.locator.paired());
                    message.place = aircraft.fix().map(|fix| fix.place);
                    if let (Some(station), Some(place)) = (self.station.place, message.place) {
                        self.counts.farthest = self.counts.farthest.max(station.distance(place));
                    }
                }
                Some(Verdict::Open) => self.counts.open += 1,
                Some(Verdict::TooFast) => self.counts.too_fast += 1,
                Some(Verdict::TooFar) => self.counts.too_far += 1,
                None => {}
            }
        }
        message
    }

    /// To be called about once a second: works out derived values and forgets aircraft that are gone.
    pub fn refresh(&mut self, now: u64, year: f64) {
        let counts = &mut self.counts;
        self.aircraft.retain(|_, aircraft| {
            let gone = now.saturating_sub(aircraft.seen) > Self::MEMORY;
            counts.single += u64::from(gone && aircraft.messages == 1);
            !gone
        });
        self.aircraft.values_mut().filter(|aircraft| now.saturating_sub(aircraft.seen) <= 60 * SECOND).for_each(|aircraft| aircraft.derive(now, year));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth::frames;

    const A: u32 = 0x40_1230;
    /// Differs from A in the last bit only.
    const B: u32 = 0x40_1231;
    const LONDON: Place = Place { latitude: 51.5, longitude: 0.0 };

    struct Scene {
        tracker: Tracker,
        now: f64,
    }

    impl Scene {
        fn new() -> Self {
            Self { tracker: Tracker::new(Station { place: Some(LONDON), ..Station::default() }), now: 1.0 }
        }

        fn tick(&self) -> u64 {
            (self.now * SECOND as f64) as u64
        }

        /// Half a second later, a frame arrives.
        fn hear(&mut self, bytes: &[u8], evidence: Evidence) -> Option<Message> {
            self.now += 0.5;
            self.tracker.receive(&Frame::invented(bytes, self.tick(), evidence))
        }

        fn squitter(&mut self, address: u32, content: u64) -> Option<Message> {
            self.hear(&frames::squitter(17, 5, address, content), Evidence::Clean)
        }

        fn reply(&mut self, bytes: &[u8]) -> Option<Message> {
            self.hear(bytes, Evidence::AddressOnly)
        }

        /// A reply in which some of the last 24 bits are doubtful, those that are set in `mask`.
        fn doubtful(&mut self, bytes: &[u8], mask: u32, doubt: f32) -> Option<Message> {
            self.now += 0.5;
            let doubts = std::array::from_fn(|bit| if mask >> (23 - bit) & 1 == 1 { doubt } else { 60.0 });
            self.tracker.receive(&Frame::doubtful(bytes, self.tick(), doubts))
        }

        /// The same frame, but it had to be repaired.
        fn repaired(&mut self, bytes: &[u8]) -> Option<Message> {
            self.now += 0.5;
            self.tracker.receive(&Frame::invented(bytes, self.tick(), Evidence::Repaired(1)))
        }

        fn fly(&mut self, address: u32, latitude: f64, longitude: f64, feet: i32) {
            for odd in [false, true] {
                self.squitter(address, frames::airborne(Place { latitude, longitude }, feet, odd));
            }
        }

        fn aircraft(&self, address: u32) -> &Aircraft {
            self.tracker.find(address, true).unwrap()
        }
    }

    #[test]
    fn a_flight() {
        let mut scene = Scene::new();
        scene.fly(A, 52.0, 1.0, 38_000);
        scene.squitter(A, frames::callsign("GLT42"));
        let message = scene.squitter(A, frames::velocity(300, 400, 64)).unwrap();
        assert_eq!((message.address, message.icao, message.place, message.report.ground_speed), (A, true, None, Some(500.0)));
        scene.reply(&frames::squawk_reply(A, 0x1234));
        let (aircraft, now) = (scene.aircraft(A), scene.tick());
        assert_eq!((aircraft.altitude.get(now), aircraft.ground.get(now), aircraft.squawk.get(now)), (Some(38_000), Some(false), Some(0x1234)));
        assert_eq!((aircraft.callsign.get(now).unwrap().as_str(), aircraft.category.get(now), aircraft.ground_speed.get(now)), ("GLT42   ", Some(0xA3), Some(500.0)));
        assert!(aircraft.fix().unwrap().place.distance(Place { latitude: 52.0, longitude: 1.0 }) < 10.0);
        assert_eq!((aircraft.messages, aircraft.seen, aircraft.source(now)), (5, now, Source::Adsb));
        assert!((aircraft.signal() - 0.01).abs() < 1e-6);
        let counts = scene.tracker.counts;
        assert_eq!((counts.messages, counts.airborne, counts.places[0], counts.paired, counts.open, counts.aircraft), (5, 2, 1, 1, 1, 1));
        assert!((counts.farthest - LONDON.distance(Place { latitude: 52.0, longitude: 1.0 })).abs() < 10.0);
        // Values are valid for a minute. The callsign is still that of the flight.
        let later = now + 61 * SECOND;
        assert_eq!((aircraft.altitude.get(later), aircraft.callsign.get(later), aircraft.callsign.last().is_some()), (None, None, true));
        assert_eq!((scene.tracker.aircraft(now + 60 * SECOND).count(), scene.tracker.aircraft(later).count()), (1, 0));
    }

    /// The mistake that was found in a recording: a damaged reply of one aircraft looks like a reply of another one
    /// whose address is almost the same.
    #[test]
    fn a_similar_address_is_not_mistaken_for_another() {
        let mut scene = Scene::new();
        scene.fly(A, 52.0, 1.0, 40_000);
        scene.fly(B, 52.5, 1.0, 38_000);
        // The altitude of B, but the last bit makes it a reply of A.
        let damaged = frames::altitude_reply(A, 38_000);
        assert_eq!((scene.doubtful(&damaged, 1, 9.5), scene.tracker.counts.mistaken), (None, 1));
        assert_eq!(scene.aircraft(A).altitude.last(), Some(40_000));
        // The altitude of A is fine, however doubtful the bit is.
        assert!(scene.doubtful(&frames::altitude_reply(A, 40_000), 1, 0.1).is_some());
        // If the altitude speaks for none of them, it is a jump. A single one changes nothing.
        assert!(scene.doubtful(&frames::altitude_reply(A, 20_000), 1, 9.5).is_some());
        assert_eq!(scene.aircraft(A).altitude.last(), Some(40_000));
        // The squawk is not known of any of them. Then the doubt decides.
        assert_eq!(scene.doubtful(&frames::squawk_reply(A, 0x1000), 1, 1.0), None);
        assert!(scene.doubtful(&frames::squawk_reply(A, 0x1000), 1, 9.5).is_some());
        // Now that of A is known. This one is rather from B.
        assert_eq!(scene.doubtful(&frames::squawk_reply(A, 0x2000), 1, 9.5), None);
        // Another address that is not on the air is no alternative.
        assert!(scene.doubtful(&frames::altitude_reply(B, 38_000), 2, 0.1).is_some());
    }

    #[test]
    fn a_repair_must_not_lead_to_a_contradiction() {
        let mut scene = Scene::new();
        scene.fly(A, 52.0, 1.0, 40_000);
        assert!(scene.repaired(&frames::altitude_reply(A, 40_100)).is_some());
        assert_eq!((scene.repaired(&frames::altitude_reply(A, 20_000)), scene.tracker.counts.mistaken), (None, 1));
        // As long as the squawk is not known, there is nothing to contradict.
        assert!(scene.repaired(&frames::squawk_reply(A, 0x1000)).is_some());
        assert_eq!(scene.repaired(&frames::squawk_reply(A, 0x2000)), None);
        // An aircraft that is not known.
        assert_eq!(scene.repaired(&frames::altitude_reply(B, 40_000)), None);
        assert_eq!(scene.aircraft(A).altitude.last(), Some(40_100));
    }

    #[test]
    fn jumps_have_to_be_confirmed() {
        let mut scene = Scene::new();
        scene.fly(A, 52.0, 1.0, 38_000);
        scene.reply(&frames::altitude_reply(A, 5_000));
        assert_eq!(scene.aircraft(A).altitude.last(), Some(38_000));
        scene.reply(&frames::altitude_reply(A, 38_100));
        scene.reply(&frames::altitude_reply(A, 5_000));
        assert_eq!(scene.aircraft(A).altitude.last(), Some(38_100));
        scene.reply(&frames::altitude_reply(A, 5_025));
        assert_eq!(scene.aircraft(A).altitude.last(), Some(5_025));
        // The first squawk counts at once, except for an emergency. A change has to be heard twice.
        scene.reply(&frames::squawk_reply(A, 0x7700));
        assert_eq!(scene.aircraft(A).squawk.last(), None);
        scene.reply(&frames::squawk_reply(A, 0x1234));
        scene.reply(&frames::squawk_reply(A, 0x7700));
        assert_eq!(scene.aircraft(A).squawk.last(), Some(0x1234));
        scene.reply(&frames::squawk_reply(A, 0x7700));
        assert_eq!(scene.aircraft(A).squawk.last(), Some(0x7700));
    }

    #[test]
    fn one_message_is_no_aircraft_yet() {
        let mut scene = Scene::new();
        assert_eq!(scene.reply(&frames::altitude_reply(A, 10_000)), None);
        assert!(scene.hear(&frames::all_call(A), Evidence::Clean).is_some());
        assert_eq!(scene.tracker.aircraft(scene.tick()).count(), 0);
        assert!(scene.reply(&frames::altitude_reply(A, 10_000)).is_some());
        assert_eq!((scene.tracker.aircraft(scene.tick()).count(), scene.aircraft(A).source(scene.tick())), (1, Source::Replies));
        scene.hear(&frames::all_call(0x3C_0000), Evidence::Clean);
        // They are forgotten after five minutes.
        scene.tracker.refresh(scene.tick() + 299 * SECOND, 2026.5);
        assert_eq!(scene.tracker.aircraft.len(), 2);
        scene.tracker.refresh(scene.tick() + 301 * SECOND, 2026.5);
        assert_eq!((scene.tracker.aircraft.len(), scene.tracker.counts.aircraft, scene.tracker.counts.single), (0, 2, 1));
    }

    #[test]
    fn multilateration_fills_the_gaps() {
        let mut scene = Scene::new();
        let result = |latitude: f64, odd| frames::squitter(18, 2, A, frames::airborne(Place { latitude, longitude: 1.0 }, 30_000, odd));
        // Nobody has heard of this aircraft.
        scene.tracker.receive_multilateration(&result(52.0, false), scene.tick());
        assert_eq!(scene.tracker.counts, Counts::default());
        scene.hear(&frames::all_call(A), Evidence::Clean);
        // One result is not enough, neither for the place nor for anything else.
        for seconds in [0.0, 5.0] {
            let aircraft = scene.aircraft(A);
            assert_eq!((aircraft.fix(), aircraft.altitude.last(), aircraft.ground_speed.last(), aircraft.source(scene.tick())), (None, None, None, Source::Replies));
            scene.now += seconds;
            for message in [result(52.0, false), result(52.0, true), frames::squitter(18, 2, A, frames::velocity(300, 0, 0))] {
                scene.tracker.receive_multilateration(&message, scene.tick());
            }
        }
        let aircraft = scene.aircraft(A);
        assert_eq!(aircraft.ground_speed.last(), Some(300.0));
        assert_eq!((aircraft.messages, aircraft.place_source, aircraft.source(scene.tick())), (1, Source::Multilateration, Source::Multilateration));
        assert_eq!((aircraft.altitude.source(scene.tick()), scene.tracker.counts.places[Source::Multilateration as usize]), (Some(Source::Multilateration), 2));
        // A wrong one in between changes nothing.
        scene.now += 5.0;
        for message in [result(53.9, false), result(53.9, true), frames::squitter(18, 2, A, frames::velocity(100, 0, 0))] {
            scene.tracker.receive_multilateration(&message, scene.tick());
        }
        let aircraft = scene.aircraft(A);
        assert_eq!((aircraft.ground_speed.last(), aircraft.refused_positions()), (Some(300.0), 2));
        assert!((aircraft.fix().unwrap().place.latitude - 52.0).abs() < 1e-3);
        // What the aircraft sends itself is better.
        scene.fly(A, 52.01, 1.0, 30_000);
        assert_eq!((scene.aircraft(A).place_source, scene.aircraft(A).altitude.source(scene.tick())), (Source::Adsb, Some(Source::Adsb)));
        scene.now += 29.0;
        scene.tracker.receive_multilateration(&result(52.05, false), scene.tick());
        assert_eq!(scene.aircraft(A).place_source, Source::Adsb);
        scene.now += 2.0;
        scene.tracker.receive_multilateration(&result(52.05, false), scene.tick());
        assert_eq!(scene.aircraft(A).place_source, Source::Multilateration);
        // Nothing else comes in this way.
        let before = scene.tracker.counts;
        for wrong in [frames::squitter(17, 5, A, 0), frames::all_call(A), vec![0; 14], vec![]] {
            scene.tracker.receive_multilateration(&wrong, scene.tick());
        }
        assert_eq!(scene.tracker.counts, before);
    }

    #[test]
    fn decoded_values_from_other_programs() {
        let mut scene = Scene::new();
        let decoded = |latitude: f64, altitude| Decoded {
            address: A,
            icao: true,
            report: Report { altitude: Some(altitude), ground_speed: Some(300.0), ..Report::default() },
            place: Some(Place { latitude, longitude: 1.0 }),
            multilateration: false,
        };
        // A new aircraft. The first place waits for a second one that agrees with it.
        let first = scene.tracker.receive_decoded(&decoded(52.0, 30_000), scene.tick()).unwrap();
        assert_eq!((first.place, scene.aircraft(A).altitude.last()), (None, Some(30_000)));
        scene.now += 5.0;
        let second = scene.tracker.receive_decoded(&decoded(52.01, 30_000), scene.tick()).unwrap();
        let place = Place { latitude: 52.01, longitude: 1.0 };
        assert!(second.place.unwrap().distance(place) < 10.0, "{second:?}");
        let aircraft = scene.aircraft(A);
        assert_eq!((aircraft.messages, aircraft.source(scene.tick()), aircraft.signal()), (2, Source::Other, 0.0));
        assert_eq!(scene.tracker.counts.places[Source::Other as usize], 1);
        // It cannot be somewhere else all at once.
        scene.now += 5.0;
        assert_eq!(scene.tracker.receive_decoded(&decoded(53.9, 30_000), scene.tick()).unwrap().place, None);
        assert_eq!(scene.tracker.counts.too_fast, 1);
        // What comes from the aircraft itself is better.
        scene.fly(A, 52.02, 1.0, 31_000);
        scene.tracker.receive_decoded(&decoded(52.03, 20_000), scene.tick());
        let aircraft = scene.aircraft(A);
        assert_eq!((aircraft.place_source, aircraft.altitude.last()), (Source::Adsb, Some(31_000)));
        // It proves no address, so that noise still cannot become an aircraft.
        let mut scene = Scene::new();
        scene.tracker.receive_decoded(&decoded(52.0, 30_000), scene.tick());
        assert_eq!(scene.tracker.addresses().standing(A, scene.tick()), Standing::Unknown);
        // Results of multilateration are only for aircraft that were heard here.
        let result = Decoded { address: B, multilateration: true, ..decoded(52.0, 30_000) };
        assert_eq!(scene.tracker.receive_decoded(&result, scene.tick()), None);
        scene.hear(&frames::all_call(B), Evidence::Clean);
        assert_eq!(scene.tracker.receive_decoded(&result, scene.tick()), None);
        scene.now += 5.0;
        assert!(scene.tracker.receive_decoded(&result, scene.tick()).unwrap().place.is_some());
        assert_eq!(scene.aircraft(B).place_source, Source::Multilateration);
    }

    #[test]
    fn other_receivers() {
        let mut scene = Scene::new();
        let now = scene.tick();
        assert_eq!(scene.tracker.receive_remote(&frames::altitude_reply(A, 10_000), 0.1, now), None);
        assert!(scene.tracker.receive_remote(&frames::all_call(A), 0.1, now).is_some());
        assert!(scene.tracker.receive_remote(&frames::altitude_reply(A, 10_000), 0.1, now).is_some());
        let mut damaged = frames::all_call(B);
        damaged[3] ^= 1;
        assert_eq!(scene.tracker.receive_remote(&damaged, 0.1, now), None);
        assert_eq!((scene.aircraft(A).altitude.last(), scene.tracker.counts.messages), (Some(10_000), 2));
    }

    #[test]
    fn registers_count_if_they_make_sense() {
        // BDS 5,0: roll 2.1, track 114.258, 438 knots, 0.125 degrees per second, 424 knots through the air.
        // BDS 6,0: heading 42.715, 252 knots, Mach 0.42, sinking 1920 feet per minute.
        let (track, heading) = (0x81_951536_E024D4, 0x8F_39F91A_7E27C4);
        let mut scene = Scene::new();
        scene.hear(&frames::all_call(A), Evidence::Clean);
        scene.reply(&frames::register_reply(A, 8_000, track));
        assert_eq!((scene.aircraft(A).true_airspeed.last(), scene.aircraft(A).ground_speed.last()), (Some(424), Some(438.0)));
        // At 8,000 feet, 252 knots are Mach 0.44, but at 30,000 feet they would be 0.65.
        scene.reply(&frames::register_reply(A, 8_000, heading));
        assert_eq!(scene.aircraft(A).mach.last(), None, "the heading contradicts the track");
        let mut scene = Scene::new();
        scene.hear(&frames::all_call(A), Evidence::Clean);
        scene.reply(&frames::register_reply(A, 30_000, heading));
        assert_eq!(scene.aircraft(A).mach.last(), None, "too slow for this altitude");
        let mut scene = Scene::new();
        scene.squitter(A, frames::velocity(200, 200, 0));
        scene.reply(&frames::register_reply(A, 8_000, heading));
        assert_eq!((scene.aircraft(A).mach.last().map(|mach| (mach * 1000.0).round()), scene.aircraft(A).indicated.last()), (Some(420.0), Some(252)));
        // The speed that the aircraft announces itself contradicts this one.
        scene.reply(&frames::register_reply(A, 8_000, track));
        assert_eq!(scene.aircraft(A).true_airspeed.last(), None);
        // Another callsign than before needs no comparison.
        scene.reply(&frames::register_reply(A, 8_000, 0x20_0000_0000_0000 | frames::callsign("GLT7") & 0xFFFF_FFFF_FFFF));
        assert_eq!(scene.aircraft(A).callsign.last().unwrap().as_str(), "GLT7    ");
    }

    #[test]
    fn wind_and_temperature() {
        let mut scene = Scene::new();
        scene.fly(A, 52.0, 1.0, 35_000);
        scene.squitter(A, frames::velocity(450, 0, 0));
        let now = scene.tick();
        let aircraft = scene.tracker.aircraft.get_mut(&A).unwrap();
        aircraft.true_heading.take(Some(90.0), now, Source::Adsb, 0);
        aircraft.true_airspeed.take(Some(400), now, Source::Adsb, 0);
        aircraft.mach.take(Some(0.7), now, Source::Adsb, 0);
        scene.tracker.refresh(now, 2026.5);
        let aircraft = scene.aircraft(A);
        let (speed, direction) = aircraft.wind.last().unwrap();
        assert!((speed - 50.0).abs() < 0.1 && (direction - 270.0).abs() < 0.1, "{speed} from {direction}");
        // The speed of sound is 571 knots, at 215 kelvin.
        assert!((aircraft.temperature.last().unwrap() + 58.1).abs() < 0.2, "{:?}", aircraft.temperature);
        // A compass points a little to the east of north there: 1.3 degrees.
        let mut scene = Scene::new();
        scene.fly(A, 52.0, 1.0, 35_000);
        let now = scene.tick();
        scene.tracker.aircraft.get_mut(&A).unwrap().magnetic_heading.take(Some(359.5), now, Source::Adsb, 0);
        scene.tracker.refresh(now, 2026.5);
        assert!((scene.aircraft(A).true_heading.last().unwrap() - 0.8).abs() < 0.5, "{:?}", scene.aircraft(A).true_heading);
    }

    #[test]
    fn mach_numbers_of_the_standard_atmosphere() {
        for (indicated, altitude, expected) in [(250.0, 0, 0.378), (250.0, 10_000, 0.452), (264.4, 35_000, 0.780), (280.0, 35_000, 0.821), (250.0, 41_000, 0.840)] {
            assert!((mach(indicated, altitude) - expected).abs() < 0.001, "{} at {altitude}", mach(indicated, altitude));
        }
    }

    /// However many addresses somebody invents, the memory stays limited.
    #[test]
    fn a_flood_of_addresses() {
        let mut scene = Scene::new();
        for address in 1..=10_000 {
            let frame = frames::squitter(18, 0, address, 0);
            scene.tracker.receive(&Frame::invented(&frame, scene.tick(), Evidence::Clean));
        }
        assert_eq!(scene.tracker.aircraft.len(), Tracker::MOST);
        assert!(std::mem::size_of::<Aircraft>() < 1400, "{}", std::mem::size_of::<Aircraft>());
    }
}
