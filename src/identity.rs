// SPDX-FileCopyrightText: 2026 darshan64-bit
// SPDX-License-Identifier: MIT

//! Which addresses are real.
//!
//! Most formats carry their address only in the parity, so that every damaged frame and every piece of noise leads
//! to *some* address (see [`crate::crc`]). Such a frame is only believed if its address is known from a frame that
//! proves it.
//!
//! What proves an address: a DF 11 or DF 17 that arrived without a single wrong bit and with all 24
//! check bits right. What does not, however often it is heard: repaired frames, replies to a radar
//! (17 check bits), frames that carry the address in the parity, and DF 18, which does not come from
//! a transponder and may use an address of its own making. A DF 18 without an error proves only its own sender: after
//! that, repaired frames of the same kind are believed, too.

use crate::crc::{self, Parity};
use crate::dsp::{Evidence, Frame, CLOCK_RATE};
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

/// How sure it is that an aircraft with this address is there.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Standing {
    /// Never heard, or not for a while.
    Unknown,
    /// Heard, but only in repaired frames.
    Provisional,
    /// One frame has proved it.
    Heard,
    /// At least two frames have proved it, so that not even a rare coincidence can explain it.
    Verified,
}

/// A table in which something is stored for every address.
pub type Table<T> = HashMap<u32, T, BuildHasherDefault<Spread>>;

/// Spreads addresses over a table. What the standard library does for that takes much longer, to protect large tables
/// from values that are chosen on purpose to fall into the same place. These tables stay small whatever comes in.
#[derive(Clone, Copy, Debug, Default)]
pub struct Spread(u64);

impl Hasher for Spread {
    fn write_u32(&mut self, value: u32) {
        // The golden ratio. Its product changes most in the upper bits, the place in the table depends on the lower ones.
        let product = (self.0 ^ u64::from(value)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        self.0 = product ^ product >> 32;
    }

    fn write(&mut self, bytes: &[u8]) {
        bytes.iter().for_each(|&byte| self.write_u32(u32::from(byte)));
    }

    fn finish(&self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Entry {
    /// Frames that prove the address.
    proofs: u32,
    /// Tick of the last proof, or of the last repaired frame as long as there is no proof.
    last: u64,
}

/// The addresses heard lately, and the radars that ask them.
#[derive(Debug)]
pub struct Addresses {
    known: Table<Entry>,
    /// Those of aircraft that have been proved, in ascending order. Some may already be forgotten.
    proved: Vec<u32>,
    /// Replies of known aircraft to the radar with each code. Here every reply counts as a proof.
    radars: [Entry; 128],
    /// The codes that were heard more than by chance, in ascending order.
    codes: Vec<u32>,
    tidied: u64,
}

impl Default for Addresses {
    fn default() -> Self {
        Self { known: Table::default(), proved: Vec::new(), radars: [Entry::default(); 128], codes: Vec::new(), tidied: 0 }
    }
}

impl Addresses {
    /// An address is forgotten this long after its last proof.
    const MEMORY: u64 = 120 * CLOCK_RATE as u64;
    /// More aircraft than any receiver can hear at once. Keeps the memory limited whatever comes in.
    const MOST: usize = 8192;
    /// The most addresses without a proof. Repaired frames may invent any number of them, so they must
    /// leave room for the real ones.
    const MOST_PROVISIONAL: usize = Self::MOST / 2;
    /// So many replies prove a radar. One wrong bit among the last seven is enough to invent another one.
    const REPLIES: u32 = 3;

    /// No addresses yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// What is known about an address at this tick.
    pub fn standing(&self, address: u32, tick: u64) -> Standing {
        match self.known.get(&address).filter(|entry| tick.saturating_sub(entry.last) <= Self::MEMORY) {
            None => Standing::Unknown,
            Some(Entry { proofs: 0, .. }) => Standing::Provisional,
            Some(Entry { proofs: 1, .. }) => Standing::Heard,
            Some(_) => Standing::Verified,
        }
    }

    /// What a sender of DF 18 is known by: its address together with the first byte, so that it is not mistaken for the
    /// address of an aircraft.
    fn sender(frame: &Frame) -> u32 {
        u32::from(frame.bytes()[0]) << 24 | frame.address()
    }

    /// Decides whether to believe a frame, and remembers what it tells about its address.
    pub fn judge(&mut self, frame: &Frame) -> bool {
        let address = frame.address();
        let standing = self.standing(address, frame.tick);
        match frame.evidence {
            Evidence::Clean => {
                if matches!(frame.format(), 11 | 17) {
                    self.remember(address, frame.tick, standing, 1);
                } else if frame.format() == 18 {
                    self.prove(Self::sender(frame), frame.tick);
                }
                true
            }
            // The code is no more certain than the address.
            Evidence::Repaired(_) if matches!(crc::check(frame.bytes()), Parity::Interrogator(code) if !self.codes.contains(&u32::from(code))) => false,
            Evidence::Repaired(_) if frame.format() == 18 => standing.max(self.standing(Self::sender(frame), frame.tick)) >= Standing::Heard,
            Evidence::Repaired(_) => {
                if standing <= Standing::Provisional && matches!(frame.format(), 11 | 17) {
                    self.remember(address, frame.tick, standing, 0);
                }
                standing >= Standing::Heard
            }
            Evidence::CleanForRadar(code) => {
                if standing >= Standing::Heard {
                    self.hear_radar(code, frame.tick);
                }
                standing >= Standing::Heard
            }
            Evidence::AddressOnly => standing >= Standing::Heard,
        }
    }

    /// What the parity of a frame of this format may lead to: an aircraft or a radar that is known. In ascending order.
    /// Some may already be too old to be believed.
    pub fn expected(&self, format: u8) -> &[u32] {
        match format {
            0 | 4 | 5 | 16 | 20 | 21 => &self.proved,
            11 => &self.codes,
            _ => &[],
        }
    }

    fn hear_radar(&mut self, code: u8, tick: u64) {
        let Some(radar) = self.radars.get_mut(usize::from(code)) else { return };
        let before = if tick.saturating_sub(radar.last) <= Self::MEMORY { radar.proofs } else { 0 };
        *radar = Entry { proofs: before.saturating_add(1), last: tick };
        if radar.proofs >= Self::REPLIES {
            if let Err(place) = self.codes.binary_search(&u32::from(code)) {
                self.codes.insert(place, u32::from(code));
            }
        }
    }

    /// Remembers an address that a frame without an error has proved.
    pub fn prove(&mut self, address: u32, tick: u64) {
        self.remember(address, tick, self.standing(address, tick), 1);
    }

    fn remember(&mut self, address: u32, tick: u64, standing: Standing, proof: u32) {
        // Once a minute, forget what is too old.
        if tick.saturating_sub(self.tidied) > 60 * u64::from(CLOCK_RATE) {
            let fresh = |entry: &Entry| tick.saturating_sub(entry.last) <= Self::MEMORY;
            self.known.retain(|_, entry| fresh(entry));
            self.proved.retain(|address| self.known.contains_key(address));
            self.codes.retain(|&code| fresh(&self.radars[code as usize]));
            self.tidied = tick;
        }
        let most = if proof == 0 { Self::MOST_PROVISIONAL } else { Self::MOST };
        if self.known.len() >= most && !self.known.contains_key(&address) {
            return;
        }
        let entry = self.known.entry(address).or_default();
        let before = if standing == Standing::Unknown { 0 } else { entry.proofs };
        *entry = Entry { proofs: before.saturating_add(proof), last: tick };
        if proof > 0 && Self::is_aircraft(address) {
            if let Err(place) = self.proved.binary_search(&address) {
                self.proved.insert(place, address);
            }
        }
    }

    /// Whether one of the other proven addresses passes this test. Only those that differ from `address` in a few
    /// bits come into question: more wrong bits at the end of a frame that is right otherwise do not happen.
    pub fn any_similar(&self, address: u32, tick: u64, mut test: impl FnMut(u32) -> bool) -> bool {
        self.proved.iter().any(|&other| other != address && (other ^ address).count_ones() <= 5 && self.standing(other, tick) >= Standing::Heard && test(other))
    }

    /// How many addresses have at least this standing at this tick.
    pub fn count(&self, least: Standing, tick: u64) -> usize {
        self.addresses().filter(|&address| self.standing(address, tick) >= least).count()
    }

    /// All that are known, without the senders of DF 18.
    fn addresses(&self) -> impl Iterator<Item = u32> + '_ {
        self.known.keys().copied().filter(|&key| Self::is_aircraft(key))
    }

    /// Whether this is not a sender of DF 18.
    fn is_aircraft(key: u32) -> bool {
        key >> 24 == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crc::{self, Length};

    const SECOND: u64 = CLOCK_RATE as u64;
    const ADDRESS: u32 = 0x4C_A2BF;

    /// A frame of this format from this address, as the demodulator would hand it over.
    fn frame(format: u8, address: u32, tick: u64, evidence: Evidence) -> Frame {
        let mut bytes = vec![0x40; Length::of_format(format).bytes()];
        bytes[0] = format << 3 | 5;
        let in_parity = matches!(format, 0 | 4 | 5 | 16 | 20 | 21);
        let overlay = match evidence {
            _ if in_parity => address,
            Evidence::CleanForRadar(code) => u32::from(code),
            _ => 0,
        };
        if !in_parity {
            bytes[1..4].copy_from_slice(&address.to_be_bytes()[1..]);
        }
        crc::seal(&mut bytes, overlay);
        let frame = Frame::invented(&bytes, tick, evidence);
        assert_eq!((frame.format(), frame.address()), (format, address));
        frame
    }

    #[test]
    fn repaired_frames_never_prove_an_address() {
        let mut addresses = Addresses::new();
        for index in 0..1000 {
            let bits = 1 + (index % 2) as u8;
            assert!(!addresses.judge(&frame(17, ADDRESS, index * SECOND / 10, Evidence::Repaired(bits))));
        }
        let now = 100 * SECOND;
        assert_eq!(addresses.standing(ADDRESS, now), Standing::Provisional);
        // Once a clean frame has proved it, repaired ones are believed. But they still prove nothing.
        assert!(addresses.judge(&frame(17, ADDRESS, now, Evidence::Clean)));
        assert!(addresses.judge(&frame(17, ADDRESS, now, Evidence::Repaired(2))));
        assert_eq!(addresses.standing(ADDRESS, now), Standing::Heard);
        assert!(addresses.judge(&frame(11, ADDRESS, now, Evidence::Clean)));
        assert_eq!(addresses.standing(ADDRESS, now), Standing::Verified);
        assert_eq!((addresses.count(Standing::Provisional, now), addresses.count(Standing::Verified, now)), (1, 1));
    }

    #[test]
    fn only_clean_squitters_and_all_calls_prove_an_address() {
        for (format, evidence) in [
            (0, Evidence::AddressOnly),
            (4, Evidence::AddressOnly),
            (5, Evidence::AddressOnly),
            (11, Evidence::CleanForRadar(5)),
            (16, Evidence::AddressOnly),
            (18, Evidence::Clean),
            (20, Evidence::AddressOnly),
            (21, Evidence::AddressOnly),
        ] {
            let mut addresses = Addresses::new();
            for second in 0..20 {
                // Only DF 18 stands for itself: all its check bits are right, whatever address it uses.
                assert_eq!(addresses.judge(&frame(format, ADDRESS, second * SECOND, evidence)), format == 18, "DF {format}");
            }
            assert_eq!(addresses.standing(ADDRESS, 20 * SECOND), Standing::Unknown, "DF {format}");
            // The same frames are believed when the address is known.
            addresses.judge(&frame(17, ADDRESS, 21 * SECOND, Evidence::Clean));
            assert!(addresses.judge(&frame(format, ADDRESS, 22 * SECOND, evidence)), "DF {format}");
            assert_eq!(addresses.judge(&frame(format, ADDRESS ^ 1, 22 * SECOND, evidence)), format == 18, "DF {format}");
        }
    }

    #[test]
    fn senders_of_format_18_prove_only_themselves() {
        let mut addresses = Addresses::new();
        let repaired = |second: u64| frame(18, ADDRESS, second * SECOND, Evidence::Repaired(2));
        assert!(!addresses.judge(&repaired(1)));
        assert!(addresses.judge(&frame(18, ADDRESS, 2 * SECOND, Evidence::Clean)));
        assert!(addresses.judge(&repaired(3)));
        // This may be another one that has made up the same address. And none of them is an aircraft with a transponder.
        let mut other = frame(18, ADDRESS, 3 * SECOND, Evidence::Clean).bytes().to_vec();
        other[0] ^= 3;
        crc::seal(&mut other, 0);
        assert!(!addresses.judge(&Frame::invented(&other, 3 * SECOND, Evidence::Repaired(2))));
        for (format, evidence) in [(17, Evidence::Repaired(1)), (4, Evidence::AddressOnly), (11, Evidence::CleanForRadar(5))] {
            assert!(!addresses.judge(&frame(format, ADDRESS, 3 * SECOND, evidence)), "DF {format}");
        }
        assert_eq!((addresses.count(Standing::Heard, 3 * SECOND), addresses.any_similar(ADDRESS ^ 1, 3 * SECOND, |_| true)), (0, false));
        // Repaired frames keep nothing alive. But an aircraft with a transponder may send both.
        assert!(!addresses.judge(&repaired(3 + Addresses::MEMORY / SECOND)));
        assert!(addresses.judge(&frame(17, ADDRESS, 200 * SECOND, Evidence::Clean)) && addresses.judge(&repaired(201)));
    }

    #[test]
    fn known_aircraft_and_radars_are_listed() {
        let mut addresses = Addresses::new();
        assert!((0..32).all(|format| addresses.expected(format).is_empty()));
        for address in [ADDRESS, 0x10, 0xFF_FFFE, ADDRESS] {
            addresses.judge(&frame(17, address, SECOND, Evidence::Clean));
        }
        // These do not prove an aircraft.
        addresses.judge(&frame(17, 0x20, SECOND, Evidence::Repaired(1)));
        addresses.judge(&frame(18, 0x30, SECOND, Evidence::Clean));
        for format in 0..32 {
            let known: &[u32] = if matches!(format, 0 | 4 | 5 | 16 | 20 | 21) { &[0x10, ADDRESS, 0xFF_FFFE] } else { &[] };
            assert_eq!(addresses.expected(format), known, "DF {format}");
        }
        // Replies in all these formats are believed after a repair.
        assert!([0, 4, 5, 16, 20, 21].iter().all(|&format| addresses.judge(&frame(format, 0x10, 2 * SECOND, Evidence::Repaired(1)))));
        assert!(!addresses.judge(&frame(4, 0x20, 2 * SECOND, Evidence::Repaired(1))));

        // A radar is known after three replies of aircraft that are known. One alone may be a wrong bit.
        let reply = |address: u32, code: u8, second: u64| frame(11, address, second * SECOND, Evidence::CleanForRadar(code));
        let repaired = |code: u8, second: u64| {
            let mut frame = reply(ADDRESS, code, second);
            frame.evidence = Evidence::Repaired(1);
            frame
        };
        (0..9).for_each(|_| assert!(!addresses.judge(&reply(0x20, 7, 3))));
        for second in [3, 4] {
            assert!(addresses.judge(&reply(ADDRESS, 9, second)) && addresses.judge(&reply(ADDRESS, 5, second)));
            assert!(addresses.expected(11).is_empty() && !addresses.judge(&repaired(9, second)));
        }
        assert!(addresses.judge(&reply(0x10, 9, 5)) && addresses.judge(&reply(0x10, 5, 5)));
        assert_eq!(addresses.expected(11), [5, 9]);
        assert!(addresses.judge(&repaired(9, 6)) && !addresses.judge(&repaired(7, 6)));

        // What was not heard for a while is taken off the lists.
        addresses.judge(&reply(ADDRESS, 5, 100));
        addresses.judge(&frame(17, 0x40, 190 * SECOND, Evidence::Clean));
        assert_eq!((addresses.expected(4), addresses.expected(11)), (&[0x40][..], &[5][..]));
    }

    #[test]
    fn addresses_are_forgotten() {
        let mut addresses = Addresses::new();
        let end = 2 * SECOND + Addresses::MEMORY;
        addresses.judge(&frame(17, ADDRESS, SECOND, Evidence::Clean));
        addresses.judge(&frame(17, ADDRESS, 2 * SECOND, Evidence::Clean));
        // What proves nothing keeps nothing alive.
        addresses.judge(&frame(17, ADDRESS, 60 * SECOND, Evidence::Repaired(1)));
        addresses.judge(&frame(4, ADDRESS, 60 * SECOND, Evidence::AddressOnly));
        assert_eq!(addresses.standing(ADDRESS, end), Standing::Verified);
        assert_eq!(addresses.standing(ADDRESS, end + 1), Standing::Unknown);
        assert!(!addresses.judge(&frame(4, ADDRESS, end + 1, Evidence::AddressOnly)));
        // It has to prove itself anew, from the beginning.
        addresses.judge(&frame(17, ADDRESS, end + 2, Evidence::Clean));
        assert_eq!(addresses.standing(ADDRESS, end + 2), Standing::Heard);
    }

    #[test]
    fn invented_addresses_cannot_crowd_out_real_ones() {
        let mut addresses = Addresses::new();
        for address in 1..=20_000 {
            addresses.judge(&frame(17, address, SECOND, Evidence::Repaired(2)));
        }
        assert_eq!(addresses.known.len(), Addresses::MOST_PROVISIONAL);
        for address in 100_001..=120_000 {
            addresses.judge(&frame(17, address, 2 * SECOND, Evidence::Clean));
        }
        assert_eq!(addresses.known.len(), Addresses::MOST);
        assert_eq!(addresses.standing(100_001, 2 * SECOND), Standing::Heard);
        // Later there is room again.
        let later = 3 * SECOND + Addresses::MEMORY;
        addresses.judge(&frame(17, ADDRESS, later, Evidence::Clean));
        assert_eq!((addresses.known.len(), addresses.standing(ADDRESS, later)), (1, Standing::Heard));
    }
}
