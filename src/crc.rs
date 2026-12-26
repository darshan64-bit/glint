// SPDX-FileCopyrightText: 2026 darshan64-bit
// SPDX-License-Identifier: MIT

//! Parity of Mode S frames: the 24-bit CRC, and the repair of up to three wrong bits.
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
//! Every wrong bit changes the residual in its own way, and several of them leave the XOR of what each one leaves.
//! So a damaged frame can be repaired by looking for the bits that turn its residual into one that is right. The
//! code has a minimum distance of 6: one or two wrong bits are never mistaken for others, however they lie.
//!
//! But with three bits to choose there is a way to "repair" one of 72 random frames, and a decoder looks at
//! thousands of candidates per second. What helps is that the receiver knows how clearly it has heard each bit.
//! [`repair`] only tries the most doubtful ones, and fewer the more residuals would be right. That leaves one of
//! 50,000 random frames. And whether to believe the result is still up to the caller: a repaired frame never
//! proves an address.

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
    /// DF 11, 17 or 18 with wrong bits. Holds the residual, for [`repair`].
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

/// The residual that each single wrong bit leaves in a long frame. The bits of a short frame behave like the last 56.
const TRACES: [u32; LONG_BITS] = {
    let (mut traces, mut bit, mut trace) = ([0; LONG_BITS], LONG_BITS, 1);
    while bit > 0 {
        bit -= 1;
        traces[bit] = trace;
        trace = if trace & 0x80_0000 != 0 { trace << 1 ^ GENERATOR } else { trace << 1 } & MASK;
    }
    traces
};

/// Up to so many wrong bits can be repaired.
pub const MOST_REPAIRED: usize = 3;

/// The wrong bits of a frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Repair {
    bits: [u8; MOST_REPAIRED],
    count: usize,
    /// How doubtful these bits are in all.
    pub doubt: f32,
}

impl Repair {
    /// How many bits are wrong.
    pub fn count(&self) -> usize {
        self.count
    }

    /// Positions of the wrong bits.
    pub fn bits(&self) -> impl Iterator<Item = usize> + '_ {
        self.bits[..self.count].iter().map(|&bit| usize::from(bit))
    }

    /// Turns the wrong bits around.
    pub fn apply(&self, frame: &mut [u8]) {
        for bit in self.bits() {
            frame[bit / 8] ^= 0x80 >> (bit % 8);
        }
    }
}

/// So many sets of bits may be more likely than the one that is chosen, or as likely, if one residual is right. If
/// several are right, the chance of a mistake grows, so it is divided by their number. This way 336 of 2^24 random
/// frames are repaired by mistake, and at most another 112 because any single bit may be wrong.
const TRIES: usize = 3 * LONG_BITS;
/// Never more bits than that are taken into account.
const DOUBTFUL: usize = 16;

/// Looks for the most likely one, two or three wrong bits that explain why the residual of a frame is not right.
///
/// `doubts` holds for every bit of the frame how much less likely it is the other way round, as a logarithm: small
/// for a doubtful bit, infinite for one that must stay as it is. `right` holds all residuals that would be right, in
/// ascending order: 0, or the codes of known radars, or the addresses of known aircraft. Up to `most` bits are
/// turned around. If only one residual is right, a single wrong bit may look as clear as it likes: then something
/// much louder was in its place.
pub fn repair(residual: u32, doubts: &[f32], right: &[u32], most: usize) -> Option<Repair> {
    let tries = TRIES.checked_div(right.len())?;
    let most = most.min(MOST_REPAIRED);
    if tries == 0 || most == 0 {
        return None;
    }
    if let [right] = right {
        // No two or three other wrong bits leave the same residual as a single one.
        let traces = &TRACES[LONG_BITS - doubts.len()..];
        if let Some(bit) = (0..doubts.len()).find(|&bit| residual ^ right == traces[bit] && doubts[bit] < f32::INFINITY) {
            return Some(Repair { bits: [bit as u8, 0, 0], count: 1, doubt: doubts[bit] });
        }
    }
    // Among the most doubtful bits, enough of them for twice as many sets: the order depends on the doubts.
    let sets = |bits: usize| bits + bits * (bits - 1) / 2 + bits * (bits - 1) * (bits - 2) / 6;
    let count = (2..DOUBTFUL).find(|&bits| sets(bits) >= 2 * tries).unwrap_or(DOUBTFUL);
    let mut worst = [(f32::INFINITY, 0); DOUBTFUL];
    for (bit, &doubt) in doubts.iter().enumerate() {
        if doubt < worst[count - 1].0 {
            let mut place = count - 1;
            while place > 0 && worst[place - 1].0 > doubt {
                worst[place] = worst[place - 1];
                place -= 1;
            }
            worst[place] = (doubt, bit);
        }
    }
    let worst = &worst[..worst.partition_point(|bit| bit.0 < f32::INFINITY)];
    let traces = worst.iter().map(|&(_, bit)| TRACES[LONG_BITS - doubts.len() + bit]);
    let mut trace = [0; DOUBTFUL];
    trace.iter_mut().zip(traces).for_each(|(trace, one)| *trace = one);
    let trace = &trace[..worst.len()];

    // Nearly all residuals are sorted out by their last six bits.
    let filter = |values: &[u32]| values.iter().fold(0_u64, |filter, value| filter | 1 << (value & 63));
    let passes = |filter: u64, residual: u32| filter >> (residual & 63) & 1 == 1;
    let right_ones = filter(right);
    let is_right = |residual: u32| passes(right_ones, residual) && right.binary_search(&residual).is_ok();
    let mut best = Repair { bits: [0; MOST_REPAIRED], count: 0, doubt: f32::INFINITY };
    let mut consider = |places: &[usize]| {
        let doubt = places.iter().map(|&place| worst[place].0).sum();
        if doubt < best.doubt {
            (best.count, best.doubt) = (places.len(), doubt);
            best.bits.iter_mut().zip(places).for_each(|(bit, &place)| *bit = worst[place].1 as u8);
        }
    };
    // If only one residual is right, which means more sets than otherwise, only a few traces can lead there.
    let single = if let [right] = right { Some((right, filter(trace))) } else { None };
    for (a, one) in trace.iter().enumerate() {
        let residual = residual ^ one;
        if is_right(residual) {
            consider(&[a]);
        }
        if most < 2 {
            continue;
        }
        for (b, two) in trace.iter().enumerate().skip(a + 1) {
            let residual = residual ^ two;
            if is_right(residual) {
                consider(&[a, b]);
            }
            if most < 3 || single.is_some_and(|(right, traces)| !passes(traces, residual ^ right)) {
                continue;
            }
            for (c, three) in trace.iter().enumerate().skip(b + 1) {
                if is_right(residual ^ three) {
                    consider(&[a, b, c]);
                }
            }
        }
    }
    (best.count > 0 && ways(doubts, best.doubt, most, tries) <= tries).then_some(best)
}

/// In how many ways up to `most` bits can be turned around for no more doubt than `doubt`. Does not count far beyond
/// `enough`.
fn ways(doubts: &[f32], doubt: f32, most: usize, enough: usize) -> usize {
    let mut sorted = [f32::INFINITY; LONG_BITS];
    sorted[..doubts.len()].copy_from_slice(doubts);
    sorted.sort_unstable_by(f32::total_cmp);
    let up_to = |from: usize, doubt: f32| sorted[from..].partition_point(|&other| other <= doubt);
    let single = up_to(0, doubt);
    let mut count = single;
    for a in 0..if most >= 2 { single } else { 0 } {
        let left = doubt - sorted[a];
        let pairs = up_to(a + 1, left);
        count += pairs;
        if most >= 3 {
            count += (a + 1..=a + pairs).map(|b| up_to(b + 1, left - sorted[b])).sum::<usize>();
        }
        if count > enough {
            break;
        }
    }
    count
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

    /// Doubts of a frame in which these bits are the most doubtful ones, by a lot, and the others all different.
    fn doubts(length: usize, wrong: &[usize]) -> Vec<f32> {
        (0..length).map(|bit| if wrong.contains(&bit) { 1.0 + bit as f32 / 1000.0 } else { 20.0 + bit as f32 / 10.0 }).collect()
    }

    fn turn_around(frame: &mut [u8], bits: &[usize]) {
        bits.iter().for_each(|&bit| frame[bit / 8] ^= 0x80 >> (bit % 8));
    }

    #[test]
    fn every_pattern_of_up_to_three_wrong_bits_is_repaired() {
        let mut short = frame("5D484FDEA248F5");
        seal(&mut short, 0);
        for original in [frame("8D40621D58C382D690C8AC2863A7"), short] {
            let bits = 8 * original.len();
            let mut tried = 0;
            for a in 0..bits {
                for b in a..bits {
                    // Three bits only in some of the many ways.
                    for c in std::iter::once(b).chain((b + 1..bits).step_by(17).filter(|_| b > a)) {
                        let mut wrong = vec![a, b, c];
                        wrong.dedup();
                        let mut damaged = original.clone();
                        turn_around(&mut damaged, &wrong);
                        let repair = repair(residual(&damaged), &doubts(bits, &wrong), &[0], 3).expect("a repair");
                        assert_eq!((repair.count(), repair.bits().collect::<Vec<_>>()), (wrong.len(), wrong));
                        repair.apply(&mut damaged);
                        assert_eq!(damaged, original);
                        tried += 1;
                    }
                }
            }
            assert!(tried > bits * (bits + 1) / 2);
        }
    }

    #[test]
    fn one_or_two_wrong_bits_are_never_taken_for_others() {
        // The residuals of one and two wrong bits all differ, and those of three differ from all of them.
        let mut seen: Vec<u32> = TRACES.to_vec();
        seen.extend((0..LONG_BITS).flat_map(|a| (0..a).map(move |b| TRACES[a] ^ TRACES[b])));
        seen.sort_unstable();
        assert_eq!(seen.len(), 6_328);
        assert!(seen.windows(2).all(|two| two[0] < two[1]) && seen[0] > 0);
        for (a, b, c) in (0..LONG_BITS).flat_map(|a| (0..a).flat_map(move |b| (0..b).map(move |c| (a, b, c)))) {
            assert!(seen.binary_search(&(TRACES[a] ^ TRACES[b] ^ TRACES[c])).is_err(), "bits {a}, {b}, {c}");
        }
    }

    #[test]
    fn a_repair_may_lead_to_an_address() {
        // Surveillance replies of an aircraft that is known, with one to three wrong bits.
        let mut random = crate::synth::Random::new(3);
        let mut known: Vec<u32> = (0..20).map(|_| random.bits() as u32 & MASK).collect();
        known.sort_unstable();
        for round in 0..2000 {
            let mut original = vec![0; if round % 2 == 0 { 7 } else { 14 }];
            original.fill_with(|| random.bits() as u8);
            seal(&mut original, known[round % 20]);
            let mut damaged = original.clone();
            let mut wrong: Vec<usize> = (0..1 + round % 3).map(|_| random.bits() as usize % (8 * original.len())).collect();
            wrong.sort_unstable();
            wrong.dedup();
            turn_around(&mut damaged, &wrong);
            let doubts = doubts(8 * original.len(), &wrong);
            repair(residual(&damaged), &doubts, &known, 3).expect("a repair").apply(&mut damaged);
            assert_eq!(damaged, original, "bits {wrong:?}");
            // An address that is not known does not help, and nothing helps if too many are known.
            turn_around(&mut damaged, &wrong);
            assert_eq!(repair(residual(&damaged), &doubts, &[1, 2, 3], 3), None);
            assert_eq!(repair(residual(&damaged), &doubts, &vec![0; 337], 3), None);
        }
    }

    #[test]
    fn repairs_are_seldom_mistakes() {
        // Random frames, in which the doubts are spread as in noise. No more than 336 of 2^24 may be "repaired", and
        // that whatever number of residuals is right. If it is only one, any single bit may be wrong as well.
        let mut random = crate::synth::Random::new(2);
        for number in [1, 5, 40] {
            let rounds = 800_000;
            let found = (0..rounds)
                .filter(|_| {
                    let doubts: [f32; LONG_BITS] = std::array::from_fn(|_| (8.0 * random.fraction()) as f32);
                    // Any set of values will do.
                    let first = random.bits() as u32 & 0xFF_0000;
                    let right: Vec<u32> = (0..number).map(|index| first + 1009 * index).collect();
                    repair(random.bits() as u32 & MASK, &doubts, &right, 3).is_some()
                })
                .count();
            let tries = TRIES + if number == 1 { LONG_BITS } else { 0 };
            let most = f64::from(rounds) * tries as f64 / 16_777_216.0;
            assert!((found as f64) < most + 4.0 * most.sqrt(), "{found} instead of {most:.0} at most with {number}");
            assert!(found as f64 > 0.3 * most, "only {found} with {number}: it could look further");
        }
    }

    #[test]
    fn only_so_many_bits_as_wished() {
        let original = frame("8D40621D58C382D690C8AC2863A7");
        for wrong in [vec![40], vec![40, 77], vec![3, 40, 77]] {
            let mut damaged = original.clone();
            turn_around(&mut damaged, &wrong);
            for most in 0..=3 {
                assert_eq!(repair(residual(&damaged), &doubts(112, &wrong), &[0], most).is_some(), most >= wrong.len(), "{wrong:?} {most}");
            }
        }
    }

    #[test]
    fn a_repair_of_clear_bits_is_refused() {
        // Two wrong bits that look right, while 30 others are doubtful. A single one is something else.
        let mut damaged = frame("8D40621D58C382D690C8AC2863A7");
        turn_around(&mut damaged, &[50, 90]);
        let clear: Vec<f32> = (0..112).map(|bit| if (10..40).contains(&bit) { 2.0 } else { 15.0 }).collect();
        assert_eq!(repair(residual(&damaged), &clear, &[0], 3), None);
        turn_around(&mut damaged, &[90]);
        assert_eq!(repair(residual(&damaged), &clear, &[0], 3).map(|repair| repair.bits().collect()), Some(vec![50]));
        assert_eq!(repair(residual(&damaged), &clear, &[0, 1], 3), None);
        turn_around(&mut damaged, &[90]);
        // A bit that must stay as it is does not come into question.
        let mut fixed = doubts(112, &[50, 90]);
        assert!(repair(residual(&damaged), &fixed, &[0], 3).is_some());
        fixed[50] = f32::INFINITY;
        assert_eq!(repair(residual(&damaged), &fixed, &[0], 3), None);
    }

    #[test]
    fn ways_are_counted() {
        let mut random = crate::synth::Random::new(15);
        for round in 0..30 {
            let doubts: Vec<f32> = (0..if round % 2 == 0 { 112 } else { 56 }).map(|_| (30.0 * random.fraction()) as f32).collect();
            for doubt in [0.0, 1.0, 5.0, 11.0] {
                let sets = |most: usize| {
                    let (mut count, bits) = (0, doubts.len());
                    for a in 0..bits {
                        count += usize::from(doubts[a] <= doubt);
                        for b in (a + 1..bits).filter(|_| most >= 2) {
                            count += usize::from(doubts[a] + doubts[b] <= doubt);
                            count += if most >= 3 { (b + 1..bits).filter(|&c| doubts[a] + doubts[b] + doubts[c] <= doubt).count() } else { 0 };
                        }
                    }
                    count
                };
                for most in 1..=3 {
                    let (counted, right) = (ways(&doubts, doubt, most, usize::MAX), sets(most));
                    // Sums that are equal but for the last digit may fall on either side.
                    assert!(counted.abs_diff(right) <= right / 1000, "{counted} instead of {right}");
                }
            }
        }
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
