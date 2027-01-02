// SPDX-FileCopyrightText: 2026 darshan64-bit
// SPDX-License-Identifier: MIT

//! What a frame says: height, squawk, callsign, speed, encoded position and more.
//!
//! Everything in here follows from the bits of one frame alone. Whether it fits to the aircraft is decided in
//! [`crate::aircraft`], and places are worked out in [`crate::cpr`].
//!
//! Bits are counted as in the documents of ICAO and RTCA: the first one on the air is bit 1. The 56 bits of
//! ADS-B content (ME) and of the registers in DF 20 and 21 (MB) are counted anew from 1.

use crate::cpr::Encoded;

/// Bits `first` to `last`, counted from 1, as a number.
fn bits(bytes: &[u8], first: usize, last: usize) -> u32 {
    let mut value = 0u64;
    for &byte in &bytes[(first - 1) / 8..=(last - 1) / 8] {
        value = value << 8 | u64::from(byte);
    }
    (value >> (7 - (last - 1) % 8) & ((1 << (last - first + 1)) - 1)) as u32
}

fn flag(bytes: &[u8], bit: usize) -> bool {
    bits(bytes, bit, bit) == 1
}

/// A number whose first bit counts negative, as in two's complement.
fn signed(bytes: &[u8], first: usize, last: usize) -> i32 {
    let width = last - first + 1;
    let value = bits(bytes, first, last) as i32;
    if value >> (width - 1) == 1 { value - (1 << width) } else { value }
}

/// Bits in Gray code, the most important one first, as a number.
fn gray(bits: impl Iterator<Item = bool>) -> i32 {
    let mut last = false;
    bits.fold(0, |value, bit| {
        last ^= bit;
        value << 1 | i32::from(last)
    })
}

/// The four digits of a squawk from its 13 bits, one digit in each half byte: 0x7700 means 7700.
pub fn squawk(code: u32) -> u16 {
    // On the air: C1 A1 C2 A2 C4 A4 - B1 D1 B2 D2 B4 D4
    const WEIGHTS: [u16; 13] = [0x10, 0x1000, 0x20, 0x2000, 0x40, 0x4000, 0, 0x100, 1, 0x200, 2, 0x400, 4];
    WEIGHTS.iter().enumerate().filter(|(place, _)| code >> (12 - place) & 1 == 1).map(|(_, weight)| weight).sum()
}

/// The altitude in feet from its 13 bits, or `None` if the aircraft does not know it.
pub fn altitude(code: u32) -> Option<i32> {
    // Bit 7 announces metres. No aircraft in service does that, so it is a sign of damage.
    if code == 0 || code & 0x40 != 0 {
        return None;
    }
    if code & 0x10 != 0 {
        // Steps of 25 feet. The two bits with a special meaning are left out of the number.
        return Some(((code & 0x1F80) >> 2 | (code & 0x20) >> 1 | code & 0xF) as i32 * 25 - 1000);
    }
    // Steps of 100 feet, coded like the digits of a squawk: in Gray code D2 D4 A1 A2 A4 B1 B2 B4 count
    // 500 feet each, C1 C2 C4 the hundreds in between, every other time backwards.
    let digits = squawk(code);
    let set = |mask: &u16| digits & mask != 0;
    let half_thousands = gray([0x2, 0x4, 0x1000, 0x2000, 0x4000, 0x100, 0x200, 0x400].iter().map(set));
    let hundreds = match gray([0x10, 0x20, 0x40].iter().map(set)) {
        7 => 5,
        value @ 1..=4 => value,
        _ => return None,
    };
    Some(half_thousands * 500 + if half_thousands % 2 == 1 { 6 - hundreds } else { hundreds } * 100 - 1300)
}

/// A callsign, filled up with spaces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Callsign([u8; 8]);

impl Callsign {
    /// From 48 bits that start at `first`. `None` if there is none, or if it has impossible characters.
    fn read(bytes: &[u8], first: usize) -> Option<Self> {
        let mut text = [b' '; 8];
        let mut over = false;
        for (index, letter) in text.iter_mut().enumerate() {
            let code = bits(bytes, first + 6 * index, first + 6 * index + 5) as u8;
            *letter = match code {
                // Some fill up with zeros instead of spaces.
                0 => b' ',
                _ if over => return None,
                1..=26 => b'A' + code - 1,
                32 => b' ',
                48..=57 => code,
                _ => return None,
            };
            over = code == 0;
        }
        (text != [b' '; 8]).then_some(Self(text))
    }

    /// From text. `None` if there is none, or if it has impossible characters.
    pub fn from_text(text: &str) -> Option<Self> {
        let (text, mut all) = (text.trim(), [b' '; 8]);
        all.get_mut(..text.len())?.copy_from_slice(text.as_bytes());
        let possible = |letter: &u8| letter.is_ascii_uppercase() || letter.is_ascii_digit() || *letter == b' ';
        (!text.is_empty() && all.iter().all(possible)).then_some(Self(all))
    }

    /// All eight characters.
    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.0).unwrap_or_default()
    }
}

/// Who is behind an address, and how its position gets here. In the order of preference: if an aircraft is
/// heard in more than one way, the first one counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Source {
    /// The transponder of an aircraft sends its position (DF 17).
    Adsb,
    /// Another sender than a transponder does so (DF 18), for example on a vehicle or a glider.
    AdsbOther,
    /// A ground station repeats what an aircraft has sent on another frequency.
    Rebroadcast,
    /// A ground station tells what its radar sees.
    Radar,
    /// The same, but the radar does not know the address. The number tells which of its tracks it is.
    RadarTrack,
    /// The position was calculated from the times at which several receivers heard the aircraft.
    Multilateration,
    /// Another program has sent decoded values, and nobody knows where it has them from.
    Other,
    /// Only replies to radars and other aircraft, which contain no position.
    Replies,
}

/// An encoded position, as it was sent.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Position {
    /// The place, which needs a second message or a place nearby to be understood.
    pub encoded: Encoded,
    /// Whether it was sent in the format for the ground, whose cells are four times smaller.
    pub surface: bool,
    /// The type code, which tells how exact it is.
    pub type_code: u8,
    /// One more bit for that, NIC supplement B.
    pub supplement_b: bool,
}

/// Which way the nose points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Heading {
    /// From true north.
    True(f32),
    /// From magnetic north.
    Magnetic(f32),
    /// From one of the two. The operational status of the aircraft tells which.
    Unclear(f32),
}

/// What the autopilot is doing, as bits: autopilot, VNAV, altitude hold, approach, LNAV, TCAS.
pub mod mode {
    /// The autopilot is on.
    pub const AUTOPILOT: u8 = 1;
    /// It follows a vertical profile.
    pub const VNAV: u8 = 2;
    /// It holds the altitude.
    pub const ALTITUDE_HOLD: u8 = 4;
    /// It flies an approach.
    pub const APPROACH: u8 = 8;
    /// It follows a route.
    pub const LNAV: u8 = 16;
    /// The collision avoidance system is on.
    pub const TCAS: u8 = 32;
}

/// How much the aircraft vouches for its position. All of it comes from its operational status and target state.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Quality {
    /// Version of ADS-B: 0, 1 or 2.
    pub version: Option<u8>,
    /// NIC supplement A.
    pub supplement_a: Option<bool>,
    /// NIC supplement C.
    pub supplement_c: Option<bool>,
    /// Accuracy of the position, NACp.
    pub nac_p: Option<u8>,
    /// Accuracy of the speed, NACv.
    pub nac_v: Option<u8>,
    /// Integrity of the source, SIL.
    pub sil: Option<u8>,
    /// Whether SIL counts per sample instead of per hour.
    pub sil_per_sample: Option<bool>,
    /// Accuracy of the geometric height, GVA.
    pub gva: Option<u8>,
    /// How likely the system fails, SDA.
    pub sda: Option<u8>,
    /// Whether the pressure altitude was cross-checked, NICbaro.
    pub nic_baro: Option<u8>,
    /// Whether headings count from magnetic north.
    pub magnetic: Option<bool>,
}

/// How sure a position is, from its type code and the supplements that the operational status announces: the
/// category (NIC), and the radius in whole metres that the aircraft is inside of almost certainly. 0 means unknown.
pub fn integrity(position: &Position, version: u8, supplement_a: bool, supplement_c: bool) -> (u8, u32) {
    // The meaning of the supplements has changed: version 0 had none, version 1 only A, version 2 has all three.
    let (a, b, c) = match version {
        0 => (false, false, false),
        1 => (supplement_a, supplement_a, false),
        _ => (supplement_a, position.supplement_b, supplement_c),
    };
    match position.type_code {
        5 | 9 | 20 => (11, 8),
        6 | 10 | 21 => (10, 25),
        7 if a && !c => (9, 75),
        7 => (8, 186),
        8 if version > 1 => match (a, c) {
            (true, true) => (7, 371),
            (true, false) => (6, 556),
            (false, true) => (6, 1112),
            (false, false) => (0, 0),
        },
        11 if a && b => (9, 75),
        11 => (8, 186),
        12 => (7, 371),
        13 if b && !a => (6, 556),
        13 if a => (6, 1112),
        13 => (6, 926),
        14 => (5, 1852),
        15 => (4, 3704),
        16 if a && b => (3, 7408),
        16 if version == 0 => (2, 18_520),
        16 => (2, 14_816),
        17 => (1, 37_040),
        _ => (0, 0),
    }
}

/// Everything that a frame can say. Most frames say very little of it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Report {
    /// Height above the standard pressure level in feet.
    pub altitude: Option<i32>,
    /// Height above the ellipsoid in feet, from satellites.
    pub height: Option<i32>,
    /// How much higher in feet the height from satellites is than the altitude.
    pub height_above_altitude: Option<i32>,
    /// Whether the aircraft is on the ground.
    pub ground: Option<bool>,
    /// The digits of the squawk, see [`squawk`].
    pub squawk: Option<u16>,
    /// The callsign.
    pub callsign: Option<Callsign>,
    /// The kind of aircraft: set A to D and a number from 1 to 7, as 0xA0 to 0xD7.
    pub category: Option<u8>,
    /// 0 for none, 1 general, 2 medical, 3 fuel, 4 radio, 5 hijacking, 6 downed aircraft.
    pub emergency: Option<u8>,
    /// The squawk was changed a moment ago, or it means an emergency.
    pub alert: Option<bool>,
    /// The pilot has pressed the button that makes the aircraft stand out on the radar.
    pub ident: Option<bool>,
    /// The encoded position.
    pub position: Option<Position>,
    /// Speed above ground in knots.
    pub ground_speed: Option<f32>,
    /// Direction of flight in degrees from true north.
    pub track: Option<f32>,
    /// Degrees per second, to the right positive.
    pub track_rate: Option<f32>,
    /// Which way the nose points.
    pub heading: Option<Heading>,
    /// Indicated airspeed in knots.
    pub indicated: Option<u16>,
    /// True airspeed in knots.
    pub true_airspeed: Option<u16>,
    /// Speed as a fraction of the speed of sound.
    pub mach: Option<f32>,
    /// Bank in degrees, to the right positive.
    pub roll: Option<f32>,
    /// Climb in feet per minute, from the air pressure.
    pub pressure_rate: Option<i32>,
    /// Climb in feet per minute, from satellites or inertia.
    pub height_rate: Option<i32>,
    /// The altitude in feet that the pilot has selected on the autopilot.
    pub selected_altitude: Option<i32>,
    /// The altitude in feet that the flight management system aims for.
    pub planned_altitude: Option<i32>,
    /// The heading that is selected on the autopilot.
    pub selected_heading: Option<f32>,
    /// The air pressure at sea level that is set, in hPa.
    pub pressure: Option<f32>,
    /// What the autopilot is doing, see [`mode`].
    pub modes: Option<u8>,
    /// How much the aircraft vouches for its position.
    pub quality: Quality,
}

/// The altitude of an airborne position: 12 bits, without the one for metres.
fn short_altitude(code: u32) -> Option<i32> {
    altitude((code & 0xFC0) << 1 | code & 0x3F)
}

/// Speed on the ground in knots, in steps that get coarser.
fn movement(code: u32) -> Option<f32> {
    // From this code on, this speed, in these steps.
    const PARTS: [(u32, f32, f32); 7] = [(2, 0.125, 0.125), (9, 1.0, 0.25), (13, 2.0, 0.5), (39, 15.0, 1.0), (94, 70.0, 2.0), (109, 100.0, 5.0), (124, 175.0, 0.0)];
    match code {
        1 => Some(0.0),
        2..=124 => PARTS.iter().rev().find(|(from, ..)| code >= *from).map(|&(from, speed, step)| speed + (code - from) as f32 * step),
        _ => None,
    }
}

/// A direction in degrees from two parts of a speed.
fn direction(east: f32, north: f32) -> f32 {
    let degrees = east.atan2(north).to_degrees();
    if degrees < 0.0 { degrees + 360.0 } else { degrees }
}

impl Report {
    /// Reads a frame. Nothing is said in formats that Glint does not know.
    pub fn read(frame: &[u8]) -> Self {
        let mut report = Self::default();
        match (frame.first().map(|first| first >> 3), frame.len()) {
            (Some(0), 7) | (Some(16), 14) => {
                report.altitude = altitude(bits(frame, 20, 32));
                report.ground = Some(flag(frame, 6));
            }
            (Some(format @ (4 | 5)), 7) | (Some(format @ (20 | 21)), 14) => report.reply(frame, format % 16 == 5),
            // Capability 4 is only used on the ground, 5 only in the air. The others leave it open.
            (Some(11), 7) => report.capability(bits(frame, 6, 8)),
            (Some(17), 14) => {
                report.capability(bits(frame, 6, 8));
                report.squitter(&frame[4..11]);
            }
            (Some(18), 14) => report.relayed(bits(frame, 6, 8), &frame[4..11]),
            _ => {}
        }
        report
    }

    fn capability(&mut self, code: u32) {
        self.ground = match code {
            4 => Some(true),
            5 => Some(false),
            _ => None,
        };
    }

    /// DF 4, 5, 20 and 21: a reply to a radar.
    fn reply(&mut self, frame: &[u8], identity: bool) {
        let status = bits(frame, 6, 8);
        self.ground = match status {
            0 | 2 => Some(false),
            1 | 3 => Some(true),
            _ => None,
        };
        if status < 6 {
            self.alert = Some(matches!(status, 2..=4));
            self.ident = Some(matches!(status, 4 | 5));
        }
        let code = bits(frame, 20, 32);
        if identity {
            self.squawk = Some(squawk(code));
        } else {
            self.altitude = altitude(code);
        }
    }

    /// The 56 bits of a DF 18. Some of them mean something else if they come from a ground station.
    fn relayed(&mut self, control: u32, me: &[u8]) {
        match control {
            0 | 1 => self.squitter(me),
            2 | 5 | 6 => {
                self.squitter(me);
                // This bit is the mark, see `source_of_df18`.
                if let Some(position) = &mut self.position {
                    position.supplement_b = false;
                }
                if control != 6 && bits(me, 1, 5) == 19 {
                    // A radar vouches for its positions here, not for the speed, and knows no height from satellites.
                    self.quality.nac_v = None;
                    self.quality.nac_p = Some(bits(me, 10, 13) as u8);
                    self.height_above_altitude = None;
                }
            }
            // 3 is a format of its own with coarser positions. It is not read, because there is nothing to test that
            // with. 4 is about the ground station, and 7 has no meaning yet.
            _ => {}
        }
    }

    /// The 56 bits that an aircraft sends without being asked.
    fn squitter(&mut self, me: &[u8]) {
        let type_code = bits(me, 1, 5) as u8;
        match type_code {
            1..=4 => {
                // Set A has the highest type code.
                let number = bits(me, 6, 8) as u8;
                self.category = (number > 0).then_some(((14 - type_code) << 4) | number);
                self.callsign = Callsign::read(me, 9);
            }
            5..=8 => {
                self.ground = Some(true);
                self.ground_speed = movement(bits(me, 6, 12));
                self.track = flag(me, 13).then(|| bits(me, 14, 20) as f32 * 360.0 / 128.0);
                self.position = Some(Position { encoded: Encoded::read(bits(me, 22, 22), bits(me, 23, 39), bits(me, 40, 56)), surface: true, type_code, supplement_b: false });
            }
            0 | 9..=18 | 20..=22 => {
                let altitude = short_altitude(bits(me, 9, 20));
                if type_code < 20 { self.altitude = altitude } else { self.height = altitude }
                let status = bits(me, 6, 7);
                self.alert = Some(matches!(status, 1 | 2));
                self.ident = Some(status == 3);
                // Type 0 has no position, and with it also comes an empty one.
                if type_code > 0 {
                    self.ground = Some(false);
                    self.position = Some(Position { encoded: Encoded::read(bits(me, 22, 22), bits(me, 23, 39), bits(me, 40, 56)), surface: false, type_code, supplement_b: flag(me, 8) });
                }
            }
            19 => self.velocity(me),
            28 if bits(me, 6, 8) == 1 => {
                self.emergency = Some(bits(me, 9, 11) as u8).filter(|&state| state < 7);
                self.squawk = Some(squawk(bits(me, 12, 24))).filter(|&squawk| squawk != 0);
            }
            29 if bits(me, 6, 7) == 1 => self.target(me),
            31 if bits(me, 6, 8) < 2 => self.operation(me, flag(me, 8)),
            _ => {}
        }
    }

    fn velocity(&mut self, me: &[u8]) {
        let subtype = bits(me, 6, 8);
        // Every number is one too high, because 0 means unknown. Supersonic aircraft count in steps of four.
        let number = |first, last| bits(me, first, last).checked_sub(1);
        let step = if matches!(subtype, 2 | 4) { 4 } else { 1 };
        match subtype {
            1 | 2 => {
                if let (Some(east), Some(north)) = (number(15, 24), number(26, 35)) {
                    let part = |value: u32, negative: bool| (value * step) as f32 * if negative { -1.0 } else { 1.0 };
                    let (east, north) = (part(east, flag(me, 14)), part(north, flag(me, 25)));
                    self.ground_speed = Some(east.hypot(north));
                    self.track = (east != 0.0 || north != 0.0).then(|| direction(east, north));
                }
            }
            3 | 4 => {
                self.heading = flag(me, 14).then(|| Heading::Unclear(bits(me, 15, 24) as f32 * 360.0 / 1024.0));
                let speed = number(26, 35).map(|speed| (speed * step) as u16);
                if flag(me, 25) { self.true_airspeed = speed } else { self.indicated = speed }
            }
            _ => return,
        }
        self.quality.nac_v = Some(bits(me, 11, 13) as u8);
        let sign = |negative| if negative { -1 } else { 1 };
        let rate = number(38, 46).map(|rate| rate as i32 * 64 * sign(flag(me, 37)));
        if flag(me, 36) { self.pressure_rate = rate } else { self.height_rate = rate }
        self.height_above_altitude = number(50, 56).map(|steps| steps as i32 * 25 * sign(flag(me, 49)));
    }

    /// What the autopilot aims for.
    fn target(&mut self, me: &[u8]) {
        let altitude = bits(me, 10, 20).checked_sub(1).map(|steps| steps as i32 * 32);
        if flag(me, 9) { self.planned_altitude = altitude } else { self.selected_altitude = altitude }
        self.pressure = bits(me, 21, 29).checked_sub(1).map(|steps| 800.0 + steps as f32 * 0.8);
        self.selected_heading = flag(me, 30).then(|| bits(me, 31, 39) as f32 * 180.0 / 256.0);
        self.quality.sil_per_sample = Some(flag(me, 8));
        self.quality.nac_p = Some(bits(me, 40, 43) as u8);
        self.quality.nic_baro = Some(bits(me, 44, 44) as u8);
        self.quality.sil = Some(bits(me, 45, 46) as u8);
        let mut modes = if flag(me, 53) { mode::TCAS } else { 0 };
        if flag(me, 47) {
            for (bit, mode) in [(48, mode::AUTOPILOT), (49, mode::VNAV), (50, mode::ALTITUDE_HOLD), (52, mode::APPROACH), (54, mode::LNAV)] {
                modes |= if flag(me, bit) { mode } else { 0 };
            }
        }
        self.modes = Some(modes);
    }

    /// What the equipment can do and how good its data is.
    fn operation(&mut self, me: &[u8], surface: bool) {
        let version = bits(me, 41, 43) as u8;
        // Versions that do not exist yet may mean something else by the same bits.
        if version > 2 {
            return;
        }
        self.quality.version = Some(version);
        if version == 0 {
            return;
        }
        self.quality.supplement_a = Some(flag(me, 44));
        self.quality.nac_p = Some(bits(me, 45, 48) as u8);
        self.quality.sil = Some(bits(me, 51, 52) as u8);
        self.quality.magnetic = Some(flag(me, 54));
        if surface {
            self.ground = Some(true);
            self.quality.supplement_c = Some(flag(me, 20));
        } else {
            self.quality.nic_baro = Some(bits(me, 53, 53) as u8);
        }
        if version == 2 {
            self.quality.sda = Some(bits(me, 31, 32) as u8);
            self.quality.sil_per_sample = Some(flag(me, 55));
            if !surface {
                self.quality.gva = Some(bits(me, 49, 50) as u8);
            }
        }
    }
}

/// Who has sent a frame of format 18, and whether its address is one of ICAO, or `None` if it is about something
/// else than one aircraft.
pub fn source_of_df18(frame: &[u8]) -> Option<(Source, bool)> {
    let me = &frame[4..11];
    // Ground stations mark aircraft whose address is not one of ICAO. Where the mark is depends on the type.
    let marked = match (bits(me, 1, 5), bits(me, 6, 8)) {
        (0 | 9..=18 | 20..=22, _) => flag(me, 8),
        (5..=8, _) => flag(me, 21),
        (19, _) => flag(me, 9),
        (28, 1) | (31, 0 | 1) => flag(me, 56),
        (29, 2 | 3) => flag(me, 51),
        _ => false,
    };
    match bits(frame, 6, 8) {
        0 => Some((Source::AdsbOther, true)),
        1 => Some((Source::AdsbOther, false)),
        2 if marked => Some((Source::RadarTrack, false)),
        2 => Some((Source::Radar, true)),
        5 => Some((Source::Radar, false)),
        6 => Some((Source::Rebroadcast, !marked)),
        _ => None,
    }
}

/// Which register of the aircraft a DF 20 or 21 carries in its 56 bits. The frame does not say so.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Register {
    /// BDS 2,0: the callsign.
    Callsign,
    /// BDS 4,0: what the autopilot aims for.
    Selection,
    /// BDS 5,0: bank, track and speed.
    Track,
    /// BDS 6,0: heading, airspeed and climb.
    Heading,
}

impl Register {
    /// All registers that Glint understands.
    pub const ALL: [Self; 4] = [Self::Callsign, Self::Selection, Self::Track, Self::Heading];

    /// Reads the 56 bits as if they came from this register, or `None` if that cannot be.
    ///
    /// Every value has a bit that tells whether it is there. If it is not, its bits must be zero. This and
    /// the possible range of the values exclude most mistakes, but not all: compare with what else is known.
    pub fn read(self, mb: &[u8]) -> Option<Report> {
        let mut report = Report::default();
        // Present, and in range; or absent, and all zero.
        let value = |present: usize, first: usize, last: usize| match (flag(mb, present), bits(mb, first, last)) {
            (true, _) => Some(true),
            (false, 0) => Some(false),
            _ => None,
        };
        let mut values = 0;
        let mut take = |present: Option<bool>| {
            values += usize::from(present == Some(true));
            present
        };
        match self {
            Self::Callsign => {
                if bits(mb, 1, 8) != 0x20 {
                    return None;
                }
                report.callsign = Some(Callsign::read(mb, 9)?);
                return Some(report);
            }
            Self::Selection => {
                if bits(mb, 40, 47) != 0 || bits(mb, 52, 53) != 0 {
                    return None;
                }
                let steps = |first, last| bits(mb, first, last) as i32 * 16;
                if take(value(1, 2, 13))? { report.selected_altitude = Some(steps(2, 13)).filter(|feet| (0..=50_000).contains(feet)); report.selected_altitude?; }
                if take(value(14, 15, 26))? { report.planned_altitude = Some(steps(15, 26)).filter(|feet| (0..=50_000).contains(feet)); report.planned_altitude?; }
                if take(value(27, 28, 39))? { report.pressure = Some(800.0 + bits(mb, 28, 39) as f32 * 0.1).filter(|hpa| (900.0..=1100.0).contains(hpa)); report.pressure?; }
                if value(48, 49, 51)? {
                    let modes = [(49, mode::VNAV), (50, mode::ALTITUDE_HOLD), (51, mode::APPROACH)];
                    report.modes = Some(modes.iter().map(|&(bit, mode)| if flag(mb, bit) { mode } else { 0 }).sum());
                }
                value(54, 55, 56)?;
            }
            Self::Track => {
                if take(value(1, 2, 11))? { report.roll = Some(signed(mb, 2, 11) as f32 * 45.0 / 256.0).filter(|roll| roll.abs() <= 50.0); report.roll?; }
                if take(value(12, 13, 23))? { report.track = Some((signed(mb, 13, 23) as f32 * 90.0 / 512.0).rem_euclid(360.0)); }
                if take(value(24, 25, 34))? { report.ground_speed = Some(bits(mb, 25, 34) as f32 * 2.0).filter(|speed| (50.0..=700.0).contains(speed)); report.ground_speed?; }
                if take(value(35, 36, 45))? { report.track_rate = Some(signed(mb, 36, 45) as f32 * 8.0 / 256.0).filter(|rate| rate.abs() <= 10.0); report.track_rate?; }
                if take(value(46, 47, 56))? { report.true_airspeed = Some(bits(mb, 47, 56) as u16 * 2).filter(|speed| (50..=700).contains(speed)); report.true_airspeed?; }
                // Wind of more than 250 knots does not exist.
                if let (Some(ground), Some(air)) = (report.ground_speed, report.true_airspeed) {
                    if (ground - f32::from(air)).abs() > 250.0 { return None; }
                }
            }
            Self::Heading => {
                if take(value(1, 2, 12))? { report.heading = Some(Heading::Magnetic((signed(mb, 2, 12) as f32 * 90.0 / 512.0).rem_euclid(360.0))); }
                if take(value(13, 14, 23))? { report.indicated = Some(bits(mb, 14, 23) as u16).filter(|speed| (50..=450).contains(speed)); report.indicated?; }
                if take(value(24, 25, 34))? { report.mach = Some(bits(mb, 25, 34) as f32 * 2.048 / 512.0).filter(|mach| (0.1..=1.0).contains(mach)); report.mach?; }
                let rate = |first, last| Some(signed(mb, first, last) * 32).filter(|rate| rate.abs() <= 6500);
                if take(value(35, 36, 45))? { report.pressure_rate = rate(36, 45); report.pressure_rate?; }
                if take(value(46, 47, 56))? { report.height_rate = rate(47, 56); report.height_rate?; }
            }
        }
        let least = if self == Self::Selection { 2 } else { 4 };
        (values >= least).then_some(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(hex: &str) -> Vec<u8> {
        (0..hex.len() / 2).map(|index| u8::from_str_radix(&hex[2 * index..2 * index + 2], 16).unwrap()).collect()
    }

    fn read(hex: &str) -> Report {
        Report::read(&bytes(hex))
    }

    fn near(value: Option<f32>, expected: f32, tolerance: f32) {
        assert!((value.unwrap() - expected).abs() <= tolerance, "{value:?} instead of {expected}");
    }

    // The frames in these tests are published examples: J. Sun, "The 1090 Megahertz Riddle", 2nd edition, 2021.

    #[test]
    fn bits_are_counted_from_one() {
        let bytes = [0b1000_0001, 0b0100_0000, 0xFF, 0x00, 0x12];
        assert_eq!((bits(&bytes, 1, 1), bits(&bytes, 2, 8), bits(&bytes, 8, 10), bits(&bytes, 17, 40)), (1, 1, 0b101, 0xFF0012));
        assert_eq!((signed(&bytes, 1, 4), signed(&bytes, 10, 12), signed(&bytes, 9, 12)), (-8, -4, 4));
    }

    #[test]
    fn altitudes_in_steps_of_25_feet() {
        assert_eq!(read("2000171806A983").altitude, Some(36_000));
        assert_eq!(read("8D40621D58C382D690C8AC2863A7").altitude, Some(38_000));
        assert_eq!(altitude(0), None);
        // Every altitude from -1000 to 50,175 feet appears exactly once.
        let mut all: Vec<i32> = (0..0x2000).filter(|code| code & 0x50 == 0x10).filter_map(altitude).collect();
        all.sort_unstable();
        assert_eq!(all, (0..2048).map(|step| step * 25 - 1000).collect::<Vec<_>>());
    }

    #[test]
    fn altitudes_in_steps_of_100_feet() {
        // The code of 0 feet is 0620 and that of -1000 feet 0020, and neighbours differ in exactly one bit.
        let find = |digits: u16| (1..0x2000).filter(|code| code & 0x50 == 0).find(|&code| squawk(code) == digits).and_then(altitude);
        assert_eq!((find(0x0620), find(0x0020)), (Some(0), Some(-1000)));
        let mut codes: Vec<(i32, u32)> = (1..0x2000).filter(|code| code & 0x50 == 0).filter_map(|code| Some((altitude(code)?, code))).collect();
        codes.sort_unstable();
        assert_eq!((codes.len(), codes[0].0, codes[codes.len() - 1].0), (1280, -1200, 126_700));
        for pair in codes.windows(2) {
            assert_eq!((pair[1].0 - pair[0].0, (pair[0].1 ^ pair[1].1).count_ones()), (100, 1), "{pair:?}");
        }
    }

    #[test]
    fn squawks() {
        assert_eq!(read("2A00516D492B80").squawk, Some(0x0356));
        // Every squawk from 0000 to 7777 appears, and only octal digits.
        let mut all: Vec<u16> = (0..0x2000).filter(|code| code & 0x40 == 0).map(squawk).collect();
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), 4096);
        assert!(all.iter().all(|digits| digits & 0x8888 == 0));
    }

    #[test]
    fn callsigns() {
        let report = read("8D4840D6202CC371C32CE0576098");
        assert_eq!((report.callsign.unwrap().as_str(), report.category), ("KLM1023 ", None));
        let register = Register::Callsign.read(&bytes("A0001838201584F23468207CDFA5")[4..11]).unwrap();
        assert_eq!(register.callsign.unwrap().as_str(), "EXS2MF  ");
        // No callsign, an impossible letter, and one that is filled up with zeros.
        assert_eq!(Callsign::read(&[0; 6], 1), None);
        assert_eq!(Callsign::read(&[0xFF; 6], 1), None);
        assert_eq!(Callsign::read(&[0x04, 0x20, 0, 0, 0, 0], 1).unwrap().as_str(), "AB      ");
        assert_eq!(Callsign::read(&[0x04, 0, 0x20, 0, 0, 0], 1), None);
    }

    #[test]
    fn speed_above_ground_and_through_the_air() {
        let ground = read("8D485020994409940838175B284F");
        near(ground.ground_speed, 159.2, 0.05);
        near(ground.track, 182.88, 0.005);
        assert_eq!((ground.height_rate, ground.pressure_rate, ground.height_above_altitude), (Some(-832), None, Some(550)));
        let air = read("8DA05F219B06B6AF189400CBC33F");
        assert_eq!(air.heading, Some(Heading::Unclear(243.984_38)));
        assert_eq!((air.true_airspeed, air.indicated, air.ground_speed, air.pressure_rate), (Some(375), None, None, Some(-2304)));
    }

    #[test]
    fn on_the_ground() {
        let report = read("8C4841753A9A153237AEF0F275BE");
        assert_eq!((report.ground, report.ground_speed, report.altitude), (Some(true), Some(17.0), None));
        near(report.track, 92.8, 0.05);
        let position = report.position.unwrap();
        assert_eq!((position.surface, position.type_code, position.encoded.odd), (true, 7, true));
        // The speeds never go down with the code, and there is none for the codes that mean something else.
        let speeds: Vec<f32> = (1..=124).map(|code| movement(code).unwrap()).collect();
        assert!(speeds.windows(2).all(|pair| pair[1] > pair[0]), "{speeds:?}");
        assert_eq!((movement(0), movement(125), speeds[7], speeds[122]), (None, None, 0.875, 170.0));
    }

    #[test]
    fn target_state() {
        let target = read("8DA05629EA21485CBF3F8CADAEEB");
        assert_eq!((target.selected_altitude, target.planned_altitude, target.modes), (Some(16_992), None, Some(mode::AUTOPILOT | mode::VNAV | mode::LNAV | mode::TCAS)));
        near(target.pressure, 1012.8, 0.05);
        near(target.selected_heading, 66.8, 0.05);
        assert_eq!((target.quality.nac_p, target.quality.nic_baro, target.quality.sil), (Some(9), Some(1), Some(3)));
    }

    /// The bits of an operational status, put together by hand from the tables of the standard.
    #[test]
    fn operational_status() {
        let status = |subtype: u64, capabilities: u64, mode: u64, version: u64, rest: u64| {
            let me = 31 << 51 | subtype << 48 | capabilities << 32 | mode << 16 | version << 13 | rest;
            let mut frame = vec![0x8E, 0, 0, 1];
            frame.extend_from_slice(&me.to_be_bytes()[1..]);
            frame.extend_from_slice(&[0; 3]);
            Report::read(&frame)
        };
        // Supplement A, NACp 9, GVA 2, SIL 3, NICbaro, headings from magnetic north, SIL per sample; SDA 2.
        let rest = 1 << 12 | 9 << 8 | 2 << 6 | 3 << 4 | 1 << 3 | 1 << 2 | 1 << 1;
        let full = Quality {
            version: Some(2),
            supplement_a: Some(true),
            nac_p: Some(9),
            gva: Some(2),
            sil: Some(3),
            nic_baro: Some(1),
            magnetic: Some(true),
            sil_per_sample: Some(true),
            sda: Some(2),
            ..Quality::default()
        };
        assert_eq!(status(0, 0, 2 << 8, 2, rest).quality, full);
        // In version 1, some of the bits had no meaning yet, and in version 0 none of them.
        assert_eq!(status(0, 0, 2 << 8, 1, rest).quality, Quality { version: Some(1), gva: None, sda: None, sil_per_sample: None, ..full });
        assert_eq!(status(0, 0, 2 << 8, 0, rest).quality, Quality { version: Some(0), ..Quality::default() });
        assert_eq!(status(0, 0, 2 << 8, 3, rest), Report::default());
        // On the ground: supplement C, no NICbaro and no GVA.
        let ground = status(1, 1 << 4, 2 << 8, 2, rest);
        assert_eq!((ground.quality, ground.ground), (Quality { supplement_c: Some(true), nic_baro: None, gva: None, ..full }, Some(true)));
        assert_eq!(status(2, 0, 2 << 8, 2, rest), Report::default());
    }

    /// The tables of the three versions of the standard.
    #[test]
    fn integrity_of_positions() {
        let nic = |type_code: u8, version, a, b, c| {
            let position = Position { encoded: Encoded::read(0, 0, 0), surface: type_code < 9, type_code, supplement_b: b };
            integrity(&position, version, a, c)
        };
        let codes = [5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 20, 21, 22];
        let all = |version, a, b, c| codes.map(|code| nic(code, version, a, b, c).0);
        assert_eq!(all(0, true, true, true), [11, 10, 8, 0, 11, 10, 8, 7, 6, 5, 4, 2, 1, 0, 11, 10, 0]);
        assert_eq!(all(1, false, true, true), [11, 10, 8, 0, 11, 10, 8, 7, 6, 5, 4, 2, 1, 0, 11, 10, 0]);
        assert_eq!(all(1, true, false, true), [11, 10, 9, 0, 11, 10, 9, 7, 6, 5, 4, 3, 1, 0, 11, 10, 0]);
        assert_eq!(all(2, false, false, false), [11, 10, 8, 0, 11, 10, 8, 7, 6, 5, 4, 2, 1, 0, 11, 10, 0]);
        assert_eq!(all(2, true, true, false), [11, 10, 9, 6, 11, 10, 9, 7, 6, 5, 4, 3, 1, 0, 11, 10, 0]);
        assert_eq!([nic(8, 2, true, false, true), nic(8, 2, true, false, false), nic(8, 2, false, false, true)], [(7, 371), (6, 556), (6, 1112)]);
        assert_eq!([nic(13, 2, false, true, false), nic(13, 2, false, false, false), nic(13, 2, true, true, false)], [(6, 556), (6, 926), (6, 1112)]);
        assert_eq!([nic(13, 1, false, false, false), nic(13, 1, true, false, false), nic(16, 0, false, false, false)], [(6, 926), (6, 1112), (2, 18_520)]);
    }

    #[test]
    fn registers() {
        let selection = Register::Selection.read(&bytes("A000029C85E42F313000007047D3")[4..11]).unwrap();
        assert_eq!((selection.selected_altitude, selection.planned_altitude), (Some(3008), Some(3008)));
        near(selection.pressure, 1020.0, 0.01);
        let track = Register::Track.read(&bytes("A000139381951536E024D4CCF6B5")[4..11]).unwrap();
        near(track.roll, 2.1, 0.05);
        near(track.track, 114.258, 0.001);
        near(track.track_rate, 0.125, 0.001);
        assert_eq!((track.ground_speed, track.true_airspeed), (Some(438.0), Some(424)));
        let heading = Register::Heading.read(&bytes("A00004128F39F91A7E27C46ADC21")[4..11]).unwrap();
        assert!(matches!(heading.heading, Some(Heading::Magnetic(degrees)) if (degrees - 42.715).abs() < 0.001));
        near(heading.mach, 0.42, 0.001);
        assert_eq!((heading.indicated, heading.pressure_rate, heading.height_rate), (Some(252), Some(-1920), Some(-1920)));
        // None of them passes for one of the others.
        for (hex, right) in [("85E42F31300000", Register::Selection), ("81951536E024D4", Register::Track), ("8F39F91A7E27C4", Register::Heading), ("201584F2346820", Register::Callsign)] {
            for register in Register::ALL {
                assert_eq!(register.read(&bytes(hex)).is_some(), register == right, "{hex} as {register:?}");
            }
        }
        assert!(Register::ALL.iter().all(|register| register.read(&[0; 7]).is_none()));
    }

    #[test]
    fn nothing_that_comes_in_makes_it_fail() {
        let mut random = crate::synth::Random::new(7);
        for _ in 0..200_000 {
            let long = random.bits() % 2 == 0;
            let frame: Vec<u8> = (0..if long { 14 } else { 7 }).map(|_| random.bits() as u8).collect();
            let report = Report::read(&frame);
            assert!(report.altitude.is_none_or(|feet| (-1200..=126_700).contains(&feet)));
            assert!(report.track.is_none_or(|degrees| (0.0..360.0).contains(&degrees)));
            if long {
                source_of_df18(&frame);
                for register in Register::ALL {
                    let read = register.read(&frame[4..11]);
                    assert!(read.is_none_or(|report| report != Report::default()));
                }
            }
        }
        assert_eq!(Report::read(&[]), Report::default());
    }
}
