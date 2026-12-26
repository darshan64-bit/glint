// SPDX-FileCopyrightText: 2026 darshan64-bit
// SPDX-License-Identifier: MIT

//! Parity of Mode S frames: the 24-bit CRC, and the repair of one or two wrong bits.
//!
//! Every frame ends with 24 parity bits: the remainder of a polynomial division of all bits before
//! them, XORed with a value that depends on the format. Calculating the remainder again and XORing
//! it with the received parity leaves the *residual*:
//!
//! | downlink format (DF) | parity is XORed with | residual of a frame without errors |
//! |---|---|---|
//! | 17, 18 | nothing | 0 |
//! | 11 | the code of the radar that asked, 7 bits | 0 to 127 |
//! | 0, 4, 5, 16, 20, 21 | the address of the aircraft | the address |
//!
//! So only DF 17, 18 and 11 can prove by themselves that they arrived whole. The others are worth
//! exactly as much as the address they lead to: any wrong bit just leads to another address.
//!
//! # What a repair is worth
//!
//! The code has a minimum distance of 6. Every pattern of one or two wrong bits in a long frame
//! leaves its own residual, and three wrong bits never look like one or two (the tests below try
//! all of them). But one or two wrong bits explain 6,328 of the 16,777,216 possible residuals, so
//! one random frame in 2,651 can be "repaired" into something that looks right. A decoder looks at
//! thousands of candidates per second. That is why [`Repairs`] only names the bits: whether to
//! believe it is up to the caller, and a repaired frame never proves an address.

/// The Mode S generator polynomial (ICAO Annex 10, Volume IV) without its leading `x^24`.
pub const GENERATOR: u32 = 0xFF_F409;

/// Bits in a long frame. Bit positions in this module count from 0, the first bit on the air.
pub const LONG_BITS: usize = 112;

const MASK: u32 = 0xFF_FFFF;

/// The two lengths of a Mode S frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Length {
    /// 56 bits, for downlink formats 0 to 15.
    Short,
    /// 112 bits, for downlink formats 16 to 31.
    Long,
}

impl Length {
    /// The length that belongs to a downlink format.
    pub const fn of_format(format: u8) -> Self {
        if format < 16 {
            Self::Short
        } else {
            Self::Long
        }
    }

    /// Number of bits.
    pub const fn bits(self) -> usize {
        match self {
            Self::Short => 56,
            Self::Long => LONG_BITS,
        }
    }

    /// Number of bytes.
    pub const fn bytes(self) -> usize {
        self.bits() / 8
    }
}

/// The downlink format: the first five bits of a frame.
pub fn format(frame: &[u8]) -> u8 {
    frame.first().map_or(0, |byte| byte >> 3)
}

/// The address in bits 9 to 32. Only DF 11, 17 and 18 carry one there.
pub fn announced_address(frame: &[u8]) -> u32 {
    frame.iter().skip(1).take(3).fold(0, |address, &byte| address << 8 | u32::from(byte))
}

const fn shift_out_byte(mut register: u32) -> u32 {
    let mut bit = 0;
    while bit < 8 {
        register = if register & 0x80_0000 != 0 { register << 1 ^ GENERATOR } else { register << 1 } & MASK;
        bit += 1;
    }
    register
}

/// What each value of the topmost byte adds to the remainder.
const TABLE: [u32; 256] = {
    let mut table = [0; 256];
    let mut byte = 0;
    while byte < 256 {
        table[byte] = shift_out_byte((byte as u32) << 16);
        byte += 1;
    }
    table
};

fn remainder(data: &[u8]) -> u32 {
    data.iter().fold(0, |rest, &byte| (rest << 8 ^ TABLE[(rest >> 16) as usize ^ usize::from(byte)]) & MASK)
}

/// The parity of a frame calculated again, XORed with the parity it was received with.
///
/// `frame` is a whole frame, 7 or 14 bytes with the parity in the last three.
pub fn residual(frame: &[u8]) -> u32 {
    let (data, parity) = frame.split_at(frame.len().saturating_sub(3));
    remainder(data) ^ parity.iter().fold(0, |value, &byte| value << 8 | u32::from(byte))
}

/// Writes the parity into the last three bytes, XORed with `overlay` (see the table above).
pub fn seal(frame: &mut [u8], overlay: u32) {
    let (data, parity) = frame.split_at_mut(frame.len().saturating_sub(3));
    let value = (remainder(data) ^ overlay) & MASK;
    parity.copy_from_slice(&value.to_be_bytes()[4 - parity.len()..]);
}

/// What the parity of a frame says about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Parity {
    /// All 24 check bits are right: DF 17 or 18, or a DF 11 that names no radar.
    Whole,
    /// DF 11, the answer to the radar with this code (1 to 127). Only 17 check bits stand behind
    /// it: a wrong bit among the last seven just looks like another radar.
    Interrogator(u8),
    /// DF 0, 4, 5, 16, 20 or 21, which leads to this address. Proves nothing by itself.
    Address(u32),
    /// DF 11, 17 or 18 with wrong bits. Holds the residual, for [`Repairs::find`].
    Damaged(u32),
    /// A format this decoder has no parity rule for.
    Unsupported,
}

/// Checks a frame by the rule of its format.
pub fn check(frame: &[u8]) -> Parity {
    let format = format(frame);
    if frame.len() != Length::of_format(format).bytes() {
        return Parity::Unsupported;
    }
    let residual = residual(frame);
    match (format, residual) {
        (11 | 17 | 18, 0) => Parity::Whole,
        (11, 1..=127) => Parity::Interrogator(residual as u8),
        (11 | 17 | 18, _) => Parity::Damaged(residual),
        (0 | 4 | 5 | 16 | 20 | 21, _) => Parity::Address(residual),
        _ => Parity::Unsupported,
    }
}

/// One or two wrong bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Repair {
    first: u8,
    second: Option<u8>,
}

impl Repair {
    /// How many bits are wrong, 1 or 2.
    pub fn count(self) -> usize {
        1 + usize::from(self.second.is_some())
    }

    /// Positions of the wrong bits.
    pub fn bits(self) -> impl Iterator<Item = usize> {
        std::iter::once(self.first).chain(self.second).map(usize::from)
    }

    /// Turns the wrong bits around.
    pub fn apply(self, frame: &mut [u8]) {
        for bit in self.bits() {
            frame[bit / 8] ^= 0x80 >> (bit % 8);
        }
    }
}

/// Every residual that one or two wrong bits can leave, and the bits that leave it.
///
/// One table serves both lengths: a short frame behaves like the last 56 bits of a long one. With
/// two bits it holds 6,328 entries in 51 kB.
pub struct Repairs {
    /// Sorted: residual (24 bits), first bit (7 bits), second bit or [`NO_BIT`] (7 bits).
    entries: Box<[u64]>,
}

const NO_BIT: u64 = 127;

impl Repairs {
    /// Builds the table for up to `most` wrong bits. More than two are not supported, 0 turns repair off.
    pub fn new(most: usize) -> Self {
        // One wrong bit leaves the remainder of a frame in which only this bit is set.
        let single: [u32; LONG_BITS] = std::array::from_fn(|bit| {
            let mut frame = [0; LONG_BITS / 8];
            frame[bit / 8] = 0x80 >> (bit % 8);
            residual(&frame)
        });
        let entry = |residual: u32, first: usize, second: u64| u64::from(residual) << 14 | (first as u64) << 7 | second;
        let mut entries = Vec::with_capacity(LONG_BITS * (LONG_BITS + 1) / 2);
        for first in 0..LONG_BITS {
            if most >= 1 {
                entries.push(entry(single[first], first, NO_BIT));
            }
            if most >= 2 {
                entries.extend((first + 1..LONG_BITS).map(|second| entry(single[first] ^ single[second], first, second as u64)));
            }
        }
        entries.sort_unstable();
        Self { entries: entries.into_boxed_slice() }
    }

    /// The one or two bits that explain a residual, if there are any.
    ///
    /// Only for formats whose residual should be 0. For DF 11 that means assuming that no radar asked.
    pub fn find(&self, residual: u32, length: Length) -> Option<Repair> {
        let at = self.entries.partition_point(|entry| entry >> 14 < u64::from(residual));
        let entry = *self.entries.get(at).filter(|entry| *entry >> 14 == u64::from(residual))?;
        let before = (LONG_BITS - length.bits()) as u8;
        let second = entry & 127;
        Some(Repair {
            first: ((entry >> 7 & 127) as u8).checked_sub(before)?,
            second: (second != NO_BIT).then_some((second as u8).wrapping_sub(before)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(hex: &str) -> Vec<u8> {
        (0..hex.len()).step_by(2).map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap()).collect()
    }

    /// The division as the standard describes it, bit by bit. Slow, and shares nothing with the code above.
    fn long_division(frame: &[u8]) -> u32 {
        let mut value = frame.iter().fold(0u128, |value, &byte| value << 8 | u128::from(byte));
        for bit in (24..frame.len() * 8).rev() {
            if value >> bit & 1 == 1 {
                value ^= 0x1FF_F409 << (bit - 24);
            }
        }
        value as u32
    }

    /// Real frames from public teaching material on ADS-B, with the address each one is known to belong to.
    const WHOLE: [(&str, u32); 8] = [
        ("8D406B902015A678D4D220AA4BDA", 0x406B90),
        ("8D4840D6202CC371C32CE0576098", 0x4840D6),
        ("8D40621D58C382D690C8AC2863A7", 0x40621D),
        ("8D40621D58C386435CC412692AD6", 0x40621D),
        ("8D485020994409940838175B284F", 0x485020),
        ("8DA05F219B06B6AF189400CBC33F", 0xA05F21),
        ("8C4841753A9A153237AEF0F275BE", 0x484175),
        ("8D06A15358BF17FF7D4A84B47B95", 0x06A153),
    ];

    #[test]
    fn known_extended_squitters_are_whole() {
        for (hex, address) in WHOLE {
            let frame = frame(hex);
            assert_eq!(residual(&frame), 0, "{hex}");
            assert_eq!(check(&frame), Parity::Whole, "{hex}");
            assert_eq!(announced_address(&frame), address, "{hex}");
        }
    }

    #[test]
    fn known_comm_b_replies_lead_to_their_address() {
        for (hex, format_expected, address) in [
            ("A0001839CA3800315800007448D9", 20, 0x400940),
            ("A000139381951536E024D4CCF6B5", 20, 0x3C4DD2),
            ("A000029CFFBAA11E2004727281F1", 20, 0x4243D0),
        ] {
            let frame = frame(hex);
            assert_eq!(format(&frame), format_expected, "{hex}");
            assert_eq!(check(&frame), Parity::Address(address), "{hex}");
        }
    }

    #[test]
    fn known_all_call_reply_names_its_radar() {
        // A reply to a radar with the surveillance identifier 6: code label 1, code 6.
        let frame = frame("5D484FDEA248F5");
        assert_eq!(check(&frame), Parity::Interrogator(0x16));
        assert_eq!(announced_address(&frame), 0x484FDE);
    }

    #[test]
    fn table_agrees_with_long_division() {
        let mut random = crate::synth::Random::new(1);
        for round in 0..20_000 {
            let length = if round % 2 == 0 { Length::Short } else { Length::Long };
            let frame: Vec<u8> = (0..length.bytes()).map(|_| random.bits() as u8).collect();
            assert_eq!(residual(&frame), long_division(&frame), "{frame:02X?}");
        }
    }

    #[test]
    fn sealed_frames_are_whole_in_every_supported_format() {
        let address = 0x4B_18FE;
        for format in 0..32 {
            let mut frame = vec![0x5A; Length::of_format(format).bytes()];
            frame[0] = format << 3 | 5;
            let (overlay, expected) = match format {
                17 | 18 => (0, Parity::Whole),
                11 => (0x2B, Parity::Interrogator(0x2B)),
                0 | 4 | 5 | 16 | 20 | 21 => (address, Parity::Address(address)),
                _ => (0, Parity::Unsupported),
            };
            seal(&mut frame, overlay);
            assert_eq!(check(&frame), expected, "DF {format}");
        }
    }

    #[test]
    fn length_must_fit_the_format() {
        assert_eq!(check(&frame("8D406B902015A6")), Parity::Unsupported);
        assert_eq!(check(&[0; 14]), Parity::Unsupported);
        assert_eq!(check(&[]), Parity::Unsupported);
    }

    /// Damages every one and every two bits of a frame and expects the original back.
    fn repairs_everything_up_to_two_bits(hex: &str) {
        let original = frame(hex);
        let bits = original.len() * 8;
        let length = if bits == LONG_BITS { Length::Long } else { Length::Short };
        let repairs = Repairs::new(2);
        let mut tried = 0;
        for first in 0..bits {
            for second in first..bits {
                let mut damaged = original.clone();
                damaged[first / 8] ^= 0x80 >> (first % 8);
                if second != first {
                    damaged[second / 8] ^= 0x80 >> (second % 8);
                }
                let repair = repairs.find(residual(&damaged), length).expect("a repair");
                assert_eq!(repair.count(), if first == second { 1 } else { 2 });
                repair.apply(&mut damaged);
                assert_eq!(damaged, original, "bits {first} and {second}");
                tried += 1;
            }
        }
        assert_eq!(tried, bits * (bits + 1) / 2);
    }

    #[test]
    fn every_one_and_two_bit_error_of_a_long_frame_is_repaired() {
        repairs_everything_up_to_two_bits("8D40621D58C382D690C8AC2863A7");
    }

    #[test]
    fn every_one_and_two_bit_error_of_a_short_frame_is_repaired() {
        let mut squitter = frame("5D484FDEA248F5");
        seal(&mut squitter, 0);
        let hex: String = squitter.iter().map(|byte| format!("{byte:02X}")).collect();
        repairs_everything_up_to_two_bits(&hex);
    }

    #[test]
    fn three_wrong_bits_are_never_taken_for_less() {
        let repairs = Repairs::new(2);
        let single: Vec<u32> = (0..LONG_BITS)
            .map(|bit| {
                let mut frame = [0; 14];
                frame[bit / 8] = 0x80 >> (bit % 8);
                residual(&frame)
            })
            .collect();
        for a in 0..LONG_BITS {
            for b in a + 1..LONG_BITS {
                for c in b + 1..LONG_BITS {
                    assert_eq!(repairs.find(single[a] ^ single[b] ^ single[c], Length::Long), None, "bits {a}, {b}, {c}");
                }
            }
        }
    }

    #[test]
    fn repair_is_no_proof() {
        // Random frames: 6,328 of 2^24 residuals have a "repair", one in 2,651.
        let repairs = Repairs::new(2);
        let mut random = crate::synth::Random::new(2);
        let rounds = 4_000_000;
        let found = (0..rounds).filter(|_| repairs.find(random.bits() as u32 & MASK, Length::Long).is_some()).count();
        let expected = f64::from(rounds) * 6_328.0 / 16_777_216.0;
        assert!((found as f64 - expected).abs() < 5.0 * expected.sqrt(), "{found} instead of about {expected:.0}");
    }

    #[test]
    fn a_smaller_table_repairs_less() {
        let mut damaged = frame("8D40621D58C382D690C8AC2863A7");
        damaged[5] ^= 0x10;
        let one = residual(&damaged);
        damaged[9] ^= 0x01;
        let two = residual(&damaged);
        assert!(Repairs::new(0).find(one, Length::Long).is_none());
        assert!(Repairs::new(1).find(one, Length::Long).is_some());
        assert!(Repairs::new(1).find(two, Length::Long).is_none());
        assert!(Repairs::new(2).find(two, Length::Long).is_some());
    }

    #[test]
    fn bits_outside_a_short_frame_are_not_repaired() {
        // This residual belongs to the first bit of a long frame. A short frame has no such bit.
        let mut frame = [0; 14];
        frame[0] = 0x80;
        assert!(Repairs::new(2).find(residual(&frame), Length::Long).is_some());
        assert!(Repairs::new(2).find(residual(&frame), Length::Short).is_none());
    }

    #[test]
    fn an_all_call_reply_cannot_show_errors_in_its_last_seven_bits() {
        let whole = frame("5D484FDEA248F5");
        for bit in 0..56 {
            let mut damaged = whole.clone();
            damaged[bit / 8] ^= 0x80 >> (bit % 8);
            let seen = matches!(check(&damaged), Parity::Damaged(_));
            // Damage to the format itself makes it another format, which is not what this test is about.
            if bit >= 5 {
                assert_eq!(seen, bit < 49, "bit {bit}");
            }
        }
    }
}
