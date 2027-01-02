// SPDX-FileCopyrightText: 2026 darshan64-bit
// SPDX-License-Identifier: MIT

//! From IQ samples to frames.
//!
//! # The signal
//!
//! A Mode S transmission is a row of pulses, half a microsecond long each. It opens with a fixed
//! preamble: pulses at 0, 1, 3.5 and 4.5 µs, then silence. From 8 µs on every microsecond is a bit:
//! a 1 has its pulse in the first half, a 0 in the second half.
//!
//! An RTL-SDR stick delivers 2.4 samples per microsecond, so hardly anything falls on whole samples:
//! a pulse is 1.2 samples long, a bit 2.4. Times are therefore counted in *ticks* of 12 MHz. In
//! ticks everything is a whole number: sample 5, pulse 6, bit 12, preamble 96. Where in a sample
//! something starts (0 to 4 ticks) is its *phase*.
//!
//! # The way of a frame
//!
//! 1. [`magnitudes`]: I and Q become the strength of the signal.
//! 2. `NoiseFloor`: the weakest eighth of the last 7 ms tells how strong the noise is at its quietest.
//! 3. `Preambles`: for all five phases of every sample, do four pulses stand out from the noise and
//!    from the silence around them? Is there anything behind them? In a short pause of strong noise it is
//!    enough to stand out clearly from that silence.
//! 4. `Matcher`: when exactly does the frame begin, and is it one at all? Noise can get stronger from one
//!    moment to the next, near a mobile phone tower for example, and then everything stands out. So this
//!    step does not ask how strong something is, but how much of the energy in 40 bits the pulses explain.
//! 5. `Reading`: the bits. A sample on the border of two bits belongs to both, so bits are not
//!    decided one by one: of all possible rows of bits, the one is chosen that explains the samples
//!    best (maximum likelihood, found with a two-state Viterbi search). The score is a logarithm of
//!    probabilities: how much better this row of pulses explains the samples than noise alone.
//! 6. `Carrier`: if the parity is wrong, the frame is read again, this time not from magnitudes but
//!    along the direction in which the carrier points. That leaves out half of the noise, which is
//!    worth 1 to 2 dB. The first reading has to come before it: only where the pulses are, wrong
//!    ones included, can the carrier be followed.
//! 7. `NoiseAlong`: what the pulses of the first reading do not explain is noise. So before a frame is read
//!    again, this tells how strong the noise was in each part of it. Bits that were hit by something else then
//!    count as doubtful, however clear they look.
//! 8. Parity. The scores tell for every bit how much worse its opposite would fit. A damaged frame is
//!    repaired if one wrong bit or up to three of the most doubtful ones explain the damage, see
//!    [`crc::repair`]. Formats that carry an address in the parity are repaired, too: there it has to lead to
//!    an aircraft that is known.

use crate::crc::{self, Length, Parity, LONG_BITS, MOST_REPAIRED};
use std::f32::consts::FRAC_PI_2;

/// Samples per second this module works with.
pub const SAMPLE_RATE: u32 = 2_400_000;
/// Ticks per second of the clock that [`Frame::tick`] counts.
pub const CLOCK_RATE: u32 = 12_000_000;

/// Ticks per sample, per pulse, per bit and in the preamble.
const SAMPLE: usize = 5;
const PULSE: usize = 6;
const BIT: usize = 12;
const PREAMBLE: usize = 96;
/// When the four pulses of the preamble begin.
const PREAMBLE_PULSES: [usize; 4] = [0, 12, 42, 54];
/// The first bits of a frame: the format. And the last ones: the parity, in most formats mixed with the address.
const FORMAT_BITS: usize = 5;
const ADDRESS_BITS: usize = 24;

/// Samples that are searched for preambles in one go.
const BLOCK: usize = 1024;
/// Samples kept from before the block, to see whether its first strength is a peak, and how strong the noise is
/// before it.
const HEAD: usize = 66;
/// Samples needed behind the block, so that a long frame starting in its last sample is complete.
const TAIL: usize = (PREAMBLE + BIT * LONG_BITS) / SAMPLE + 6;

/// The least part of the energy that the pulses of a frame must explain, see [`explained`]: in its first 40 and 56
/// bits, and in the whole of it. In noise it is about 0.70, however strong the noise is. The more bits, the less it
/// scatters. The limits were found with 10 minutes from an antenna near a mobile phone tower: of 100 places that look
/// like a frame but are none, they leave 1, 0.2 and 0.1. Of the messages that can be read, one in 150 is lost.
const EXPLAINED: [f32; 3] = [0.745, 0.76, 0.765];
/// So many bits tell a transmission that goes on from silence.
const ENOUGH_BITS: usize = 8;

/// Where a repair leads to a known address or radar, the bits must not be less doubtful than this in all: the natural
/// logarithm of how many times less likely they are the other way round. A frame that arrived clearly from an aircraft
/// that is not known yet shall not be bent until it fits to another one with a similar address.
const MOST_DOUBT: f32 = 10.0;

/// Magnitude of the smallest step of I or Q (which is half a step: they lie at ±0.5, ±1.5 ...).
const UNIT: f32 = 181.0;
/// Magnitude of a carrier that just fills the converter.
const FULL_SCALE: f32 = 255.0 * UNIT;

/// The strength of each sample: the length of the vector (I, Q), accurate to 1.2 %. `iq` holds I and Q in turns.
///
/// Between the axes and the diagonals, the length is nearly a straight line in the longer and the shorter one of the
/// two. Two lines with a bend between them come close enough, and need no square root.
pub fn magnitudes(iq: &[u8], out: &mut [u16]) {
    // The converter has no value for zero, its middle lies between 127 and 128.
    let distance = |value: u8| 2 * if value >= 128 { value - 128 } else { 127 - value } + 1;
    for (pair, out) in iq.chunks_exact(2).zip(out) {
        let (i, q) = (distance(pair[0]), distance(pair[1]));
        let (long, short) = (u16::from(i.max(q)), u16::from(i.min(q)));
        *out = (179 * long + 35 * short).max(152 * long + 101 * short);
    }
}

/// Follows the strength of the noise between the transmissions.
struct NoiseFloor {
    /// Mean magnitudes of the last pieces, from 6.8 ms in all.
    pieces: [u16; Self::PIECES],
    seen: usize,
    /// Mean magnitude of the noise when it is quietest.
    mean: f32,
    /// Mean magnitude of the piece in the middle, if those of the last block are put in order.
    usual: f32,
    /// The lowest mean of about the last second. While the noise is strong for long, there are short pauses in it.
    lowest: f32,
    /// The sum of the squares of an eighth of each magnitude, and how many they are.
    received: (u64, u64),
}

impl NoiseFloor {
    const PIECES: usize = 128;
    /// Samples in a piece (13 µs). Short, so that enough pieces fit between the frames in dense traffic.
    const PIECE: usize = 32;
    /// The noise is judged by the piece that is stronger than an eighth of the others.
    const PART: usize = 8;
    /// That piece lies below the mean of the noise: a magnitude spreads by 52 % (Rayleigh), the mean
    /// of 32 by 9.2 %, and an eighth of all values lies more than 1.15 times the spread below the
    /// mean. That is 0.894. A little traffic takes away the strongest pieces and moves it up to 0.90.
    const BIAS: f32 = 0.90;
    /// So much does `lowest` rise with every new mean, 1.7 ms after the last one. In a second it doubles.
    const RISE: f32 = 1.0012;

    fn new() -> Self {
        Self { pieces: [0; Self::PIECES], seen: 0, mean: 0.0, usual: 0.0, lowest: f32::INFINITY, received: (0, 0) }
    }

    /// Takes in one block.
    fn update(&mut self, samples: &[u16]) {
        let before = self.seen;
        // Every fourth piece is enough.
        for piece in samples.chunks_exact(Self::PIECE).step_by(4) {
            let piece: &[u16; Self::PIECE] = piece.try_into().expect("a whole piece");
            self.pieces[self.seen % Self::PIECES] = (Self::sum(piece) / Self::PIECE as u32) as u16;
            self.seen += 1;
            self.received.0 += u64::from(Self::squares(piece));
            self.received.1 += Self::PIECE as u64;
        }
        if self.seen == before {
            return;
        }
        let mut last = [0; BLOCK / Self::PIECE / 4 + 1];
        let last = &mut last[..self.seen - before];
        last.iter_mut().zip(before..).for_each(|(last, index)| *last = self.pieces[index % Self::PIECES]);
        let middle = last.len() / 2;
        self.usual = f32::from(*last.select_nth_unstable(middle).1);
        // The noise does not change from block to block: every fourth is enough, once there are some.
        if self.seen < Self::PIECES || self.seen % 32 == 0 {
            let mut pieces = self.pieces;
            let pieces = &mut pieces[..self.seen.min(Self::PIECES)];
            let part = pieces.len() / Self::PART;
            self.mean = f32::from(*pieces.select_nth_unstable(part).1) / Self::BIAS;
            self.lowest = self.mean.min(self.lowest * Self::RISE).max(1.0);
        }
    }

    fn sum(piece: &[u16; Self::PIECE]) -> u32 {
        piece.iter().map(|&sample| u32::from(sample)).sum()
    }

    /// The sum of the squares of eighths, so that it fits into 32 bits.
    fn squares(piece: &[u16; Self::PIECE]) -> u32 {
        piece.iter().map(|&sample| u32::from(sample / 8).pow(2)).sum()
    }

    /// Mean power of the noise at its quietest.
    fn power(&self) -> f32 {
        noise_power(self.mean)
    }

    /// Mean power of the noise around the preamble that starts with sample 17 of these: before it and in its gaps.
    fn power_around(&self, samples: &[u16; 36]) -> f32 {
        let silent = samples[..16].iter().chain(&samples[22..25]).chain(&samples[30..36]);
        let sum: u32 = silent.map(|&sample| u32::from(sample)).sum();
        noise_power((sum as f32 / 25.0).max(self.lowest))
    }
}

/// Mean power of noise with this mean magnitude, which follows a Rayleigh distribution.
fn noise_power(mean: f32) -> f32 {
    mean * mean * 4.0 / std::f32::consts::PI
}

/// Positions that are searched: the block, and one before and behind it to recognise peaks at its ends.
const PLACES: usize = BLOCK + 2;

/// Searches for preambles.
///
/// This is the step that every single sample goes through, so it has to be quick. Magnitudes are cut to 8 bits, and
/// everything is done with means of two values, for which processors have an instruction that works on 16 at once.
/// The loops are small functions of their own, so that the compiler knows that their arguments do not overlap.
struct Preambles {
    /// Magnitudes in steps of `1 << shift`, from the first sample on that is kept.
    coarse: [u8; Self::SEEN],
    shift: u32,
    /// Means of 4 and of 16 samples, each from this one on.
    four: [u8; Self::SEEN],
    sixteen: [u8; Self::SEEN],
    /// How strong the pulses of a preamble are on average that starts in each sample, for the best of its phases.
    found: [u8; PLACES],
    /// Not 0 where a frame may start.
    marks: [u8; BLOCK],
    /// The same as a list, counted from the start of the block.
    peaks: Vec<usize>,
}

/// The mean of two values, rounded up.
#[inline(always)]
fn mean(a: u8, b: u8) -> u8 {
    ((u16::from(a) + u16::from(b) + 1) >> 1) as u8
}

/// The mean of two values, rounded down. Taking turns between the two avoids that everything grows.
#[inline(always)]
fn lower_mean(a: u8, b: u8) -> u8 {
    ((u16::from(a) + u16::from(b)) >> 1) as u8
}

/// The strength of a pulse that starts at this phase, from the two samples that it touches. They count as much as the
/// pulse covers of them, more or less: with 1, 3/4, 1/2, 1/4 and 0 for the first one instead of 5/6, 4/6, 3/6, 2/6
/// and 1/6, a pulse stands out from the noise nearly as well.
#[inline(always)]
fn single(phase: usize, first: u8, second: u8) -> u8 {
    match phase {
        0 => first,
        1 => lower_mean(first, mean(first, second)),
        2 => mean(first, second),
        3 => lower_mean(second, mean(first, second)),
        _ => second,
    }
}

impl Preambles {
    /// Up to 32 samples of data behind the preamble are looked at, from this one on, counted from its start.
    const DATA: usize = 20;
    /// Before the preamble, 16 samples. The last one of them, just before the start, is left out.
    const BEFORE: usize = 17;
    const SEEN: usize = HEAD - 1 + PLACES + Self::DATA + 32;
    /// So many times stronger than noise must the data be, in which there is a pulse half of the time.
    const DATA_LEVEL: f32 = 1.2;
    /// Pulses that reach this value may be much stronger than the scale: they are looked at again on another one, with
    /// steps that are so many times twice as large.
    const FULL: u8 = 250;
    const COARSER: u32 = 3;

    fn new() -> Self {
        Self { coarse: [0; Self::SEEN], shift: 0, four: [0; Self::SEEN], sixteen: [0; Self::SEEN], found: [0; PLACES], marks: [0; BLOCK], peaks: Vec::with_capacity(BLOCK / 2) }
    }

    /// Finds the places at which a frame may start and fills `peaks` with those of the first `positions` samples of
    /// the block. The pulses of the preamble must be `threshold` times stronger than the noise.
    fn search(&mut self, samples: &[u16], floor: &NoiseFloor, threshold: f32, positions: usize) {
        // Noise at its quietest shall be 16 to 32 steps strong, but during gusts not more than 48 to 96. What is
        // stronger than 255 only counts so much.
        let shift = ((floor.mean / 16.0).max(floor.usual / 48.0) as u32).checked_ilog2().unwrap_or(0);
        self.look(samples, floor, threshold, shift, 0);
        if self.found.iter().fold(0, |most, &found| most.max(found)) >= Self::FULL {
            // Strong pulses do not stand out from something else that is strong, if both are off the scale.
            let mut weak = self.marks;
            for (mark, &found) in weak.iter_mut().zip(&self.found[1..]) {
                *mark &= u8::from(found < Self::FULL);
            }
            self.look(samples, floor, threshold, shift + Self::COARSER, (Self::FULL >> Self::COARSER) - 3);
            self.marks.iter_mut().zip(weak).for_each(|(mark, weak)| *mark |= weak);
        }
        self.peaks.clear();
        for (index, eight) in self.marks.chunks_exact(8).enumerate() {
            // Most of the time there is nothing. A mark is the lowest bit of its byte.
            let mut marks = u64::from_le_bytes(eight.try_into().expect("eight marks"));
            while marks != 0 {
                self.peaks.push(8 * index + marks.trailing_zeros() as usize / 8);
                marks &= marks - 1;
            }
        }
        while self.peaks.last().is_some_and(|&last| last >= positions) {
            self.peaks.pop();
        }
    }

    /// One look at the block, with magnitudes in steps of `1 << shift`. The pulses must be `least` steps strong.
    fn look(&mut self, samples: &[u16], floor: &NoiseFloor, threshold: f32, shift: u32, least: u8) {
        self.shift = shift;
        Self::cut(samples, shift, &mut self.coarse);
        Self::means(&self.coarse, 1, &mut self.four);
        Self::means(&self.four, 4, &mut self.sixteen);
        let from = |sample: usize| Self::from(&self.coarse, sample);
        Self::pulses(&mut self.found, [0, 1, 2, 3, 4, 8, 9, 10, 11, 12].map(from));

        let steps = |magnitude: f32| (magnitude / (1 << shift) as f32).ceil().min(255.0) as u8;
        let limits = [floor.mean, floor.lowest].map(|noise| [steps(noise * threshold).max(least), steps(noise * Self::DATA_LEVEL)]);
        let data = [Self::DATA, Self::DATA + 16].map(|sample| Self::block(&self.sixteen, sample));
        let before = self.sixteen[HEAD - Self::BEFORE..][..BLOCK].try_into().expect("enough samples before the block");
        // The samples 5 to 7 and 13 to 18 are silent whatever the phase. Little of the second pulse reaches into 4.
        let silent = [4, 14].map(|sample| Self::block(&self.four, sample));
        Self::mark(&mut self.marks, &self.found, limits, silent, data, before);
    }

    /// For all places, the value so many samples later.
    fn from(values: &[u8; Self::SEEN], sample: usize) -> &[u8; PLACES] {
        values[HEAD - 1 + sample..][..PLACES].try_into().expect("enough samples behind the block")
    }

    /// The same without the places before and behind the block.
    fn block(values: &[u8; Self::SEEN], sample: usize) -> &[u8; BLOCK] {
        values[HEAD + sample..][..BLOCK].try_into().expect("enough samples behind the block")
    }

    fn cut(samples: &[u16], shift: u32, coarse: &mut [u8; Self::SEEN]) {
        for (coarse, sample) in coarse.iter_mut().zip(samples) {
            *coarse = (sample >> shift).min(255) as u8;
        }
    }

    /// Means of four values each that are `step` apart.
    fn means(values: &[u8; Self::SEEN], step: usize, means: &mut [u8; Self::SEEN]) {
        let [b, c, d] = [1, 2, 3].map(|count| &values[count * step..]);
        for ((((mean_, a), b), c), d) in means.iter_mut().zip(values).zip(b).zip(c).zip(d) {
            *mean_ = lower_mean(mean(*a, *b), mean(*c, *d));
        }
    }

    /// The arrays are the same samples, starting with this one: 0, 1, 2, 3, 4, 8, 9, 10, 11 and 12.
    fn pulses(found: &mut [u8; PLACES], [a, b, c, d, e, i, j, k, l, m]: [&[u8; PLACES]; 10]) {
        for place in 0..PLACES {
            // The pulses begin 0, 12, 42 and 54 ticks after the first one.
            let pulses = |[first, second, third, fourth]: [u8; 4]| lower_mean(mean(first, second), mean(third, fourth));
            let [a, b, c, d, e, i, j, k, l, m] = [a[place], b[place], c[place], d[place], e[place], i[place], j[place], k[place], l[place], m[place]];
            // The phases 1 and 3 are not tried. The next one is never more than a tick away.
            let start = pulses([single(0, a, b), single(2, c, d), single(2, i, j), single(4, k, l)]);
            let middle = pulses([single(2, a, b), single(4, c, d), single(4, i, j), single(1, l, m)]);
            let end = pulses([single(4, a, b), single(1, d, e), single(1, j, k), single(3, l, m)]);
            found[place] = start.max(middle).max(end);
        }
    }

    /// Marks the places at which the pulses stand out from the noise, and more than right before and right behind.
    /// `usual` and `lowest` are the limits for the pulses and for the data, from the noise of the last 7 ms and of the
    /// quietest moments before. The higher ones do not count for what is twice as strong as the silence around it:
    /// noise that comes in gusts has pauses in which messages arrive clearly.
    ///
    /// The noise at its quietest does not say much if it comes in gusts, as it does near mobile phone towers: then
    /// one of 25 samples looks like a preamble. But nearly all gusts last longer than a preamble. So the pulses and
    /// the data have to stand out from what is before the frame and between the pulses as well. If something else is
    /// on the air right before, it is enough to stand out clearly from what is between the pulses.
    ///
    /// The parts of these factors were found with 10 minutes from an antenna. They leave one of 110 samples, and lose
    /// one of 160 messages.
    fn mark(marks: &mut [u8; BLOCK], found: &[u8; PLACES], [usual, lowest]: [[u8; 2]; 2], silent: [&[u8; BLOCK]; 2], data: [&[u8; BLOCK]; 2], before: &[u8; BLOCK]) {
        for (place, mark) in marks.iter_mut().enumerate() {
            // The first place belongs to the sample before the block.
            let [last, here, next] = [found[place], found[place + 1], found[place + 2]];
            let silence = mean(silent[0][place], silent[1][place]);
            let data = mean(data[0][place], data[1][place]);
            let quiet = mean(silence, before[place]);
            // Rounded up, because the values are small.
            let half = |value: u8| mean(value, 0);
            let (quarter, eighth) = (half(half(silence)), half(half(half(silence))));
            let more = silence.saturating_add(quarter);
            let (one_and_a_half, twice) = (quiet.saturating_add(half(quiet)), quiet.saturating_add(quiet));
            let (limit, data_limit) = (usual[0].min(twice).max(lowest[0]), usual[1].min(one_and_a_half).max(lowest[1]));
            // Where even neighbours are too strong to be told apart, all of them count.
            let pulses_needed = limit.max(more).max(last).max(next.saturating_add(1));
            let data_needed = data_limit.max(silence.saturating_add(eighth));
            let both_needed = one_and_a_half.min(more.saturating_add(silence));
            *mark = u8::from(here >= pulses_needed) & u8::from(data >= data_needed) & u8::from(lower_mean(here, data) >= both_needed);
        }
    }
}

/// The two samples a pulse touches when it starts at this phase, and the ticks it lies in each.
const fn pulse(phase: usize) -> [usize; 2] {
    [SAMPLE - phase, PULSE - (SAMPLE - phase)]
}

/// When the pulses of a frame begin, in ticks after `tick`: those of the preamble and of the first `bits` bits.
fn pulses(tick: usize, bytes: &[u8; LONG_BITS / 8], bits: usize) -> impl Iterator<Item = usize> + '_ {
    let one = |bit: usize| bytes[bit / 8] >> (7 - bit % 8) & 1 == 1;
    let data = (0..bits).map(move |bit| PREAMBLE + BIT * bit + if one(bit) { 0 } else { PULSE });
    PREAMBLE_PULSES.into_iter().chain(data).map(move |begin| tick + begin)
}

/// Calls `add` for every sample that is touched by one of these pulses, with the ticks covered in it.
fn covered(pulses: impl Iterator<Item = usize>, mut add: impl FnMut(usize, usize)) {
    // Two pulses in a row may share a sample, which must come once, with the ticks of both.
    let mut open = (0, 0);
    for start in pulses {
        let [first, second] = pulse(start % SAMPLE);
        if open.0 == start / SAMPLE {
            open.1 += first;
        } else {
            if open.1 > 0 {
                add(open.0, open.1);
            }
            open = (start / SAMPLE, first);
        }
        add(open.0, open.1);
        open = (start / SAMPLE + 1, second);
    }
    add(open.0, open.1);
}

/// Squares of the ticks that the pulse of a bit covers in each sample, added up: `[phase][bit before][bit]`.
const COVERED: [[[u32; 2]; 2]; SAMPLE] = {
    let (mut table, mut phase) = ([[[0; 2]; 2]; SAMPLE], 0);
    while phase < SAMPLE {
        // The pulse of a 0 begins six ticks later.
        let ([a, b], [c, d]) = (pulse((phase + PULSE) % SAMPLE), pulse(phase));
        let (zero, one) = ((a * a + b * b) as u32, (c * c + d * d) as u32);
        // After a 0, the pulse of a 1 may begin in the sample in which the last one ended: (x + y)² is
        // 2xy more than x² + y².
        table[phase] = [[zero, one + 2 * (phase * (SAMPLE - phase)) as u32], [zero, one]];
        phase += 1;
    }
    table
};

/// The same for the four pulses of the preamble.
fn covered_by_preamble(tick: usize) -> u32 {
    PREAMBLE_PULSES.iter().map(|begin| COVERED[(tick + begin) % SAMPLE][1][1]).sum()
}

/// Sample and phase one bit later.
#[inline(always)]
fn next_bit(sample: usize, phase: usize) -> (usize, usize) {
    if phase + 2 < SAMPLE { (sample + 2, phase + 2) } else { (sample + 3, phase + 2 - SAMPLE) }
}

/// The pulses of a frame, added up bit by bit.
#[derive(Clone, Copy)]
struct Pulses {
    tick: usize,
    bits: usize,
    /// The magnitudes, each times the ticks that are covered in it.
    sum: u32,
    /// The squares of these ticks.
    covered: u32,
    /// The last bit.
    before: usize,
}

impl Pulses {
    /// Those of the preamble that starts at `tick`.
    fn of_preamble(samples: &[u16], tick: usize) -> Self {
        let sum = PREAMBLE_PULSES.iter().map(|begin| Self::single(samples, (tick + begin) / SAMPLE, (tick + begin) % SAMPLE)).sum();
        Self { tick, bits: 0, sum, covered: covered_by_preamble(tick), before: 1 }
    }

    /// A pulse that starts at this phase of a sample.
    #[inline(always)]
    fn single(samples: &[u16], sample: usize, phase: usize) -> u32 {
        let [first, second] = pulse(phase);
        first as u32 * u32::from(samples[sample]) + second as u32 * u32::from(samples[sample + 1])
    }

    /// Adds those of the next bits, up to so many in all.
    fn add(&mut self, samples: &[u16], bytes: &[u8; LONG_BITS / 8], bits: usize) {
        let start = self.tick + PREAMBLE + BIT * self.bits;
        let (mut sample, mut phase) = (start / SAMPLE, start % SAMPLE);
        for bit in self.bits..bits {
            let one = usize::from(bytes[bit / 8] >> (7 - bit % 8) & 1);
            self.covered += COVERED[phase][self.before][one];
            self.sum += match (one, phase) {
                (1, _) => Self::single(samples, sample, phase),
                (_, 4) => Self::single(samples, sample + 2, 0),
                _ => Self::single(samples, sample + 1, phase + 1),
            };
            self.before = one;
            (sample, phase) = next_bit(sample, phase);
        }
        self.bits = bits;
    }

    /// How much of the energy in the samples of a frame its pulses explain, however strong they are: 1 if there is
    /// nothing else, about 0.7 in noise, because in every bit there is one half that is stronger.
    ///
    /// This is the square of the correlation between the magnitudes and what the pulses should look like.
    fn explain(&self, samples: &[u16]) -> f32 {
        share(self.sum as f32, self.covered, energy(samples, self.tick, self.bits))
    }
}

/// The part of the energy that is explained by pulses which cover so many squared ticks. `sum` adds up the
/// magnitudes, each times the ticks that are covered in it.
fn share(sum: f32, covered: u32, energy: u64) -> f32 {
    sum * sum / (covered as f32 * energy as f32)
}

/// The sum of the powers of all samples of a frame, pulses and pauses.
fn energy(samples: &[u16], tick: usize, bits: usize) -> u64 {
    let range = tick / SAMPLE..(tick + PREAMBLE + BIT * bits) / SAMPLE;
    // Rounded to steps of 16, so that a value fits into 12 bits and the squares of 256 of them into 32.
    let square = |&sample: &u16| {
        let step = (sample + 8) / 16;
        u32::from(step) * u32::from(step)
    };
    256 * samples[range].chunks(256).map(|part| u64::from(part.iter().map(square).sum::<u32>())).sum::<u64>()
}

/// Power of the pulses of a frame, judged by the samples they should be in.
fn power(samples: &[u16], pulses: impl Iterator<Item = usize>, noise: f32) -> f32 {
    // Each sample should have the power noise + covered² * signal. The signal that fits all of them
    // best (least squares) is this.
    let (mut sum, mut share) = (0.0, 0.0);
    covered(pulses, |sample, ticks| {
        // The squares of 0/5, 1/5 and so on.
        let covered = [0.0, 0.04, 0.16, 0.36, 0.64, 1.0][ticks];
        sum += covered * (f32::from(samples[sample]).powi(2) - noise);
        share += covered * covered;
    });
    (sum / share).max(noise)
}

/// The logarithm of the Bessel function I0, which describes the magnitude of a carrier in noise.
struct Bessel([f32; Self::STEPS * Self::END]);

impl Bessel {
    /// Entries per unit, and where the table ends: far beyond everything that a pulse can reach, see
    /// [`Levels::SPREAD`].
    const STEPS: usize = 4;
    const END: usize = 512;

    fn new() -> Self {
        Self(std::array::from_fn(|index| {
            let z = (index as f64 + 0.5) / Self::STEPS as f64;
            if z > 40.0 {
                return (z - (std::f64::consts::TAU * z).ln() / 2.0) as f32;
            }
            // The power series of I0. 100 terms are plenty for z up to 40.
            let (mut sum, mut term) = (1.0, 1.0);
            for k in 1..100 {
                term *= (z / 2.0 / f64::from(k)).powi(2);
                sum += term;
            }
            sum.ln() as f32
        }))
    }

    /// The value for z = `gain * magnitude`. `gain` comes from [`Bessel::gain`].
    #[inline(always)]
    fn ln_i0(&self, gain: u32, magnitude: u16) -> f32 {
        self.0[((gain * u32::from(magnitude)) >> 16).min((Self::STEPS * Self::END - 1) as u32) as usize]
    }

    /// The factor in steps of the table, with 16 binary places.
    fn gain(gain: f32) -> u32 {
        (gain * (Self::STEPS << 16) as f32).min(65_535.0) as u32
    }
}

/// What the pulses of a transmission of a given strength should look like.
struct Levels {
    /// For a sample of which so many ticks are covered by a pulse.
    gain: [f32; SAMPLE + 1],
    cost: [f32; SAMPLE + 1],
    /// `gain` for the table.
    steps: [u32; SAMPLE + 1],
}

impl Levels {
    /// Real pulses are never exactly as strong as expected. This part of their power counts as noise,
    /// which keeps the scores of strong signals sensible.
    const SPREAD: f32 = 0.006;
    /// For a kind of noise that does not occur.
    const NONE: Self = Self { gain: [0.0; SAMPLE + 1], cost: [0.0; SAMPLE + 1], steps: [0; SAMPLE + 1] };

    /// `signal` and `noise` are powers: squares of magnitudes.
    fn new(signal: f32, noise: f32) -> Self {
        let noise = noise + Self::SPREAD * signal;
        let (gain, cost) = (2.0 * signal.sqrt() / noise / SAMPLE as f32, signal / noise / (SAMPLE * SAMPLE) as f32);
        let gain = std::array::from_fn(|ticks| gain * ticks as f32);
        Self { gain, cost: std::array::from_fn(|ticks| cost * (ticks * ticks) as f32), steps: gain.map(Bessel::gain) }
    }

    /// How much better a pulse that covers `ticks` ticks of a sample explains its magnitude than
    /// noise alone, as a natural logarithm.
    ///
    /// The magnitude of a carrier in noise follows a Rice distribution, that of noise alone a Rayleigh
    /// distribution. This is the logarithm of their ratio.
    #[inline(always)]
    fn score(&self, bessel: &Bessel, ticks: usize, magnitude: u16) -> f32 {
        bessel.ln_i0(self.steps[ticks], magnitude) - self.cost[ticks]
    }

    /// The same for the part of a sample that points along the carrier. There the noise follows a normal
    /// distribution, and the logarithm is a straight line.
    #[inline(always)]
    fn score_along(&self, ticks: usize, part: f32) -> f32 {
        self.gain[ticks] * part - self.cost[ticks]
    }
}

/// One frame being read from the samples.
struct Reading {
    /// Score of the best row of bits that ends with a 0, and of the best that ends with a 1.
    score: [f32; 2],
    /// These two rows of bits. The last bit is the lowest one.
    rows: [u128; 2],
    /// How each bit was read.
    steps: [Step; LONG_BITS],
}

/// What is remembered of each bit.
#[derive(Clone, Copy, Default)]
struct Step {
    /// The scores up to this bit, if it is a 0 and if it is a 1.
    score: [f32; 2],
    /// What it adds to the score: `[bit before][bit]`.
    adds: [[f32; 2]; 2],
}

impl Reading {
    fn new() -> Self {
        Self { score: [0.0; 2], rows: [0; 2], steps: [Step::default(); LONG_BITS] }
    }

    /// What a bit adds to the score, `[bit before][bit]`. `at` tells how well a pulse that covers so many
    /// ticks fits a sample. It gets the number of the sample, 0 for the one the bit starts in, and the ticks.
    #[inline(always)]
    fn step(at: impl Fn(usize, usize) -> f32, phase: usize) -> [[f32; 2]; 2] {
        // The samples that belong to this bit alone (or to it and the silent half of a neighbour).
        let (zero, one) = match phase {
            0 => (at(1, 4), at(0, 5) + at(1, 1)),
            1 => (at(1, 3), at(1, 2)),
            2 => (at(1, 2), at(1, 3)),
            3 => (at(1, 1) + at(2, 5), at(1, 4)),
            _ => (at(2, 5), at(1, 5)),
        };
        if phase == 0 {
            return [[zero, one]; 2];
        }
        // The first sample also holds the end of the bit before, which has a pulse there if it was a 0.
        [[zero + at(0, phase), one + at(0, SAMPLE)], [zero, one + at(0, SAMPLE - phase)]]
    }

    /// Reads bits `from..to` of a frame whose preamble starts at `tick`. `from` is 0 or where the last
    /// call ended. `score` tells how well a pulse fits a sample: it gets the sample and the ticks covered.
    #[inline(always)]
    fn read(&mut self, score: impl Fn(usize, usize) -> f32, tick: usize, from: usize, to: usize) {
        if from == 0 {
            // Before the first bit there is silence, as after a 1.
            (self.score, self.rows) = ([f32::NEG_INFINITY, 0.0], [0; 2]);
        }
        let start = tick + PREAMBLE + BIT * from;
        let (mut sample, mut phase) = (start / SAMPLE, start % SAMPLE);
        let ([mut zero, mut one], mut rows) = (self.score, self.rows);
        for step in &mut self.steps[from..to] {
            let adds = Self::step(|offset, ticks| score(sample + offset, ticks), phase);
            let best = |value: usize| {
                let (after_zero, after_one) = (zero + adds[0][value], one + adds[1][value]);
                let row = if after_one >= after_zero { rows[1] } else { rows[0] };
                (after_zero.max(after_one), row << 1 | value as u128)
            };
            let ((next_zero, row_zero), (next_one, row_one)) = (best(0), best(1));
            (zero, one, rows) = (next_zero, next_one, [row_zero, row_one]);
            *step = Step { score: [zero, one], adds };
            (sample, phase) = next_bit(sample, phase);
        }
        (self.score, self.rows) = ([zero, one], rows);
    }

    /// The score up to this bit.
    fn best(&self, bits: usize) -> f32 {
        let [zero, one] = self.steps[bits - 1].score;
        zero.max(one)
    }

    /// Whether these bits explain the samples better than silence. `from` must not be 0.
    fn goes_on(&self, from: usize, to: usize) -> bool {
        self.best(to) >= self.best(from)
    }

    /// What silence after `bits` bits adds to the score if the last bit is a 0. After a 1 it adds nothing.
    fn end(score: impl Fn(usize, usize) -> f32, tick: usize, bits: usize) -> f32 {
        let end = tick + PREAMBLE + BIT * bits;
        match end % SAMPLE {
            0 => 0.0,
            phase => score(end / SAMPLE, phase),
        }
    }

    /// The most likely bits, the first one on the air first in the first byte. `bits` is where the last call of
    /// [`Reading::read`] ended.
    fn bytes(&self, bits: usize, end: f32) -> [u8; LONG_BITS / 8] {
        let [zero, one] = self.score;
        let row = self.rows[usize::from(one >= zero + end)] << (u128::BITS as usize - bits);
        let mut bytes = [0; LONG_BITS / 8];
        bytes.copy_from_slice(&row.to_be_bytes()[..LONG_BITS / 8]);
        bytes
    }

    /// For every bit, how much worse the samples fit if it is the other way round. Small means doubtful.
    fn doubts(&self, bits: usize, end: f32) -> [f32; LONG_BITS] {
        let mut doubts = [f32::INFINITY; LONG_BITS];
        let mut rest = [end, 0.0];
        for bit in (0..bits).rev() {
            let Step { score, adds, .. } = &self.steps[bit];
            doubts[bit] = ((score[1] + rest[1]) - (score[0] + rest[0])).abs();
            rest = [0, 1].map(|before| (adds[before][0] + rest[0]).max(adds[before][1] + rest[1]));
        }
        doubts
    }
}

/// How strong the noise was in each part of a frame that has been read once, wrong bits included.
///
/// Noise that comes in gusts gets stronger and weaker within a frame, and other transmissions hit some of its bits.
/// What the pulses of the first reading do not explain tells where. A wrong bit explains nothing at all, so the
/// noise seems strong there, which is right: that part cannot be trusted.
struct NoiseAlong {
    /// Which kind of noise surrounds each sample, counted from the one in which the preamble begins.
    kinds: [u8; TAIL],
    /// Number of the first of these samples.
    first: usize,
    /// Mean power of the weakest kind.
    lowest: f32,
    /// One bit for every kind that occurs.
    occur: u32,
}

impl NoiseAlong {
    /// Kinds of noise, each stronger than the one before by a half and by a third in turns: 27 dB in all.
    const KINDS: usize = 18;
    /// So many samples before and behind each one tell how strong the noise is there: 10 µs in all.
    const REACH: usize = 12;
    /// The mean of the whole frame counts as much as so many samples.
    const WHOLE: f32 = 4.0;

    fn new() -> Self {
        Self { kinds: [0; TAIL], first: 0, lowest: 1.0, occur: 1 }
    }

    /// Finds out how strong the noise is along the frame, but nowhere below `lowest`. Returns the power of the pulses.
    fn measure(&mut self, samples: &[u16], tick: usize, bytes: &[u8; LONG_BITS / 8], bits: usize, lowest: f32) -> f32 {
        let phase = tick % SAMPLE;
        let length = (phase + PREAMBLE + BIT * bits) / SAMPLE + 1;
        (self.first, self.lowest) = (tick / SAMPLE, lowest);
        let samples = &samples[self.first..][..length];
        let mut ticks = [0.0_f32; TAIL];
        covered(pulses(phase, bytes, bits), |sample, covered| ticks[sample] = covered as f32);
        let ticks = &ticks[..length];
        // The amplitude of a tick that fits all samples best.
        let (mut sum, mut share) = (0.0, 0.0);
        for (ticks, &sample) in ticks.iter().zip(samples) {
            sum += ticks * f32::from(sample);
            share += ticks * ticks;
        }
        let amplitude = sum / share;

        // What is left are the magnitudes of the noise in the pauses. In the pulses, only the part of the noise along
        // the carrier changes the magnitude: that is half of its power.
        let mut rest = [0.0_f32; TAIL];
        for ((rest, ticks), &sample) in rest.iter_mut().zip(ticks).zip(samples) {
            let distance = f32::from(sample) - amplitude * ticks;
            *rest = distance * distance * if *ticks > 0.0 { 2.0 } else { 1.0 };
        }
        let mean = rest.iter().sum::<f32>() / length as f32;
        // Sums up to every sample, as if the frame went on at both ends with its mean.
        let mut sums = [0.0_f32; TAIL + 2 * Self::REACH + 1];
        let mut sum = 0.0;
        for (index, up_to) in sums[1..].iter_mut().enumerate() {
            sum += index.checked_sub(Self::REACH).and_then(|sample| rest[..length].get(sample)).unwrap_or(&mean);
            *up_to = sum;
        }
        let scale = 1.0 / (lowest * ((2 * Self::REACH + 1) as f32 + Self::WHOLE));
        self.occur = 0;
        for ((kind, from), to) in self.kinds[..length].iter_mut().zip(&sums).zip(&sums[2 * Self::REACH + 1..]) {
            let noise = (to - from + Self::WHOLE * mean) * scale;
            // The exponent of a floating point number and the first bit behind it are twice the logarithm to base 2,
            // more or less.
            let steps = (noise.max(1.0).to_bits() >> 22) - (1.0_f32.to_bits() >> 22);
            let steps = steps.min(Self::KINDS as u32 - 1);
            *kind = steps as u8;
            self.occur |= 1 << steps;
        }
        (amplitude * SAMPLE as f32).powi(2)
    }

    /// What pulses of this power look like in each kind of noise.
    fn levels(&self, signal: f32) -> [Levels; Self::KINDS] {
        std::array::from_fn(|kind| if self.occur >> kind & 1 == 1 { Levels::new(signal, self.power(kind)) } else { Levels::NONE })
    }

    /// Mean power of this kind of noise.
    fn power(&self, kind: usize) -> f32 {
        // From the lower to the upper border of a kind it is a factor of 3/2 or 4/3. This is the middle.
        self.lowest * (1 << (kind / 2)) as f32 * if kind % 2 == 0 { 1.225 } else { 1.5 * 1.155 }
    }

    /// The kind of noise around a sample.
    #[inline(always)]
    fn kind(&self, sample: usize) -> usize {
        // The frame ends in the last sample, but silence behind it is looked at, too.
        usize::from(self.kinds[(sample - self.first).min(TAIL - 1)])
    }
}

/// A point in the plane of I and Q. Multiplying by another one turns it.
#[derive(Clone, Copy, Debug, Default)]
struct Point {
    i: f32,
    q: f32,
}

impl Point {
    /// Turning by this changes nothing.
    const ONE: Self = Self { i: 1.0, q: 0.0 };

    /// A sample, on the same scale as the magnitudes.
    fn from_iq([i, q]: [u8; 2]) -> Self {
        Self { i: (2.0 * f32::from(i) - 255.0) * UNIT, q: (2.0 * f32::from(q) - 255.0) * UNIT }
    }

    /// The direction of an angle, accurate to 0.0001. The functions of the standard library are far more exact, but a
    /// carrier needs dozens of these.
    fn direction(angle: f32) -> Self {
        // Adding this to a number leaves no room for anything behind the point.
        const WHOLE: f32 = 12_582_912.0;
        let turns = angle / FRAC_PI_2;
        let quarters = (turns + WHOLE) - WHOLE;
        // What is left is an eighth of a turn at most, to either side. The first parts of the series will do.
        let rest = (turns - quarters) * FRAC_PI_2;
        let square = rest * rest;
        let sin = rest * (1.0 - square * (1.0 / 6.0 - square / 120.0));
        let cos = 1.0 - square * (0.5 - square * (1.0 / 24.0 - square / 720.0));
        match quarters as i32 & 3 {
            0 => Self { i: cos, q: sin },
            1 => Self { i: -sin, q: cos },
            2 => Self { i: -cos, q: -sin },
            _ => Self { i: sin, q: -cos },
        }
    }

    fn times(self, factor: f32) -> Self {
        Self { i: self.i * factor, q: self.q * factor }
    }

    fn plus(self, other: Self) -> Self {
        Self { i: self.i + other.i, q: self.q + other.q }
    }

    fn turned(self, by: Self) -> Self {
        Self { i: self.i * by.i - self.q * by.q, q: self.i * by.q + self.q * by.i }
    }

    fn turned_back(self, by: Self) -> Self {
        Self { i: self.along(by), q: self.q * by.i - self.i * by.q }
    }

    /// The part that points into a direction.
    fn along(self, direction: Self) -> f32 {
        self.i * direction.i + self.q * direction.q
    }

    fn angle(self) -> f32 {
        self.q.atan2(self.i)
    }
}

/// Follows the carrier of a frame that has been read once, wrong bits included.
///
/// A magnitude says how strong a sample is. But the carrier of a transmitter swings steadily: its
/// phase turns by the same angle from sample to sample. Once this rotation is known and taken out,
/// all pulses point into one direction, while noise points anywhere. Of the noise, only the part
/// along this direction is left to do harm.
struct Carrier {
    /// The samples of the frame, I and Q apart, so that four can be turned at once.
    i: [f32; TAIL],
    q: [f32; TAIL],
    /// The same with the rotation taken out.
    turned_i: [f32; TAIL],
    turned_q: [f32; TAIL],
    /// The part of each sample that points along the pulses.
    straight: [f32; TAIL],
    /// Number of the first of these samples.
    first: usize,
}

impl Carrier {
    /// How often a frame is read along the carrier. The second time the pulses are known better.
    const ROUNDS: usize = 2;
    /// Pulses that are added up to a group, before the rotation is measured exactly.
    const GROUP: usize = 4;
    const GROUPS: usize = (PREAMBLE_PULSES.len() + LONG_BITS) / Self::GROUP;
    /// Groups that are compared for the most exact measurement lie this far apart.
    const FAR: usize = 5;
    /// Groups before and after each one that tell its direction, 28 µs in all. Many, so that noise
    /// averages out, but few enough to follow a carrier that drifts.
    const REACH: usize = 3;
    /// The longest pause between two pulses, in half bits: from the preamble to a first bit that is 0.
    const PAUSE: usize = 8;

    fn new() -> Self {
        Self { i: [0.0; TAIL], q: [0.0; TAIL], turned_i: [0.0; TAIL], turned_q: [0.0; TAIL], straight: [0.0; TAIL], first: 0 }
    }

    /// Finds the rotation and fills `straight`. Returns the power of the pulses.
    ///
    /// The angle is measured in four steps. Each one compares points that lie further apart than those
    /// of the step before. That makes it more exact, and the step before was exact enough to know how
    /// many whole turns lie between them. All angles are per tick, all times count from the start of
    /// the preamble. `again` says that the last call was for the same frame, with other bits.
    fn follow(&mut self, iq: &[[u8; 2]], tick: usize, bytes: &[u8; LONG_BITS / 8], bits: usize, again: bool) -> f32 {
        self.first = tick / SAMPLE;
        let phase = tick % SAMPLE;
        // From the start of the preamble to the silence behind the last bit.
        let length = (phase + PREAMBLE + BIT * bits) / SAMPLE + 1;
        if !again {
            for ((i, q), pair) in self.i.iter_mut().zip(&mut self.q).zip(&iq[self.first..][..length]) {
                Point { i: *i, q: *q } = Point::from_iq(*pair);
            }
        }
        let point = |sample: usize| Point { i: self.i[sample], q: self.q[sample] };

        // 1. From the first to the second sample of every pulse. The middles of the two parts of a pulse
        // are 3 ticks apart, the middles of the two samples 5. What counts depends on the filter of the
        // receiver, so take 4.
        // The sample and the phase in which each pulse begins, and how many half bits after the first one.
        let mut places = [(0, 0, 0); PREAMBLE_PULSES.len() + LONG_BITS];
        for (place, begin) in places.iter_mut().zip(PREAMBLE_PULSES) {
            *place = ((phase + begin) / SAMPLE, (phase + begin) % SAMPLE, begin / PULSE);
        }
        let mut next = ((phase + PREAMBLE) / SAMPLE, (phase + PREAMBLE) % SAMPLE);
        for (bit, place) in places[PREAMBLE_PULSES.len()..][..bits].iter_mut().enumerate() {
            let (half, (sample, phase)) = (PREAMBLE / PULSE + 2 * bit, next);
            *place = if bytes[bit / 8] >> (7 - bit % 8) & 1 == 1 {
                (sample, phase, half)
            } else if phase + 1 < SAMPLE {
                (sample + 1, phase + 1, half + 1)
            } else {
                (sample + 2, 0, half + 1)
            };
            next = next_bit(sample, phase);
        }
        let places = &places[..PREAMBLE_PULSES.len() + bits];
        let inside = places.iter().fold(Point::default(), |turn, &(sample, ..)| turn.plus(point(sample + 1).turned_back(point(sample)))).angle();
        let mut angle = inside / 4.0;

        // 2. From pulse to pulse, which are 1, 2 or 3 half bits apart. For that, both samples of a pulse
        // are turned to its middle and added up.
        let to_middle: [[Point; 2]; SAMPLE] = std::array::from_fn(|phase| {
            let [before, after] = pulse(phase).map(|ticks| ticks as f32);
            let part = inside / PULSE as f32;
            [Point::direction(part * after).times(before), Point::direction(-part * before).times(after)]
        });
        let back: [Point; Self::PAUSE + 1] = std::array::from_fn(|halves| Point::direction(-angle * (PULSE * halves) as f32));
        let mut sums = [(0, Point::default()); PREAMBLE_PULSES.len() + LONG_BITS];
        let mut turn = Point::default();
        let mut last = (0, Point::default());
        for (sum, &(sample, phase, half)) in sums.iter_mut().zip(places) {
            let [first, second] = to_middle[phase];
            let both = point(sample).turned(first).plus(point(sample + 1).turned(second));
            *sum = (half, both);
            if sum.0 - last.0 <= 3 {
                turn = turn.plus(both.turned_back(last.1).turned(back[sum.0 - last.0]));
            }
            last = *sum;
        }
        // Two half bits apart on average.
        angle += turn.angle() / (2 * PULSE) as f32;

        // 3. and 4. Between groups of pulses, first from one to the next, then over a longer way.
        let back: [Point; Self::PAUSE + 1] = std::array::from_fn(|halves| Point::direction(-angle * (PULSE * halves) as f32));
        let mut groups = [(0.0, Point::default()); Self::GROUPS];
        let (mut half, mut rotation) = (0, Point::ONE);
        for (index, (at, sum)) in sums[..PREAMBLE_PULSES.len() + bits].iter().enumerate() {
            rotation = rotation.turned(back[at - half]);
            half = *at;
            let group = &mut groups[index / Self::GROUP];
            group.0 += (PULSE * at + PULSE / 2) as f32 / Self::GROUP as f32;
            group.1 = group.1.plus(sum.turned(rotation));
        }
        let groups = &mut groups[..(PREAMBLE_PULSES.len() + bits) / Self::GROUP];
        let mut more = 0.0;
        for apart in [1, Self::FAR] {
            let (mut turn, mut way) = (Point::default(), 0.0);
            for (early, late) in groups.iter().zip(&groups[apart..]) {
                turn = turn.plus(late.1.turned_back(early.1));
                way += late.0 - early.0;
            }
            let way = way / (groups.len() - apart) as f32;
            more += turn.turned(Point::direction(-more * way)).angle() / way;
        }
        for (time, group) in groups.iter_mut() {
            *group = group.turned(Point::direction(-more * *time));
        }

        // Take the rotation out of all samples, and of each the part along the mean direction around it.
        // The groups were turned by the angle of step 2 since the first pulse, whose middle is at 3 ticks.
        let started = (SAMPLE as f32 / 2.0 - phase as f32) * (angle + more) - (PULSE / 2) as f32 * angle;
        self.turn_back(Point::direction(started), Point::direction((angle + more) * SAMPLE as f32), length);
        let mut sample = 0;
        for index in 0..groups.len() {
            let around = &groups[index.saturating_sub(Self::REACH)..(index + Self::REACH + 1).min(groups.len())];
            let sum = around.iter().fold(Point::default(), |sum, group| sum.plus(group.1));
            let direction = sum.times(1.0 / sum.along(sum).sqrt().max(1.0));
            // Up to the middle between this group and the next one.
            let next = groups.get(index + 1).map_or(length, |next| ((groups[index].0 + next.0) / 2.0) as usize / SAMPLE + 1);
            for ((straight, i), q) in self.straight[sample..next].iter_mut().zip(&self.turned_i[sample..next]).zip(&self.turned_q[sample..next]) {
                *straight = i * direction.i + q * direction.q;
            }
            sample = next;
        }

        // The amplitude that fits all samples best, as in `power`.
        let (mut sum, mut squares, mut last) = (0.0, 0, (0, 0));
        for &(sample, phase, _) in places {
            let [first, second] = pulse(phase);
            sum += first as f32 * self.straight[sample] + second as f32 * self.straight[sample + 1];
            squares += first * first + second * second;
            if sample == last.0 {
                // Two pulses in a row may share a sample: (x + y)² is 2xy more than x² + y².
                squares += 2 * first * last.1;
            }
            last = (sample + 1, second);
        }
        (sum / squares as f32 * SAMPLE as f32).max(0.0).powi(2)
    }

    /// Turns the first sample back by `start` and each following one by `step` more, four at a time.
    fn turn_back(&mut self, start: Point, step: Point, length: usize) {
        let mut turns = [start; 5];
        for index in 1..5 {
            turns[index] = turns[index - 1].turned(step);
        }
        let (mut turn_i, mut turn_q): ([f32; 4], [f32; 4]) = (std::array::from_fn(|lane| turns[lane].i), std::array::from_fn(|lane| turns[lane].q));
        let four = turns[4].turned_back(start);
        let whole = length.next_multiple_of(4).min(TAIL / 4 * 4);
        let samples = self.i[..whole].chunks_exact(4).zip(self.q[..whole].chunks_exact(4));
        let turned = self.turned_i[..whole].chunks_exact_mut(4).zip(self.turned_q[..whole].chunks_exact_mut(4));
        for ((i, q), (to_i, to_q)) in samples.zip(turned) {
            for lane in 0..4 {
                (to_i[lane], to_q[lane]) = (i[lane] * turn_i[lane] + q[lane] * turn_q[lane], q[lane] * turn_i[lane] - i[lane] * turn_q[lane]);
            }
            for lane in 0..4 {
                (turn_i[lane], turn_q[lane]) = (turn_i[lane] * four.i - turn_q[lane] * four.q, turn_i[lane] * four.q + turn_q[lane] * four.i);
            }
        }
    }
}

/// Why a frame is believed to be what was sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Evidence {
    /// All 24 check bits are right as received.
    Clean,
    /// An all-call reply to the radar with this code, right as received. Only 17 check bits stand behind it.
    CleanForRadar(u8),
    /// Right after this many doubtful bits were turned around: for formats with the address in the parity, that is an
    /// address that was known before. Never enough to prove an address.
    Repaired(u8),
    /// Nothing but the address that the parity leads to: as good as that address is known.
    AddressOnly,
}

/// A received frame.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    bytes: [u8; LONG_BITS / 8],
    length: Length,
    /// When the preamble began, on a 12 MHz clock that counts the samples from the first one on.
    pub tick: u64,
    /// Mean power over the frame, as a fraction of what fills the converter.
    pub signal: f32,
    /// Mean power of the noise at that time, on the same scale.
    pub noise: f32,
    /// Why to believe it.
    pub evidence: Evidence,
    /// How doubtful each of the last 24 bits is, if the address is in them.
    doubts: [f32; ADDRESS_BITS],
}

impl Frame {
    /// A frame for the tests of other modules.
    #[cfg(test)]
    pub(crate) fn invented(content: &[u8], tick: u64, evidence: Evidence) -> Self {
        let mut bytes = [0; LONG_BITS / 8];
        bytes[..content.len()].copy_from_slice(content);
        Self { bytes, length: Length::of_format(crc::format(content)), tick, signal: 0.01, noise: 0.001, evidence, doubts: [f32::INFINITY; ADDRESS_BITS] }
    }

    /// The same with its address in the parity, whose bits are doubtful to this degree.
    #[cfg(test)]
    pub(crate) fn doubtful(content: &[u8], tick: u64, doubts: [f32; ADDRESS_BITS]) -> Self {
        Self { doubts, ..Self::invented(content, tick, Evidence::AddressOnly) }
    }

    /// The same frame after a repair. `doubts` are those of all its bits.
    fn repaired(&self, repair: &crc::Repair, doubts: &[f32; LONG_BITS]) -> Self {
        let mut frame = Self { evidence: Evidence::Repaired(repair.count() as u8), ..self.clone() };
        repair.apply(&mut frame.bytes);
        let bits = self.length.bits();
        frame.doubts.copy_from_slice(&doubts[bits - ADDRESS_BITS..bits]);
        frame
    }

    /// The 7 or 14 bytes of the frame, after repair if there was one.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes[..self.length.bytes()]
    }

    /// The downlink format.
    pub fn format(&self) -> u8 {
        crc::format(&self.bytes)
    }

    /// The moment of reception as Beast receivers and all decoders after them count it, on the clock of
    /// [`Frame::tick`]: the end of the 56th bit, in long frames as well.
    pub fn timestamp(&self) -> u64 {
        self.tick + (PREAMBLE + BIT * Length::Short.bits()) as u64
    }

    /// The address: the one the frame announces, or the one its parity leads to.
    pub fn address(&self) -> u32 {
        match crc::check(self.bytes()) {
            Parity::Address(address) => address,
            _ => crc::announced_address(&self.bytes),
        }
    }

    /// Whether nothing but the parity tells the address.
    pub fn has_address_in_parity(&self) -> bool {
        matches!(crc::check(self.bytes()), Parity::Address(_))
    }

    /// How much worse the samples fit if an aircraft with this other address has sent the frame. Then the
    /// bits in which the two addresses differ were received wrong.
    ///
    /// This is the natural logarithm of how many times less likely it is. It only makes sense for frames that
    /// [have the address in the parity](Self::has_address_in_parity). The others announce it, and the parity protects it.
    pub fn doubt_against(&self, address: u32) -> f32 {
        let differ = self.address() ^ address;
        self.doubts.iter().enumerate().filter(|(bit, _)| differ >> (ADDRESS_BITS - 1 - bit) & 1 == 1).map(|(_, doubt)| doubt).sum()
    }
}

/// Decides what is true. A [`Demodulator`] asks about every possible frame. A function that answers whether it believes
/// a frame will do, but then the formats with an address in the parity are not repaired.
pub trait Judge {
    /// Whether to believe this frame.
    fn believe(&mut self, frame: &Frame) -> bool;

    /// What the parity of a frame of this format may lead to at the moment, in ascending order: for formats with the
    /// address in the parity, the aircraft that are known, and for format 11 the codes of the radars around. Frames of
    /// the first kind that lead to anything else are not worth asking about, unless the list is empty.
    fn expected(&self, format: u8) -> &[u32] {
        let _ = format;
        &[]
    }
}

impl<F: FnMut(&Frame) -> bool> Judge for F {
    fn believe(&mut self, frame: &Frame) -> bool {
        self(frame)
    }
}

/// Settings of a [`Demodulator`].
#[derive(Clone, Debug)]
pub struct Config {
    /// How many times stronger than noise the pulses of a preamble must be on average. Lower finds
    /// weaker signals and costs more computing time.
    pub threshold: f32,
    /// Up to how many doubtful bits are repaired, from 0 to 3.
    pub repair: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self { threshold: 1.5, repair: MOST_REPAIRED }
    }
}

/// What happened to the candidates, for statistics.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// Samples searched.
    pub samples: u64,
    /// Places that looked like a preamble.
    pub candidates: u64,
    /// Candidates whose first bits also looked like a transmission, so that all bits were read.
    pub read: u64,
    /// Possible frames that were not believed. Most of them are damaged or no frames at all.
    pub refused: u64,
    /// Believed frames without a wrong bit.
    pub clean: u64,
    /// Believed frames with one, two and three repaired bits.
    pub repaired: [u64; MOST_REPAIRED],
    /// Believed frames that carry their address only in the parity, without a repaired bit.
    pub address_only: u64,
}

impl Counts {
    /// What has happened since an earlier time.
    pub fn since(&self, earlier: &Self) -> Self {
        Self {
            samples: self.samples - earlier.samples,
            candidates: self.candidates - earlier.candidates,
            read: self.read - earlier.read,
            refused: self.refused - earlier.refused,
            clean: self.clean - earlier.clean,
            repaired: std::array::from_fn(|bits| self.repaired[bits] - earlier.repaired[bits]),
            address_only: self.address_only - earlier.address_only,
        }
    }
}

/// How strong the pulses of the preamble are on average that starts with the first of these samples, as a magnitude: the
/// same as in [`Preambles::pulses`], but exact, and however strong they are.
fn strength(samples: &[u16]) -> f32 {
    let [a, b, c, d, e, i, j, k, l, m] = [0, 1, 2, 3, 4, 8, 9, 10, 11, 12].map(|sample| u32::from(samples[sample]));
    let start = 4 * a + 2 * (c + d) + 2 * (i + j) + 4 * l;
    let middle = 2 * (a + b) + 4 * d + 4 * j + 3 * l + m;
    let end = 4 * b + 3 * d + e + 3 * j + k + l + 3 * m;
    start.max(middle).max(end) as f32 / 16.0
}

/// Whether it is silent in the gaps of a preamble that starts with the first of these samples, as it never is
/// within the data of a frame. `strength` and `noise` are mean magnitudes: of the pulses in the preamble and
/// of the noise.
fn has_silent_gaps(samples: &[u16], strength: f32, noise: f32) -> bool {
    let gaps = samples[5..8].iter().chain(&samples[13..19]);
    let sum: u32 = gaps.map(|&sample| u32::from(sample)).sum();
    // Data has a pulse half of the time, but no sample is below the noise and the pulses of the preamble
    // lie partly between two samples. So its mean is about 0.85 of theirs in weak signals and 0.75 in
    // strong ones. Draw the line half way between that and the noise, but not so close to the noise that
    // noise alone gets there: the mean of nine samples is 1.5 times too high only once in 500 times.
    (sum as f32) < 9.0 * f32::max((noise + 0.8 * strength) / 2.0, 1.5 * noise)
}

/// Takes a closer look at the places that the search has found: is there a frame, and when exactly does it begin?
///
/// This step does not ask how strong something is, but how well it looks like a frame. It has to sort out most of
/// what looks like a preamble, and quickly.
struct Matcher {
    /// The samples of the first bits. Five bits are twelve samples long: after that, everything repeats. So these are
    /// eight rows of twelve samples, put on end so that all rows can be worked on at once. The first samples of the
    /// next row are here, too, because the last bit reaches into them.
    columns: [Column; Self::COLUMNS],
}

/// The same sample of every row.
type Column = [u16; Matcher::ROWS];
/// All rows, from the first sample in which their first bit starts.
type Rows = [Column; Matcher::REACH];

impl Matcher {
    /// Bits in a row, samples in a row, and rows.
    const ROW_BITS: usize = 5;
    const ROW: usize = 12;
    const ROWS: usize = 8;
    /// So many bits are looked at. The first ones alone are not enough: something else is often on the air when a
    /// frame begins.
    const BITS: usize = Self::ROW_BITS * Self::ROWS;
    /// The frame may begin at one of so many ticks.
    const TICKS: usize = 8;
    /// The first of them, so many ticks before the sample that the search has found.
    const BEFORE: usize = 2;
    /// From the first sample in which the first bit starts to the last one that the pulses of the row touch.
    const REACH: usize = Self::ROW + 1;
    /// The same for all ticks. The first one lies in the first sample.
    const COLUMNS: usize = Self::REACH + (SAMPLE - 1 + Self::TICKS - 1) / SAMPLE;
    /// Samples from the first to the last one.
    const SAMPLES: usize = Self::ROW * (Self::ROWS - 1) + Self::COLUMNS;
    /// Magnitudes are rounded to steps of 32, so that five pulses of six ticks fit into 16 bits.
    const STEP: u16 = 32;
    /// The pulses of the preamble are as strong as those of the bits. If their mean is less than this part of that of
    /// the bits, a frame begins soon, but not here: something looked like a preamble shortly before it.
    const LEAST_PREAMBLE: f32 = 0.6;

    /// The functions for each phase in which the data can start. Everything that depends on it is known when the
    /// program is built.
    const SUM: [fn(&Rows) -> u32; SAMPLE] = [Self::sum::<0>, Self::sum::<1>, Self::sum::<2>, Self::sum::<3>, Self::sum::<4>];
    const COVERED: [fn(&Rows) -> u32; SAMPLE] = [Self::covered::<0>, Self::covered::<1>, Self::covered::<2>, Self::covered::<3>, Self::covered::<4>];
    const ONES: [fn(&Rows) -> [Column; Self::ROW_BITS]; SAMPLE] = [Self::ones::<0>, Self::ones::<1>, Self::ones::<2>, Self::ones::<3>, Self::ones::<4>];
    /// The ticks that a pulse covers in three samples in a row, if it starts so many ticks after the beginning of the
    /// first one: `[phase][sample][tick]`.
    const PULSES: [[[u16; Self::TICKS]; 4]; SAMPLE] = {
        let (mut table, mut phase) = ([[[0; Self::TICKS]; 4]; SAMPLE], 0);
        while phase < SAMPLE {
            let mut tick = 0;
            while tick < Self::TICKS {
                let ([first, second], sample) = (pulse((phase + tick) % SAMPLE), (phase + tick) / SAMPLE);
                table[phase][sample][tick] = first as u16;
                table[phase][sample + 1][tick] = second as u16;
                tick += 1;
            }
            phase += 1;
        }
        table
    };

    fn new() -> Self {
        Self { columns: [[0; Self::ROWS]; Self::COLUMNS] }
    }

    /// Takes in the samples of the first bits, from the first one on in which they may start.
    fn take_in(&mut self, samples: &[u16; Self::SAMPLES]) {
        let steps = samples.map(|sample| (sample + Self::STEP / 2) / Self::STEP);
        for row in 0..Self::ROWS {
            let steps: &[u16; Self::ROW] = steps[Self::ROW * row..][..Self::ROW].try_into().expect("a whole row");
            for (column, &step) in self.columns.iter_mut().zip(steps) {
                column[row] = step;
            }
        }
        // What comes behind a row is the beginning of the next one.
        for further in Self::ROW..Self::COLUMNS {
            let mut column = self.columns[further - Self::ROW];
            column.rotate_left(1);
            column[Self::ROWS - 1] = steps[Self::ROW * (Self::ROWS - 1) + further];
            self.columns[further] = column;
        }
    }

    /// For all rows, how strong a pulse would be that starts at `TICK`.
    #[inline(always)]
    fn pulses(columns: &Rows, tick: usize) -> Column {
        let [first, second] = pulse(tick % SAMPLE).map(|ticks| ticks as u16);
        let (here, next) = (&columns[tick / SAMPLE], &columns[tick / SAMPLE + 1]);
        std::array::from_fn(|row| first * here[row] + second * next[row])
    }

    /// The sum of the pulses if the data starts in this phase of the first sample: in every bit, the stronger half is
    /// taken for the pulse.
    fn sum<const PHASE: usize>(columns: &Rows) -> u32 {
        let mut sums = [0; Self::ROWS];
        for bit in 0..Self::ROW_BITS {
            let (one, zero) = (Self::pulses(columns, PHASE + BIT * bit), Self::pulses(columns, PHASE + BIT * bit + PULSE));
            for row in 0..Self::ROWS {
                sums[row] += one[row].max(zero[row]);
            }
        }
        sums.iter().map(|&sum| u32::from(sum)).sum()
    }

    /// For each bit of a row, whether it is a 1 in each of the rows, in the same way.
    #[inline(always)]
    fn ones<const PHASE: usize>(columns: &Rows) -> [Column; Self::ROW_BITS] {
        std::array::from_fn(|bit| {
            let (one, zero) = (Self::pulses(columns, PHASE + BIT * bit), Self::pulses(columns, PHASE + BIT * bit + PULSE));
            std::array::from_fn(|row| u16::from(one[row] > zero[row]))
        })
    }

    /// The squares of the ticks that these pulses cover in the samples, added up.
    fn covered<const PHASE: usize>(columns: &Rows) -> u32 {
        let ones = Self::ones::<PHASE>(columns);
        // The last bit of a row comes before the first one of the next. Before the first one of all there is silence.
        let last = ones[Self::ROW_BITS - 1];
        let mut before: Column = std::array::from_fn(|row| if row == 0 { 1 } else { last[row - 1] });
        let mut sums = [0; Self::ROWS];
        for (bit, one) in ones.iter().enumerate() {
            let [[_, joined], [zero, alone]] = COVERED[(PHASE + BIT * bit) % SAMPLE].map(|covered| covered.map(|squares| squares as u16));
            for row in 0..Self::ROWS {
                let after = if before[row] == 0 { joined } else { alone };
                sums[row] += if one[row] == 0 { zero } else { after };
            }
            before = *one;
        }
        sums.iter().map(|&sum| u32::from(sum)).sum()
    }

    /// The tick at which the frame begins whose preamble starts in this sample, its first bits, and how much of the
    /// energy in them its pulses explain. There are no bits if that is not enough.
    fn find(&mut self, samples: &[u16], sample: usize) -> (usize, Option<[u8; LONG_BITS / 8]>, f32) {
        let first = SAMPLE * sample - Self::BEFORE;
        let data = (first + PREAMBLE) / SAMPLE;
        self.take_in(samples[data..][..Self::SAMPLES].try_into().expect("enough samples behind the block"));
        // First the pulses of the preamble, for all ticks.
        let mut sums = [0; Self::TICKS];
        for begin in PREAMBLE_PULSES {
            let four: &[u16; 4] = samples[(first + begin) / SAMPLE..][..4].try_into().expect("four samples");
            for (sample, covered) in four.iter().zip(&Self::PULSES[(first + begin) % SAMPLE]) {
                let step = (sample + Self::STEP / 2) / Self::STEP;
                for (sum, ticks) in sums.iter_mut().zip(covered) {
                    *sum += step * ticks;
                }
            }
        }
        let part = |start: usize| -> &Rows { self.columns[start / SAMPLE..][..Self::REACH].try_into().expect("enough columns") };
        let phase = (first + PREAMBLE) % SAMPLE;
        let sum = |tick: usize| u32::from(sums[tick]) + Self::SUM[(phase + tick) % SAMPLE](part(phase + tick));
        // The sum changes little from tick to tick. So every second one shows where the best one is.
        let better = |best: (u32, usize), tick: usize| best.max((sum(tick), tick));
        let near = (1..Self::TICKS).step_by(2).fold((0, 0), better);
        let (most, best) = [near.1 - 1, near.1 + 1].into_iter().filter(|&tick| tick < Self::TICKS).fold(near, better);
        let (tick, start) = (first + best, phase + best);
        let covered = covered_by_preamble(tick) + Self::COVERED[start % SAMPLE](part(start));
        let share = share(most as f32 * f32::from(Self::STEP), covered, energy(samples, tick, Self::BITS));
        let (preamble, bits) = (f32::from(sums[best]), (most - u32::from(sums[best])) as f32);
        let strong = preamble / PREAMBLE_PULSES.len() as f32 >= Self::LEAST_PREAMBLE * bits / Self::BITS as f32;
        (tick, (strong && share >= EXPLAINED[0]).then(|| self.bits(start)), share)
    }

    /// The first bits of a frame whose data starts at this tick of the first row.
    fn bits(&self, start: usize) -> [u8; LONG_BITS / 8] {
        let part = self.columns[start / SAMPLE..][..Self::REACH].try_into().expect("enough columns");
        let mut bytes = [0; LONG_BITS / 8];
        for (first, ones) in Self::ONES[start % SAMPLE](part).iter().enumerate() {
            for (row, &one) in ones.iter().enumerate() {
                let bit = Self::ROW_BITS * row + first;
                bytes[bit / 8] |= (one as u8) << (7 - bit % 8);
            }
        }
        bytes
    }

    /// The tick at which the frame begins whose preamble starts in this sample, and what its pulses look like.
    /// Nothing if there is no frame.
    fn locate(&mut self, samples: &[u16], sample: usize, noise: f32) -> Option<(usize, Levels)> {
        let (tick, bytes, _) = self.find(samples, sample);
        let bytes = bytes?;
        Some((tick, Levels::new(power(samples, pulses(tick, &bytes, Self::BITS), noise), noise)))
    }
}

/// Turns IQ samples into frames. All its memory is reserved at the start.
pub struct Demodulator {
    config: Config,
    floor: NoiseFloor,
    samples: Box<[u16]>,
    /// The same samples as they came.
    iq: Box<[[u8; 2]]>,
    filled: usize,
    /// I of a sample whose Q has not come yet.
    half: Option<u8>,
    /// Number of the first sample of the block, counted from the start.
    position: u64,
    /// Up to this tick the air was busy with a frame that has been read.
    busy: u64,
    spoiled: Spoiled,
    preambles: Box<Preambles>,
    matcher: Matcher,
    bessel: Box<Bessel>,
    reading: Box<Reading>,
    carrier: Box<Carrier>,
    noise_along: Box<NoiseAlong>,
    counts: Counts,
    /// Whether something was offered while reading the current frame that was not believed.
    refused: bool,
}

/// What came of a place that looked like a preamble.
enum Outcome {
    Nothing,
    /// A transmission with so many bits, but it could not be read or was not believed.
    Spoiled(usize),
    Frame(Frame),
}

/// A frame that could not be read. Its data is full of patterns that look like a preamble. They are not
/// worth a try unless they are stronger than its own preamble or have the [gaps](has_silent_gaps) of a
/// real one.
#[derive(Default)]
struct Spoiled {
    ticks: std::ops::Range<u64>,
    /// Mean magnitude of the pulses in its preamble.
    strength: f32,
}

impl Spoiled {
    /// How many times stronger a preamble must be to count as stronger. That is 2 dB: whatever is not
    /// even that much above the data below it cannot be read anyway.
    const STRONGER: f32 = 1.25;
}

impl Demodulator {
    /// A demodulator that starts at sample 0.
    pub fn new(config: Config) -> Self {
        Self {
            config,
            floor: NoiseFloor::new(),
            samples: vec![0; HEAD + BLOCK + TAIL].into_boxed_slice(),
            iq: vec![[127; 2]; HEAD + BLOCK + TAIL].into_boxed_slice(),
            filled: HEAD,
            half: None,
            position: 0,
            busy: 0,
            spoiled: Spoiled::default(),
            preambles: Box::new(Preambles::new()),
            matcher: Matcher::new(),
            bessel: Box::new(Bessel::new()),
            reading: Box::new(Reading::new()),
            carrier: Box::new(Carrier::new()),
            noise_along: Box::new(NoiseAlong::new()),
            counts: Counts::default(),
            refused: false,
        }
    }

    /// Statistics since the start.
    pub fn counts(&self) -> Counts {
        self.counts
    }

    /// Mean power of the noise at the moment, as a fraction of what fills the converter. This is the noise in the
    /// quiet moments. It may come in gusts that are much stronger.
    pub fn noise(&self) -> f32 {
        self.floor.power() / (FULL_SCALE * FULL_SCALE)
    }

    /// Mean power of everything that was received since the last call, in the same way.
    pub fn take_power(&mut self) -> f32 {
        let (sum, count) = std::mem::take(&mut self.floor.received);
        // The sum is one of squares of eighths.
        (sum as f64 * 64.0 / count.max(1) as f64 / f64::from(FULL_SCALE * FULL_SCALE)) as f32
    }

    /// The end of the samples that have come in so far, in ticks from the start.
    pub fn clock(&self) -> u64 {
        (self.position + (self.filled - HEAD) as u64) * SAMPLE as u64
    }

    /// Takes in the next samples: I and Q in turns, one byte each. They may be cut anywhere.
    ///
    /// `judge` gets every possible frame and answers whether it believes it. It has to think about
    /// [`Evidence`]: anything can come as [`Evidence::AddressOnly`], even noise.
    pub fn push(&mut self, mut iq: &[u8], judge: &mut impl Judge) {
        if let (Some(i), Some((&q, rest))) = (self.half, iq.split_first()) {
            self.half = None;
            iq = rest;
            self.take_in(&[i, q], judge);
        }
        while iq.len() >= 2 {
            let count = (iq.len() / 2).min(self.samples.len() - self.filled);
            let (now, rest) = iq.split_at(2 * count);
            iq = rest;
            self.take_in(now, judge);
        }
        self.half = iq.first().copied().or(self.half);
    }

    /// Takes in whole samples, not more than there is room for, and searches the block when it is full.
    fn take_in(&mut self, iq: &[u8], judge: &mut impl Judge) {
        let place = self.filled..self.filled + iq.len() / 2;
        magnitudes(iq, &mut self.samples[place.clone()]);
        self.iq[place.clone()].as_flattened_mut().copy_from_slice(&iq[..2 * place.len()]);
        self.filled = place.end;
        if self.filled == self.samples.len() {
            self.search(BLOCK, judge);
            self.advance();
            self.filled -= BLOCK;
        }
    }

    /// Reads what is left at the end of a recording and returns the statistics.
    pub fn finish(mut self, judge: &mut impl Judge) -> Counts {
        self.drain(judge);
        self.counts
    }

    /// Moves the clock on, because so many samples were lost between the last ones and those that come next.
    pub fn skip(&mut self, samples: u64, judge: &mut impl Judge) {
        self.drain(judge);
        self.position += samples;
    }

    /// Reads what is left, as if silence followed.
    fn drain(&mut self, judge: &mut impl Judge) {
        let mut left = self.filled - HEAD;
        let end = self.position + left as u64;
        while left > 0 {
            // So that frames in the last samples are complete.
            self.samples[HEAD + left..].fill(0);
            self.iq[HEAD + left..].fill([127; 2]);
            let positions = left.min(BLOCK);
            self.search(positions, judge);
            self.advance();
            left -= positions;
        }
        self.samples[..HEAD].fill(0);
        (self.position, self.filled, self.half) = (end, HEAD, None);
    }

    /// Moves on by one block.
    fn advance(&mut self) {
        self.samples.copy_within(BLOCK.., 0);
        self.iq.copy_within(BLOCK.., 0);
        self.position += BLOCK as u64;
    }

    /// Looks for frames that start in the first `positions` samples of the block.
    fn search(&mut self, positions: usize, judge: &mut impl Judge) {
        self.counts.samples += positions as u64;
        self.floor.update(&self.samples[HEAD..HEAD + positions]);
        if self.floor.seen == 0 {
            // Less than 32 samples in all. The shortest frame needs 154.
            return;
        }
        self.preambles.search(&self.samples, &self.floor, self.config.threshold, positions);
        for index in 0..self.preambles.peaks.len() {
            let position = self.preambles.peaks[index];
            let start = (self.position + position as u64) * SAMPLE as u64;
            if start < self.busy {
                continue;
            }
            // The data of a frame that could not be read is full of patterns that look like a preamble.
            let strength = strength(&self.samples[HEAD + position..]);
            if self.spoiled.ticks.contains(&start)
                && strength < self.spoiled.strength * Spoiled::STRONGER
                && !has_silent_gaps(&self.samples[HEAD + position..], strength, self.floor.mean)
            {
                continue;
            }
            self.counts.candidates += 1;
            match self.receive(HEAD + position, judge) {
                Outcome::Nothing => {}
                // The next preamble may overlap the end of this frame, but no more than that: data over
                // data would have destroyed this frame.
                Outcome::Frame(frame) => self.busy = frame.tick + (BIT * frame.length.bits()) as u64,
                Outcome::Spoiled(bits) => self.spoiled = Spoiled { ticks: start..start + (BIT * bits) as u64, strength },
            }
        }
    }

    /// Reads the frame whose preamble starts in this sample, if there is one and it is believed.
    fn receive(&mut self, sample: usize, judge: &mut impl Judge) -> Outcome {
        let around = self.samples[sample - Preambles::BEFORE..][..36].try_into().expect("enough samples around the preamble");
        let noise = self.floor.power_around(around);
        let Some((tick, levels)) = self.matcher.locate(&self.samples, sample, noise) else {
            return Outcome::Nothing;
        };
        self.counts.read += 1;
        self.refused = false;
        let outcome = self.read(tick, &levels, None, judge);
        self.counts.refused += u64::from(self.refused && !matches!(outcome, Outcome::Frame(_)));
        outcome
    }

    /// Reads a frame whose start and strength are known. Without a `length` it has to find that out as well.
    fn read(&mut self, tick: usize, levels: &Levels, length: Option<Length>, judge: &mut impl Judge) -> Outcome {
        // First by magnitude alone, which is quick and does for most frames.
        let (samples, reading, bessel) = (&self.samples, &mut self.reading, &*self.bessel);
        let score = |sample: usize, ticks: usize| levels.score(bessel, ticks, samples[sample]);
        let short = Length::Short.bits();
        reading.read(score, tick, 0, short);
        let unsure = length.is_none();
        let bytes = reading.bytes(short, Reading::end(score, tick, short));
        let mut length = length.unwrap_or_else(|| Length::of_format(crc::format(&bytes)));
        let mut pulses = Pulses::of_preamble(samples, tick);
        pulses.add(samples, &bytes, short);
        if pulses.explain(samples) < EXPLAINED[1] {
            return Outcome::Spoiled(length.bits());
        }
        if length == Length::Long {
            // The first bit says so, but it may be wrong: a frame that falls silent now is a short one.
            reading.read(score, tick, short, short + ENOUGH_BITS);
            if unsure && !reading.goes_on(short, short + ENOUGH_BITS) {
                length = Length::Short;
            } else {
                reading.read(score, tick, short + ENOUGH_BITS, LONG_BITS);
            }
        }
        let bits = length.bits();
        // Started somewhere inside of another frame, a reading runs over its end into silence.
        if !reading.goes_on(bits - ENOUGH_BITS, bits) {
            return Outcome::Nothing;
        }
        let mut end = Reading::end(score, tick, bits);
        // A frame that turned out to be a short one has been read already, and a little further.
        let whole = if length == Length::Short { bytes } else { reading.bytes(bits, end) };
        if whole[..short / 8] != bytes[..short / 8] {
            // What follows can change the last bits before it.
            pulses = Pulses::of_preamble(samples, tick);
        }
        pulses.add(samples, &whole, bits);
        if pulses.explain(samples) < EXPLAINED[2] {
            return Outcome::Spoiled(bits);
        }

        let power = |sample: usize| f32::from(samples[sample]).powi(2);
        let first = tick + PREAMBLE;
        let range = first / SAMPLE..(first + BIT * bits) / SAMPLE;
        let count = range.len() as f32;
        let full = FULL_SCALE * FULL_SCALE;
        let mut frame = Frame {
            bytes: whole,
            length,
            tick: (self.position * SAMPLE as u64 + tick as u64).saturating_sub((HEAD * SAMPLE) as u64),
            signal: range.map(power).sum::<f32>() / count / full,
            noise: self.floor.power() / full,
            evidence: Evidence::Clean,
            doubts: [f32::INFINITY; ADDRESS_BITS],
        };
        if self.check(&mut frame, end, judge) {
            return Outcome::Frame(frame);
        }

        // Damaged. Now that is known where the pulses are, the rest tells how strong the noise was in each part.
        let signal = self.noise_along.measure(&self.samples, tick, &frame.bytes, bits, noise_power(self.floor.lowest));
        let levels_along = self.noise_along.levels(signal);
        end = self.read_by_magnitude(&levels_along, tick, bits);
        let by_magnitude = self.reading.best(bits);
        let bytes = self.reading.bytes(bits, end);
        if bytes != frame.bytes {
            frame.bytes = bytes;
            if self.check(&mut frame, end, judge) {
                return Outcome::Frame(frame);
            }
        }

        // Then along the carrier, if that explains the samples better.
        for round in 0..Carrier::ROUNDS {
            let along = self.noise_along.levels(self.carrier.follow(&self.iq, tick, &frame.bytes, bits, round > 0));
            let (noise_along, straight, first) = (&self.noise_along, &self.carrier.straight, self.carrier.first);
            let score = |sample: usize, ticks: usize| along[noise_along.kind(sample)].score_along(ticks, straight[sample - first]);
            self.reading.read(score, tick, 0, bits);
            if self.reading.best(bits) < by_magnitude {
                // Not one steady carrier. Go back to the magnitudes.
                end = self.read_by_magnitude(&levels_along, tick, bits);
                frame.bytes = self.reading.bytes(bits, end);
                break;
            }
            end = Reading::end(score, tick, bits);
            let bytes = self.reading.bytes(bits, end);
            if unsure && length == Length::Short && Length::of_format(crc::format(&bytes)) == Length::Long {
                // The first bit was wrong, there is more to read.
                return self.read(tick, levels, Some(Length::Long), judge);
            }
            if bytes == frame.bytes {
                break;
            }
            frame.bytes = bytes;
            if self.check(&mut frame, end, judge) {
                return Outcome::Frame(frame);
            }
        }

        // Still damaged. Turn some of the most doubtful bits around if that makes the parity right.
        let mut doubts = self.reading.doubts(bits, end);
        let residual = crc::residual(frame.bytes());
        if let Some(repair) = crc::repair(residual, &doubts[..bits], &[0], self.config.repair) {
            let repaired = frame.repaired(&repair, &doubts);
            // Turning a bit of the format around could turn it into one that has no such parity.
            if crc::check(repaired.bytes()) == Parity::Whole && self.offer(&repaired, judge) {
                return Outcome::Frame(repaired);
            }
        }
        // Or so that it leads to an aircraft or a radar that is known. Which of them depends on the format, so that has
        // to be right.
        let format = frame.format();
        if Length::of_format(format) == length {
            doubts[..FORMAT_BITS].fill(f32::INFINITY);
            let repair = crc::repair(residual, &doubts[..bits], judge.expected(format), self.config.repair);
            if let Some(repair) = repair.filter(|repair| repair.doubt <= MOST_DOUBT) {
                let repaired = frame.repaired(&repair, &doubts);
                if self.offer(&repaired, judge) {
                    return Outcome::Frame(repaired);
                }
            }
        }
        Outcome::Spoiled(bits)
    }

    /// Reads all bits again by magnitude, with the noise as it was along the frame. Returns the end of the reading.
    fn read_by_magnitude(&mut self, levels: &[Levels; NoiseAlong::KINDS], tick: usize, bits: usize) -> f32 {
        let score = |sample: usize, ticks: usize| levels[self.noise_along.kind(sample)].score(&self.bessel, ticks, self.samples[sample]);
        self.reading.read(score, tick, 0, bits);
        Reading::end(score, tick, bits)
    }

    /// Offers the frame that has just been read if its parity allows that.
    fn check(&mut self, frame: &mut Frame, end: f32, judge: &mut impl Judge) -> bool {
        frame.evidence = match crc::check(frame.bytes()) {
            Parity::Whole => Evidence::Clean,
            Parity::Interrogator(code) => Evidence::CleanForRadar(code),
            Parity::Address(address) => {
                let expected = judge.expected(frame.format());
                if !expected.is_empty() && expected.binary_search(&address).is_err() {
                    // An aircraft that is not known, a damaged frame, or noise.
                    self.refused = true;
                    return false;
                }
                let bits = frame.length.bits();
                frame.doubts.copy_from_slice(&self.reading.doubts(bits, end)[bits - ADDRESS_BITS..bits]);
                Evidence::AddressOnly
            }
            Parity::Damaged(_) | Parity::Unsupported => return false,
        };
        self.offer(frame, judge)
    }

    /// Asks whether the frame is believed, and counts it.
    fn offer(&mut self, frame: &Frame, judge: &mut impl Judge) -> bool {
        if !judge.believe(frame) {
            self.refused = true;
            return false;
        }
        match frame.evidence {
            Evidence::Clean | Evidence::CleanForRadar(_) => self.counts.clean += 1,
            Evidence::Repaired(bits) => self.counts.repaired[usize::from(bits) - 1] += 1,
            Evidence::AddressOnly => self.counts.address_only += 1,
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth::{Filter, Random, Receiver, Transmission};

    const SQUITTER: [u8; 14] = [0x8D, 0x40, 0x62, 0x1D, 0x58, 0xC3, 0x82, 0xD6, 0x90, 0xC8, 0xAC, 0x28, 0x63, 0xA7];

    fn transmission(frame: &[u8], start: f64, amplitude: f64) -> Transmission {
        Transmission { frame: frame.to_vec(), start, amplitude, phase: 0.2, ..Transmission::default() }
    }

    /// Keeps the frames that prove themselves or come from this address, like a decoder that knows it.
    fn keep(frames: &mut Vec<Frame>, address: u32) -> impl FnMut(&Frame) -> bool + '_ {
        move |frame| {
            let believed = frame.evidence != Evidence::AddressOnly || frame.address() == address;
            if believed {
                frames.push(frame.clone());
            }
            believed
        }
    }

    /// All frames of a recording.
    fn decode(recording: &[u8], address: u32) -> Vec<Frame> {
        let mut frames = Vec::new();
        let mut keep = keep(&mut frames, address);
        let mut demodulator = Demodulator::new(Config::default());
        demodulator.push(recording, &mut keep);
        demodulator.finish(&mut keep);
        drop(keep);
        frames
    }

    /// Ticks of a pulse from `start` on that fall into a sample.
    fn overlap(start: usize, sample: usize) -> usize {
        (start + PULSE).min(SAMPLE * (sample + 1)).saturating_sub(start.max(SAMPLE * sample))
    }

    /// Adds up a value over the two samples of each preamble pulse, for a preamble that starts at `tick`.
    /// `value` gets the number of the sample and the ticks that the pulse covers in it.
    fn over_preamble(tick: usize, value: impl Fn(usize, usize) -> f32) -> f32 {
        PREAMBLE_PULSES
            .iter()
            .map(|begin| {
                let start = tick + begin;
                let [first, second] = pulse(start % SAMPLE);
                value(start / SAMPLE, first) + value(start / SAMPLE + 1, second)
            })
            .sum()
    }

    #[test]
    fn magnitudes_are_right_for_every_pair() {
        let pairs: Vec<u8> = (0..=255).flat_map(|i| (0..=255).flat_map(move |q| [i, q])).collect();
        let mut out = vec![0; pairs.len() / 2];
        magnitudes(&pairs, &mut out);
        for (pair, &magnitude) in pairs.chunks_exact(2).zip(&out) {
            let exact = (2.0 * f64::from(pair[0]) - 255.0).hypot(2.0 * f64::from(pair[1]) - 255.0) * f64::from(UNIT);
            assert!((f64::from(magnitude) / exact - 1.0).abs() < 0.012, "{pair:?}: {magnitude} instead of {exact}");
        }
    }

    /// Noise that is always this strong.
    fn steady(mean: f32) -> NoiseFloor {
        NoiseFloor { mean, usual: mean, lowest: mean, ..NoiseFloor::new() }
    }

    /// Compares the quick search with a slow and exact one.
    #[test]
    fn the_quick_search_is_right() {
        let mut random = Random::new(4);
        let (mut sure, mut wrong) = (0, 0);
        for noise in [40.0, 700.0, 1100.0, 5000.0] {
            // Noise with pulses of all kinds of strength in it.
            let mut samples: Vec<f64> = (0..HEAD + BLOCK + TAIL).map(|_| noise * (0.4 + 1.2 * random.fraction())).collect();
            for start in (0..HEAD + BLOCK).step_by(130) {
                let (start, strength) = (SAMPLE * (start + 20) + (random.bits() % 5) as usize, noise * (1.0 + 3.0 * random.fraction()));
                let data = (0..16).map(|bit| PREAMBLE + BIT * bit + PULSE * (random.bits() % 2) as usize);
                for pulse in PREAMBLE_PULSES.into_iter().chain(data.collect::<Vec<_>>()) {
                    let [first, second] = pulse_ticks((start + pulse) % SAMPLE);
                    samples[(start + pulse) / SAMPLE] += strength * first;
                    samples[(start + pulse) / SAMPLE + 1] += strength * second;
                }
            }
            let samples: Vec<u16> = samples.iter().map(|&sample| sample as u16).collect();
            let (mut preambles, floor) = (Preambles::new(), steady(noise as f32));
            preambles.search(&samples, &floor, 1.5, BLOCK);
            let step = f64::from(1 << preambles.shift);
            assert!((16.0..32.0).contains(&(noise / step)), "{noise}: {step}");
            let range = |place: usize, samples_: std::ops::Range<usize>| samples_.map(|sample| f64::from(samples[HEAD - 1 + place + sample])).sum::<f64>();
            let found: Vec<f64> = (0..PLACES)
                .map(|place| {
                    let strength = |phase: usize| {
                        let single = |begin: usize| {
                            let start = SAMPLE * place + phase + begin;
                            let share = [1.0, 0.75, 0.5, 0.25, 0.0][start % SAMPLE];
                            range(start / SAMPLE, 0..1) * share + range(start / SAMPLE, 1..2) * (1.0 - share)
                        };
                        PREAMBLE_PULSES.map(single).iter().sum::<f64>() / 4.0
                    };
                    [0, 2, 4].map(strength).into_iter().fold(0.0, f64::max) / step
                })
                .collect();
            for place in 0..PLACES {
                assert!((f64::from(preambles.found[place]) - found[place]).abs() < 1.6, "{} instead of {}", preambles.found[place], found[place]);
            }
            // These samples are silent whatever the phase.
            let silent: Vec<usize> = (0..19).filter(|&sample| (0..SAMPLE).all(|phase| PREAMBLE_PULSES.iter().all(|pulse| overlap(phase + pulse, sample) == 0))).collect();
            assert_eq!(silent, [5, 6, 7, 13, 14, 15, 16, 17, 18]);
            for position in 0..BLOCK {
                let place = position + 1;
                let silence = (range(place, 4..8) + range(place, 14..18)) / 8.0 / step;
                let before = (17..=32).map(|back| f64::from(samples[HEAD + position + 15 - back])).sum::<f64>() / 16.0 / step;
                let data = range(place, 20..52) / 32.0 / step;
                let (here, noise) = (found[place], noise / step);
                // How far this place is from the nearest limit, in steps.
                let strength = (here + data) / 2.0;
                let stands_out = (strength - 0.75 * (silence + before)).max(strength - 2.25 * silence);
                let inside = [here - 1.5 * noise, data - 1.2 * noise, here - 1.25 * silence, data - 1.125 * silence, stands_out, here - found[place - 1], here - found[place + 1]].into_iter().fold(f64::INFINITY, f64::min);
                let marked = preambles.peaks.contains(&position);
                sure += usize::from(inside > 3.0);
                wrong += usize::from(inside > 3.0 && !marked || inside < -3.0 && marked);
            }
        }
        assert!(sure > 15 && wrong == 0, "{wrong} wrong, {sure} sure");
    }

    /// The parts of a sample that a pulse covers in the two that it touches.
    fn pulse_ticks(phase: usize) -> [f64; 2] {
        pulse(phase).map(|ticks| ticks as f64 / SAMPLE as f64)
    }

    /// Whatever the phase, hardly anything of the strength of a preamble gets lost.
    #[test]
    fn preambles_stand_out_in_every_phase() {
        for phase in 0..SAMPLE {
            let mut samples = [0; HEAD + BLOCK + TAIL];
            for (sample, value) in samples.iter_mut().enumerate() {
                let data = (0..16).map(|bit| PREAMBLE + BIT * bit + PULSE * (bit / 3 % 2));
                let ticks: usize = PREAMBLE_PULSES.into_iter().chain(data).map(|pulse| overlap(500 + phase + pulse, sample)).sum();
                *value = 100 + 80 * ticks as u16;
            }
            let mut preambles = Preambles::new();
            // Two of the four pulses in the right place are not enough for this.
            preambles.search(&samples, &steady(100.0), 3.8, BLOCK);
            let best = (0..2).flat_map(|sample| (0..SAMPLE).map(move |phase| (sample, phase))).map(|(sample, phase)| over_preamble(500 + SAMPLE * sample + phase, |sample, ticks| ticks as f32 * f32::from(samples[sample])) / 24.0).fold(0.0, f32::max);
            let [peak] = preambles.peaks[..] else { panic!("phase {phase}: {:?}", preambles.peaks) };
            assert!((99..=100).contains(&(HEAD + peak)), "phase {phase}: {peak}");
            let strength = strength(&samples[HEAD + peak..]);
            assert!(strength > 0.92 * best, "phase {phase}: {strength} instead of {best}");
        }
    }

    #[test]
    fn gaps_tell_a_preamble_from_data() {
        // Shares of all starts in a frame and in the air before it that seem to have silent gaps.
        for (level, noise) in [(8.0, 5.0), (12.0, 5.0), (30.0, 1.0)] {
            let mut receiver = Receiver::new(Filter::Steep, noise, 14);
            let amplitude = receiver.amplitude(level);
            let transmissions: Vec<_> = (0..200).map(|index| transmission(&SQUITTER, f64::from(index) * 400.3, amplitude)).collect();
            let recording = receiver.record(&transmissions, 400 * 201);
            let mut samples = vec![0; 400 * 201];
            magnitudes(&recording, &mut samples);
            let mean = (noise * noise * std::f64::consts::PI / 2.0).sqrt() as f32 * 2.0 * UNIT;
            let silent = |after: usize| {
                let start = |transmission: &Transmission| transmission.start as usize + after;
                let strength = |start: usize| over_preamble(start * SAMPLE, |sample, ticks| ticks as f32 * f32::from(samples[sample])) / 24.0;
                transmissions.iter().filter(|transmission| has_silent_gaps(&samples[start(transmission)..], strength(start(transmission)), mean)).count()
            };
            assert!(silent(0) >= 195, "{level} dB: only {} of 200 real starts", silent(0));
            // Places in the data that look most like a preamble are those with four pulses in the right places.
            let data = (19..240).filter(|&after| silent(after) > 100).count();
            assert!(data < 221 / 5, "{level} dB: {data} of 221 places in the data");
        }
    }

    #[test]
    fn steps_expect_the_pulses_where_they_are() {
        // Magnitudes of a perfect signal must score best with the bits that made them.
        let (levels, bessel) = (Levels::new(1e8, 1e5), Bessel::new());
        for phase in 0..SAMPLE {
            for (before, value) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
                // The bit before ends where this one starts; add a whole sample so that nothing is negative.
                let start = 3 * SAMPLE + phase;
                let pulses = [start - BIT + if before == 0 { PULSE } else { 0 }, start + if value == 0 { PULSE } else { 0 }];
                let samples: Vec<u16> = (3..6)
                    .map(|sample| (pulses.iter().map(|&pulse| overlap(pulse, sample)).sum::<usize>() * 2_000) as u16)
                    .collect();
                let step = Reading::step(|sample, ticks| levels.score(&bessel, ticks, samples[sample]), phase);
                let best = step[before][value];
                assert!(best > step[before][1 - value], "phase {phase}, bits {before} {value}: {step:?}");
                if phase > 0 {
                    // The shared sample alone tells the bit before only if it is the only difference.
                    assert!(best >= step[1 - before][value] - 1e-3 || samples[0] == 0, "phase {phase}, bits {before} {value}: {step:?}");
                }
            }
        }
    }

    #[test]
    fn noise_floor_is_right_in_silence_and_in_traffic() {
        for noise in [1.0, 3.0, 12.0] {
            let mut receiver = Receiver::new(Filter::Mean, noise, 5);
            // Magnitude 2 * UNIT per step of the converter; I and Q have their own noise, rounding adds a twelfth.
            let expected = 2.0 * (noise * noise + 1.0 / 12.0) * f64::from(2.0 * UNIT).powi(2);
            // One long frame every 400 samples: the air is busy 72 % of the time.
            let traffic: Vec<_> = (0..500).map(|index| transmission(&SQUITTER, f64::from(index) * 400.0, 60.0)).collect();
            for (name, transmissions, tolerance) in [("silence", &[][..], 0.08), ("traffic", &traffic[..], 0.35)] {
                let recording = receiver.record(transmissions, 200_000);
                let mut samples = vec![0; 200_000];
                magnitudes(&recording, &mut samples);
                let mut floor = NoiseFloor::new();
                samples.chunks_exact(BLOCK).for_each(|block| floor.update(block));
                let ratio = f64::from(floor.power()) / expected;
                assert!((ratio - 1.0).abs() < tolerance, "{name} with noise {noise}: {ratio} times the real power");
            }
        }
    }

    #[test]
    fn strong_frames_are_read_at_every_phase() {
        for filter in [Filter::Mean, Filter::Steep] {
            for part in 0..20 {
                let start = 500.0 + f64::from(part) / 20.0;
                let mut receiver = Receiver::new(filter, 3.0, part as u64);
                let amplitude = receiver.amplitude(20.0);
                let recording = receiver.record(&[transmission(&SQUITTER, start, amplitude)], 1500);
                let frames = decode(&recording, 0x40621D);
                assert_eq!(frames.len(), 1, "{filter:?}, start {start}: {frames:?}");
                assert_eq!(frames[0].bytes(), SQUITTER, "{filter:?}, start {start}");
                assert_eq!(frames[0].evidence, Evidence::Clean);
                assert_eq!((frames[0].format(), frames[0].address()), (17, 0x40621D));
                let late = frames[0].tick as f64 - start * SAMPLE as f64;
                assert!(late.abs() <= 1.5, "{filter:?}, start {start}: {late} ticks late");
            }
        }
    }

    #[test]
    fn every_format_arrives_with_the_right_evidence() {
        let address: u32 = 0x3C_4DD2;
        for (format, overlay, evidence) in [
            (0, address, Evidence::AddressOnly),
            (4, address, Evidence::AddressOnly),
            (5, address, Evidence::AddressOnly),
            (11, 0, Evidence::Clean),
            (11, 0x16, Evidence::CleanForRadar(0x16)),
            (16, address, Evidence::AddressOnly),
            (17, 0, Evidence::Clean),
            (18, 0, Evidence::Clean),
            (20, address, Evidence::AddressOnly),
            (21, address, Evidence::AddressOnly),
        ] {
            let mut frame = vec![0x9C; Length::of_format(format).bytes()];
            frame[0] = format << 3 | 5;
            frame[1..4].copy_from_slice(&address.to_be_bytes()[1..]);
            crc::seal(&mut frame, overlay);
            let mut receiver = Receiver::new(Filter::Steep, 3.0, 6);
            let amplitude = receiver.amplitude(20.0);
            let frames = decode(&receiver.record(&[transmission(&frame, 321.7, amplitude)], 1500), address);
            assert_eq!(frames.len(), 1, "DF {format}: {frames:?}");
            assert_eq!((frames[0].bytes(), frames[0].evidence), (&frame[..], evidence), "DF {format}");
            assert_eq!((frames[0].format(), frames[0].address()), (format, address), "DF {format}");
        }
    }

    #[test]
    fn a_carrier_off_frequency_does_no_harm() {
        for offset in [-1_000_000.0, -300_000.0, 300_000.0, 1_000_000.0] {
            let mut receiver = Receiver::new(Filter::Steep, 3.0, 7);
            let amplitude = receiver.amplitude(20.0);
            let recording = receiver.record(&[Transmission { offset, ..transmission(&SQUITTER, 200.3, amplitude) }], 1000);
            assert_eq!(decode(&recording, 0x40621D).len(), 1, "{offset} Hz off");
        }
    }

    #[test]
    fn it_does_not_matter_how_the_samples_are_cut() {
        let mut receiver = Receiver::new(Filter::Steep, 4.0, 8);
        let amplitude = receiver.amplitude(12.0);
        // Frames across every kind of border between blocks, the last one at the very end.
        let starts = [3.4, 700.1, 1020.9, 2047.0, 3300.6, 4096.2, 5711.9];
        let transmissions = starts.map(|start| transmission(&SQUITTER, start, amplitude));
        let recording = receiver.record(&transmissions, 6000);
        let whole = decode(&recording, 0x40621D);
        assert_eq!(whole.len(), starts.len());
        for (frame, start) in whole.iter().zip(starts) {
            assert!((frame.tick as f64 - start * 5.0).abs() <= 2.0);
        }
        for size in [1, 2, 3, 511, 2048, 2049, 4097] {
            let mut frames = Vec::new();
            let mut keep = keep(&mut frames, 0x40621D);
            let mut demodulator = Demodulator::new(Config::default());
            recording.chunks(size).for_each(|piece| demodulator.push(piece, &mut keep));
            let counts = demodulator.finish(&mut keep);
            drop(keep);
            assert_eq!(counts.samples, 6000, "{size} bytes at a time");
            assert_eq!(frames, whole, "{size} bytes at a time");
        }
    }

    /// From 15 dB above a weak noise to 12 dB more than the converter can take.
    #[test]
    fn signals_may_be_very_strong() {
        for step in 0..50 {
            let mut receiver = Receiver::new(Filter::Steep, 2.0, step);
            let amplitude = 15.9 * 1.0747f64.powi(step as i32);
            let recording = receiver.record(&[transmission(&SQUITTER, 200.0 + f64::from(step as u32) * 0.31, amplitude)], 1500);
            let frames = decode(&recording, 0x40621D);
            assert_eq!(frames.iter().map(|frame| frame.bytes()).collect::<Vec<_>>(), [SQUITTER], "amplitude {amplitude}");
        }
    }

    #[test]
    fn signal_and_noise_are_measured() {
        let mut receiver = Receiver::new(Filter::Mean, 4.0, 10);
        let recording = receiver.record(&[transmission(&SQUITTER, 2000.0, 63.75)], 4000);
        let frame = &decode(&recording, 0x40621D)[0];
        // The same from the recording itself: the data begins 19.2 samples after the start.
        let power = |sample: usize| recording[2 * sample..2 * sample + 2].iter().map(|&byte| (f32::from(byte) / 127.5 - 1.0).powi(2)).sum::<f32>();
        let signal = (2019..2287).map(power).sum::<f32>() / 268.0;
        assert!((frame.signal / signal - 1.0).abs() < 0.02, "signal {}, not {signal}", frame.signal);
        let noise = 2.0 * (16.0 + 1.0 / 12.0) / 127.5f32.powi(2);
        assert!((frame.noise / noise - 1.0).abs() < 0.05, "noise {}, not {noise}", frame.noise);
    }

    #[test]
    fn noise_in_gusts_is_neither_read_nor_believed() {
        for stronger in [3.0, 6.0, 10.0] {
            let mut receiver = Receiver::new(Filter::Steep, 4.0, 12).with_gusts(stronger);
            // A quarter of a second with ten frames that are stronger than the gusts.
            let amplitude = receiver.amplitude(stronger + 15.0);
            let transmissions: Vec<_> = (0..10).map(|index| transmission(&SQUITTER, 20_000.3 + 50_000.2 * f64::from(index), amplitude)).collect();
            let recording = receiver.record(&transmissions, 600_000);
            let mut frames = 0;
            let mut believe = |frame: &Frame| {
                let whole = frame.evidence != Evidence::AddressOnly;
                if whole {
                    assert_eq!(frame.bytes(), SQUITTER, "gusts of {stronger} dB");
                    frames += 1;
                }
                whole
            };
            let mut demodulator = Demodulator::new(Config::default());
            demodulator.push(&recording, &mut believe);
            let counts = demodulator.finish(&mut believe);
            assert_eq!(frames, 10, "gusts of {stronger} dB");
            // Noise alone looks like a preamble all the time. Hardly any of that needs a closer look.
            assert!(counts.candidates < counts.samples / 100 && counts.read < counts.candidates / 10, "gusts of {stronger} dB: {counts:?}");
        }
    }

    #[test]
    fn noise_and_silence_contain_no_frames() {
        let mut receiver = Receiver::new(Filter::Mean, 5.0, 11);
        let mut demodulator = Demodulator::new(Config::default());
        // Whatever needs no knowledge of addresses would be a mistake here.
        let mut wrong = 0;
        let mut judge = |frame: &Frame| {
            wrong += usize::from(frame.evidence != Evidence::AddressOnly);
            false
        };
        for _ in 0..10 {
            demodulator.push(&receiver.record(&[], 240_000), &mut judge);
        }
        demodulator.push(&[127; 100_000], &mut judge);
        let counts = demodulator.finish(&mut judge);
        assert_eq!(wrong, 0);
        assert!(counts.candidates > 0, "the threshold lets no noise through at all: it could be lower");
    }

    #[test]
    fn tiny_recordings_are_no_problem() {
        for length in [0, 1, 2, 3, 100, 127, 128, 129, 400, 2100, 2700] {
            assert_eq!(decode(&vec![200; length], 0x40621D), [], "{length} bytes");
        }
    }

    #[test]
    fn weak_frames_are_read_and_repairs_are_right() {
        // 400 frames with a pulse 10 dB above the noise, each with random contents.
        let mut random = Random::new(12);
        let mut receiver = Receiver::new(Filter::Steep, 5.0, 13);
        let amplitude = receiver.amplitude(10.0);
        let sent: Vec<Vec<u8>> = (0..400)
            .map(|_| {
                let mut frame: Vec<u8> = (0..14).map(|_| random.bits() as u8).collect();
                frame[0] = 0x8D;
                crc::seal(&mut frame, 0);
                frame
            })
            .collect();
        let transmissions: Vec<_> = sent
            .iter()
            .enumerate()
            .map(|(index, frame)| Transmission { phase: random.fraction(), ..transmission(frame, 600.0 * index as f64 + 100.0 * random.fraction(), amplitude) })
            .collect();
        let read = decode(&receiver.record(&transmissions, 600 * 400 + 400), 0xFFFF_FFFF);
        for frame in &read {
            let wrong = |sent: &[u8]| sent.iter().zip(frame.bytes()).map(|(a, b)| (a ^ b).count_ones()).sum::<u32>();
            let nearest = sent.iter().min_by_key(|sent| wrong(sent)).expect("400 frames");
            assert!(nearest == frame.bytes(), "{frame:02X?} was not sent. {} bits away from {nearest:02X?}", wrong(nearest));
        }
        assert!(read.len() >= 380, "only {} of 400", read.len());
        assert!(read.iter().any(|frame| matches!(frame.evidence, Evidence::Repaired(_))), "nothing was repaired");
    }

    /// Knows some aircraft and radars, like a receiver that has heard them before.
    struct Knowing {
        aircraft: Vec<u32>,
        radars: Vec<u32>,
        frames: Vec<Frame>,
    }

    impl Judge for Knowing {
        fn believe(&mut self, frame: &Frame) -> bool {
            let believed = matches!(frame.evidence, Evidence::Clean | Evidence::CleanForRadar(_)) || self.aircraft.contains(&frame.address());
            if believed {
                self.frames.push(frame.clone());
            }
            believed
        }

        fn expected(&self, format: u8) -> &[u32] {
            match format {
                0 | 4 | 5 | 16 | 20 | 21 => &self.aircraft,
                11 => &self.radars,
                _ => &[],
            }
        }
    }

    /// Replies of these aircraft in all formats that need a known address or radar, 600 samples apart.
    fn replies(aircraft: &[u32], radar: u32, number: usize, amplitude: f64, random: &mut Random) -> (Vec<Vec<u8>>, Vec<Transmission>) {
        let sent: Vec<Vec<u8>> = (0..number)
            .map(|index| {
                let (format, address) = ([0, 4, 5, 11, 16, 20, 21][index % 7], aircraft[index / 7 % aircraft.len()]);
                let mut frame: Vec<u8> = (0..Length::of_format(format).bytes()).map(|_| random.bits() as u8).collect();
                frame[0] = format << 3 | 5;
                if format == 11 {
                    frame[1..4].copy_from_slice(&address.to_be_bytes()[1..]);
                }
                crc::seal(&mut frame, if format == 11 { radar } else { address });
                frame
            })
            .collect();
        let transmissions = sent.iter().enumerate().map(|(index, frame)| Transmission { phase: random.fraction(), ..transmission(frame, 600.0 * index as f64 + 100.0 + 50.0 * random.fraction(), amplitude) });
        let transmissions = transmissions.collect();
        (sent, transmissions)
    }

    #[test]
    fn damaged_replies_of_known_aircraft_are_repaired() {
        let aircraft = vec![0x3C_4DD2, 0x40_621D, 0x4C_A2BF];
        let mut random = Random::new(32);
        let mut receiver = Receiver::new(Filter::Steep, 5.0, 33);
        let (sent, transmissions) = replies(&aircraft, 0x16, 420, receiver.amplitude(8.5), &mut random);
        let recording = receiver.record(&transmissions, 600 * 420 + 400);
        let read = |radars: Vec<u32>, config: Config| {
            let mut judge = Knowing { aircraft: aircraft.clone(), radars, frames: Vec::new() };
            let mut demodulator = Demodulator::new(config);
            demodulator.push(&recording, &mut judge);
            let counts = demodulator.finish(&mut judge);
            for frame in &judge.frames {
                // Nothing protects the code of the radar in a format 11 without repairs: a wrong bit makes another one.
                let length = if matches!(frame.evidence, Evidence::CleanForRadar(_)) { 4 } else { frame.bytes().len() };
                assert!(sent.iter().any(|sent| sent.starts_with(&frame.bytes()[..length])), "{:02X?} was not sent, {:?}", frame.bytes(), frame.evidence);
            }
            assert_eq!(counts.clean + counts.address_only + counts.repaired.iter().sum::<u64>(), judge.frames.len() as u64);
            (judge.frames.len(), judge.frames.iter().filter(|frame| matches!(frame.evidence, Evidence::Repaired(_))).count())
        };
        let (without, none) = read(vec![0x16], Config { repair: 0, ..Config::default() });
        let (with, repaired) = read(vec![0x16], Config::default());
        assert_eq!(none, 0);
        assert!(repaired >= 25 && with >= without + 25, "{with} instead of {without}, {repaired} of them repaired");
    }

    #[test]
    fn clear_frames_are_not_bent_to_known_addresses() {
        // Aircraft that nobody knows yet. Their addresses differ in one to three bits from one that is known.
        let known = 0x40_621D;
        let mut random = Random::new(34);
        let strangers: Vec<u32> = (0..60).map(|index| (0..1 + index % 3).fold(known, |address, _| address ^ 1 << (random.bits() % 24))).filter(|&address| address != known).collect();
        let mut receiver = Receiver::new(Filter::Steep, 4.0, 35);
        let (_, transmissions) = replies(&strangers, 0, 420, receiver.amplitude(18.0), &mut random);
        let mut judge = Knowing { aircraft: vec![known], radars: vec![5], frames: Vec::new() };
        let mut demodulator = Demodulator::new(Config::default());
        demodulator.push(&receiver.record(&transmissions, 600 * 420 + 400), &mut judge);
        demodulator.finish(&mut judge);
        // Those of format 11 prove themselves.
        assert!(judge.frames.len() >= 58);
        for frame in &judge.frames {
            assert!(frame.format() == 11 && frame.address() != known, "{:02X?} {:?}", frame.bytes(), frame.evidence);
        }
    }

    #[test]
    fn noise_is_measured_along_a_frame() {
        // In the middle of the frame, the noise gets three times stronger.
        let (start, middle) = (100, 253);
        let sent = transmission(&SQUITTER, start as f64, 30.0);
        let [mut recording, loud] = [(3.0, 40), (9.0, 41)].map(|(noise, seed)| Receiver::new(Filter::Mean, noise, seed).record(std::slice::from_ref(&sent), 600));
        recording[2 * middle..].copy_from_slice(&loud[2 * middle..]);
        let mut samples = vec![0; 600];
        magnitudes(&recording, &mut samples);
        let power = |noise: f32| 2.0 * (noise * noise + 1.0 / 12.0) * (2.0 * UNIT).powi(2);
        let mut along = NoiseAlong::new();
        let signal = along.measure(&samples, SAMPLE * start, &SQUITTER, LONG_BITS, power(1.5));
        assert!((signal / (60.0 * UNIT).powi(2) - 1.0).abs() < 0.15, "{signal}");
        let mean = |samples: std::ops::Range<usize>| samples.clone().map(|sample| along.power(along.kind(sample))).sum::<f32>() / samples.len() as f32;
        let (before, after) = (mean(start..middle - 12), mean(middle + 12..start + 288));
        // The mean of the whole frame has a share in both.
        let whole = NoiseAlong::WHOLE / ((2 * NoiseAlong::REACH + 1) as f32 + NoiseAlong::WHOLE);
        let expected = [3.0, 9.0].map(|noise| (1.0 - whole) * power(noise) + whole * (power(3.0) + power(9.0)) / 2.0);
        assert!((before / expected[0] - 1.0).abs() < 0.2 && (after / expected[1] - 1.0).abs() < 0.2, "{before} and {after}, not {expected:?}");
        // Every kind that occurs has its levels, and nothing is weaker than the lowest noise.
        let levels = along.levels(signal);
        assert!((start..start + 288).all(|sample| levels[along.kind(sample)].gain[SAMPLE] > 0.0));
        along.measure(&samples, SAMPLE * start, &SQUITTER, LONG_BITS, power(100.0));
        assert_eq!((along.occur, along.kind(150)), (1, 0));
    }

    /// Reads frames in short pauses of strong noise. They are weaker than that noise, but clear in the pause.
    #[test]
    fn frames_in_the_pauses_of_noise_are_read() {
        const PERIOD: usize = 3600;
        let mut quiet = Receiver::new(Filter::Steep, 3.0, 36);
        let mut random = Random::new(37);
        let amplitude = quiet.amplitude(14.0);
        let transmissions: Vec<_> = (10..110).map(|index| Transmission { phase: random.fraction(), ..transmission(&SQUITTER, (PERIOD * index + 3030) as f64 + random.fraction(), amplitude) }).collect();
        let mut recording = quiet.record(&transmissions, 110 * PERIOD);
        let loud = Receiver::new(Filter::Steep, 18.0, 38).record(&[], 110 * PERIOD);
        // Quiet at first, but then only a tenth of the time.
        for (sample, (pair, other)) in recording.chunks_exact_mut(2).zip(loud.chunks_exact(2)).enumerate() {
            if sample >= 10 * PERIOD && !(3000..3360).contains(&(sample % PERIOD)) {
                pair.copy_from_slice(other);
            }
        }
        let frames = decode(&recording, 0x40621D);
        assert!(frames.iter().all(|frame| frame.bytes() == SQUITTER));
        assert!(frames.len() >= 85, "only {} of 100", frames.len());
    }

    /// Strong frames that begin while another one is on the air which is strong as well.
    #[test]
    fn strong_frames_are_read_over_others() {
        let mut random = Random::new(39);
        let mut other = SQUITTER.to_vec();
        other[5] ^= 0xFF;
        crc::seal(&mut other, 0);
        let mut read = 0;
        for round in 0..100 {
            let start = 300.0 + random.fraction();
            let under = Transmission { phase: random.fraction(), ..transmission(&other, start - 40.0 - 180.0 * random.fraction(), 36.0) };
            let over = Transmission { phase: random.fraction(), ..transmission(&SQUITTER, start, 120.0) };
            let frames = decode(&Receiver::new(Filter::Steep, 2.0, 100 + round).record(&[under, over], 1200), 0x40621D);
            read += usize::from(frames.iter().any(|frame| frame.bytes() == SQUITTER));
        }
        assert!(read >= 95, "only {read} of 100");
    }

    #[test]
    fn a_wrong_first_bit_does_not_hide_the_length() {
        // The first bit tells the length. Put a stronger pulse into the wrong half of that bit, so that the
        // magnitudes are fooled. Only the carrier knows better: the false pulse stands at a right angle to it.
        let mut short = vec![0x5D, 0x40, 0x62, 0x1D, 0, 0, 0];
        crc::seal(&mut short, 0);
        for frame in [short, SQUITTER.to_vec()] {
            for start in [300.0, 300.2, 300.4, 300.6, 300.8] {
                let one = frame[0] >> 7 == 1;
                let mut receiver = Receiver::new(Filter::Mean, 0.0, 16);
                let recording = receiver.record(&[Transmission { phase: 0.0, ..transmission(&frame, start, 60.0) }], 1500);
                // The false half begins at tick 96 (first half) or 102 (second half) behind the start.
                let begin = (start * SAMPLE as f64).round() as usize + PREAMBLE + if one { PULSE } else { 0 };
                let mut random = Random::new(17);
                let recording: Vec<u8> = recording
                    .chunks_exact(2)
                    .enumerate()
                    .flat_map(|(sample, pair)| {
                        let (i, q) = random.normal();
                        let wrong = 90.0 * overlap(begin, sample) as f64 / SAMPLE as f64;
                        [f64::from(pair[0]) + 2.0 * i, f64::from(pair[1]) + 2.0 * q + wrong].map(|value| value.round().clamp(0.0, 255.0) as u8)
                    })
                    .collect();
                let mut samples = vec![0; 1500];
                magnitudes(&recording, &mut samples);
                let (tick, bessel) = ((start * SAMPLE as f64).round() as usize, Bessel::new());
                let levels = Levels::new((120.0 * UNIT).powi(2), 8.0 * (2.0 * UNIT).powi(2));
                let mut reading = Reading::new();
                reading.read(|sample, ticks| levels.score(&bessel, ticks, samples[sample]), tick, 0, 8);
                assert_ne!(reading.bytes(8, 0.0)[0] >> 7 == 1, one, "start {start}: this test needs a wrong first bit");
                let frames = decode(&recording, 0x40621D);
                assert_eq!(frames.iter().map(|frame| (frame.bytes(), frame.evidence)).collect::<Vec<_>>(), [(&frame[..], Evidence::Clean)], "start {start}");
            }
        }
    }

    fn explained(samples: &[u16], tick: usize, bytes: &[u8; LONG_BITS / 8], bits: usize) -> f32 {
        let mut pulses = Pulses::of_preamble(samples, tick);
        pulses.add(samples, bytes, bits / 2);
        pulses.add(samples, bytes, bits);
        pulses.explain(samples)
    }

    /// What [`explained`] does, sample by sample.
    fn explained_slowly(samples: &[u16], tick: usize, bytes: &[u8; LONG_BITS / 8], bits: usize) -> f32 {
        let (mut fit, mut share) = (0.0, 0.0);
        covered(pulses(tick, bytes, bits), |sample, ticks| {
            let covered = ticks as f32 / SAMPLE as f32;
            fit += covered * f32::from(samples[sample]);
            share += covered * covered;
        });
        fit * fit / (share * energy(samples, tick, bits) as f32)
    }

    #[test]
    fn the_matcher_finds_frames_and_knows_how_much_they_explain() {
        let (mut matcher, mut random) = (Matcher::new(), Random::new(40));
        for round in 0..200 {
            let mut receiver = Receiver::new(Filter::Mean, 1.0, round);
            let mut frame = [0; 14];
            frame.fill_with(|| random.bits() as u8);
            // 30 steps: 30 dB above this noise.
            let start = 100.0 + f64::from(round as u32 % 5) / 5.0;
            let recording = receiver.record(&[transmission(&frame, start, 45.0)], HEAD + BLOCK + TAIL);
            let mut samples = vec![0; HEAD + BLOCK + TAIL];
            magnitudes(&recording, &mut samples);
            let (tick, bytes, share) = matcher.find(&samples, 100);
            assert_eq!(tick, 500 + round as usize % 5);
            assert_eq!(bytes.expect("bits")[..Matcher::BITS / 8], frame[..Matcher::BITS / 8]);
            assert!((share - explained(&samples, tick, &frame, Matcher::BITS)).abs() < 0.002 && share > 0.95, "{share}");
            for bits in [40, 56, 112] {
                let (quickly, slowly) = (explained(&samples, tick, &frame, bits), explained_slowly(&samples, tick, &frame, bits));
                assert!((quickly - slowly).abs() < 1e-4, "{bits} bits: {quickly} {slowly}");
            }
        }
    }

    /// Not a test but a measurement: at which step do weak frames get lost?
    /// `cargo test --release -- --ignored --nocapture lost`
    #[test]
    #[ignore = "a measurement"]
    fn where_frames_get_lost() {
        const FRAMES: usize = 400;
        println!("percent of {FRAMES} DF 17 with no wrong bit / at most 2");
        println!("            |        magnitudes            |        along the carrier");
        println!("filter   dB | as in use    | right tick    | as in use    | right tick    | found  right tick+-1");
        for filter in [Filter::Mean, Filter::Steep] {
            for level in [6.0, 7.0, 8.0, 9.0, 10.0, 11.0] {
                let mut random = Random::new(20);
                let mut receiver = Receiver::new(filter, 5.0, 21);
                let amplitude = receiver.amplitude(level);
                let noise = 2.0 * (25.0 + 1.0 / 12.0) * (2.0 * UNIT).powi(2);
                let config = Config::default();
                let floor = (noise * std::f32::consts::PI / 4.0).sqrt();
                let (mut reading, mut carrier, mut preambles, mut matcher, bessel) = (Reading::new(), Carrier::new(), Preambles::new(), Matcher::new(), &Bessel::new());
                let (mut found, mut near) = (0, 0);
                let mut results = [[0; 2]; 4];
                for _ in 0..FRAMES {
                    let mut frame = [0; 14];
                    frame.fill_with(|| random.bits() as u8);
                    frame[0] = 0x8D;
                    let start = HEAD as f64 + 20.0 + random.fraction();
                    let sent = Transmission { phase: random.fraction(), offset: 150_000.0 * random.normal().0, ..transmission(&frame, start, amplitude) };
                    let recording = receiver.record(&[sent], HEAD + 360);
                    let iq: Vec<[u8; 2]> = recording.chunks_exact(2).map(|pair| [pair[0], pair[1]]).collect();
                    let mut samples = vec![0; HEAD + BLOCK + TAIL];
                    magnitudes(&recording, &mut samples);
                    preambles.search(&samples, &steady(floor), config.threshold, BLOCK);
                    let mut judge = |place: usize, bytes: &[u8; 14]| {
                        let wrong: u32 = bytes.iter().zip(&frame).map(|(a, b)| (a ^ b).count_ones()).sum();
                        results[place][0] += usize::from(wrong == 0);
                        results[place][1] += usize::from(wrong <= 2);
                    };
                    let right = (start * SAMPLE as f64).round() as usize;
                    let located = preambles
                        .peaks
                        .iter()
                        .map(|peak| HEAD + peak)
                        .filter(|at| (HEAD + 18..HEAD + 23).contains(at))
                        .max_by_key(|&at| preambles.found[at + 1 - HEAD])
                        .and_then(|at| matcher.locate(&samples, at, noise));
                    found += usize::from(located.is_some());
                    let estimated = power(&samples, pulses(right, &frame, 112), noise);
                    let used = located.map(|(tick, levels)| (0, tick, levels));
                    near += usize::from(used.as_ref().is_some_and(|used| used.1.abs_diff(right) <= 1));
                    for (place, tick, levels) in used.into_iter().chain([(1, right, Levels::new(estimated, noise))]) {
                        let score = |sample: usize, ticks: usize| levels.score(bessel, ticks, samples[sample]);
                        reading.read(score, tick, 0, 112);
                        let mut bytes = reading.bytes(112, Reading::end(score, tick, 112));
                        judge(place, &bytes);
                        for _ in 0..Carrier::ROUNDS {
                            let levels = Levels::new(carrier.follow(&iq, tick, &bytes, 112, false), noise);
                            let (straight, first) = (&carrier.straight, carrier.first);
                            let along = |sample: usize, ticks: usize| levels.score_along(ticks, straight[sample - first]);
                            reading.read(along, tick, 0, 112);
                            bytes = reading.bytes(112, Reading::end(along, tick, 112));
                        }
                        judge(place + 2, &bytes);
                    }
                }
                let share = |place: usize| format!("{:4}% {:4}%", 100 * results[place][0] / FRAMES, 100 * results[place][1] / FRAMES);
                println!("{:6} {level:4} | {}  | {}   | {}  | {}   | {:4}% {:4}%", format!("{filter:?}"), share(0), share(1), share(2), share(3), 100 * found / FRAMES, 100 * near / FRAMES);
            }
        }
    }

    /// Not a test but a measurement: how long does each step take?
    #[test]
    #[ignore = "a measurement"]
    fn how_long_each_step_takes() {
        use std::hint::black_box;
        use std::time::Instant;
        let mut receiver = Receiver::new(Filter::Steep, 5.0, 30);
        let amplitude = receiver.amplitude(12.0);
        let recording = receiver.record(&[transmission(&SQUITTER, 20.3, amplitude)], BLOCK + TAIL + HEAD);
        let iq: Vec<[u8; 2]> = recording.chunks_exact(2).map(|pair| [pair[0], pair[1]]).collect();
        let mut samples = vec![0; iq.len()];
        magnitudes(&recording, &mut samples);
        let (mut preambles, bessel) = (Box::new(Preambles::new()), &Bessel::new());
        let (mut floor, mut other_floor) = (NoiseFloor::new(), NoiseFloor::new());
        floor.update(&samples[600..600 + BLOCK / 2]);
        let noise = floor.power();
        let (mut reading, mut carrier) = (Reading::new(), Carrier::new());
        let mut matcher = Matcher::new();
        let (tick, levels) = matcher.locate(&samples, 20, noise).expect("the frame");
        // Computing time of this thread alone, so that other programs do not disturb much.
        let clock = || std::fs::read_to_string("/proc/thread-self/schedstat").unwrap().split(' ').next().unwrap().parse::<u64>().unwrap();
        let measure = |name: &str, per: f64, unit: &str, run: &mut dyn FnMut()| {
            let (start, mut rounds) = (Instant::now(), 0);
            let before = clock();
            while start.elapsed().as_millis() < 300 {
                (0..20).for_each(|_| run());
                rounds += 20;
            }
            println!("{name:32} {:9.1} ns {unit}", (clock() - before) as f64 / f64::from(rounds) / per);
        };
        let block = BLOCK as f64;
        measure("magnitudes", block, "per sample", &mut || magnitudes(black_box(&recording[..2 * BLOCK]), black_box(&mut samples.clone()[..BLOCK])));
        measure("a copy, included above", block, "per sample", &mut || { let _ = black_box(samples.clone()); });
        measure("preambles", block, "per sample", &mut || black_box(&mut preambles).search(black_box(&samples), &floor, 1.5, BLOCK));
        let step = preambles.shift;
        let mut parts = Preambles::new();
        measure("- cut", block, "per sample", &mut || Preambles::cut(black_box(&samples), step, black_box(&mut parts.coarse)));
        measure("- means of 4", block, "per sample", &mut || Preambles::means(black_box(&preambles.coarse), 1, black_box(&mut parts.four)));
        measure("- means of 16", block, "per sample", &mut || Preambles::means(black_box(&preambles.four), 4, black_box(&mut parts.sixteen)));
        let from = |sample: usize| Preambles::from(&preambles.coarse, sample);
        measure("- pulses", block, "per sample", &mut || Preambles::pulses(black_box(&mut parts.found), black_box([0, 1, 2, 3, 4, 8, 9, 10, 11, 12].map(from))));
        let parts_of = |sample: usize| Preambles::block(&preambles.coarse, sample);
        measure("- marks", block, "per sample", &mut || Preambles::mark(black_box(&mut parts.marks), &preambles.found, black_box([[30, 25], [20, 17]]), [4, 14].map(parts_of), [20, 36].map(parts_of), parts_of(17)));
        measure("noise floor", block, "per sample", &mut || other_floor.update(black_box(&samples[..BLOCK])));
        measure("locate, a frame", 1.0, "each", &mut || { let _ = black_box(matcher.locate(&samples, 20, noise).map(|found| found.0)); });
        measure("locate, only noise", 1.0, "each", &mut || { let _ = black_box(matcher.locate(&samples, 700, noise).map(|found| found.0)); });
        measure("- the columns", 1.0, "each", &mut || black_box(&mut matcher).take_in(black_box(samples[700..][..Matcher::SAMPLES].try_into().unwrap())));
        let part: &Rows = matcher.columns[..Matcher::REACH].try_into().unwrap();
        measure("- the sums", 1.0, "each", &mut || { for tick in 0..Matcher::TICKS { black_box(Matcher::SUM[tick % SAMPLE](black_box(part))); } });
        measure("- the squares of ticks", 1.0, "each", &mut || { let _ = black_box(Matcher::COVERED[black_box(3)](black_box(part))); });
        measure("- the bits", 1.0, "each", &mut || { let _ = black_box(matcher.bits(black_box(3))); });
        measure("- the energy", 1.0, "each", &mut || { let _ = black_box(energy(&samples, black_box(3500), Matcher::BITS)); });
        measure("explained, 40 bits", 1.0, "each", &mut || { let _ = black_box(explained(&samples, 3500, &SQUITTER, black_box(Matcher::BITS))); });
        let score = |sample: usize, ticks: usize| levels.score(bessel, ticks, samples[sample]);
        measure("read 112 bits by magnitude", 1.0, "each", &mut || reading.read(score, black_box(tick), 0, 112));
        let bytes = reading.bytes(112, 0.0);
        measure("bytes", 1.0, "each", &mut || { let _ = black_box(reading.bytes(112, 0.0)); });
        measure("doubts", 1.0, "each", &mut || { let _ = black_box(reading.doubts(112, 0.0)); });
        measure("follow the carrier", 1.0, "each", &mut || { let _ = black_box(carrier.follow(&iq, tick, &bytes, 112, false)); });
        let along = |sample: usize, ticks: usize| levels.score_along(ticks, carrier.straight[sample - carrier.first]);
        measure("read 112 bits along the carrier", 1.0, "each", &mut || reading.read(along, black_box(tick), 0, 112));
        let mut noise_along = NoiseAlong::new();
        measure("noise along a frame", 1.0, "each", &mut || { let _ = black_box(&mut noise_along).measure(&samples, tick, &bytes, 112, noise); });
        measure("levels for it", 1.0, "each", &mut || { let _ = black_box(noise_along.levels(black_box(1e7))); });
        let levels_along = noise_along.levels(1e7);
        let score = |sample: usize, ticks: usize| levels_along[noise_along.kind(sample)].score(bessel, ticks, samples[sample]);
        measure("read 112 bits with that noise", 1.0, "each", &mut || reading.read(score, black_box(tick), 0, 112));
        let doubts = reading.doubts(112, 0.0);
        measure("look for a repair", 1.0, "each", &mut || { let _ = black_box(crc::repair(black_box(0x123456), &doubts, &[0], 3)); });
        let known: Vec<u32> = (0..50).map(|index| 0x40_0000 + 0x1234 * index).collect();
        measure("the same with 50 aircraft", 1.0, "each", &mut || { let _ = black_box(crc::repair(black_box(0x123456), &doubts, &known, 3)); });
        measure("parity", 1.0, "each", &mut || { let _ = black_box(crc::check(black_box(&bytes))); });
    }

    #[test]
    fn directions_are_right() {
        for step in -40_000..=40_000 {
            let angle = step as f32 * 0.0123;
            let (point, (q, i)) = (Point::direction(angle), f64::from(angle).sin_cos());
            assert!((f64::from(point.i) - i).abs() < 1e-4 && (f64::from(point.q) - q).abs() < 1e-4, "{angle}: {point:?}");
        }
    }

    #[test]
    fn bessel_function_is_right() {
        let bessel = Bessel::new();
        // Values of I0 from mathematical tables. The table is read without interpolation.
        let value = |z: f32| bessel.ln_i0(Bessel::gain(z / 20_000.0), 20_000);
        for (z, i0) in [(0.0, 1.0f32), (1.0, 1.266_066), (2.0, 2.279_585), (5.0, 27.239_87), (10.0, 2_815.717)] {
            assert!((value(z) - i0.ln()).abs() < 0.13, "z = {z}");
        }
        for z in [39.9, 40.1, 100.0, 400.0] {
            let expected = z - (std::f32::consts::TAU * z).ln() / 2.0;
            assert!((value(z) - expected).abs() < 0.25, "z = {z}");
        }
        // No pulse can leave the table, however strong it is.
        let strongest = 2.0 / Levels::SPREAD;
        assert!(strongest < Bessel::END as f32, "{strongest}");
    }

    #[test]
    fn the_carrier_is_followed() {
        // Without noise, all that matters is on the direction of the carrier, however far off it is.
        for (offset, drift) in [(0.0, 0.0), (37_000.0, 0.0), (-240_000.0, 3e8), (900_000.0, -1e8)] {
            for start in [30.0, 30.3, 30.7] {
                let mut receiver = Receiver::new(Filter::Mean, 0.0, 0);
                let recording = receiver.record(&[Transmission { offset, drift, ..transmission(&SQUITTER, start, 60.0) }], 400);
                let iq: Vec<[u8; 2]> = recording.chunks_exact(2).map(|pair| [pair[0], pair[1]]).collect();
                let mut carrier = Carrier::new();
                let power = carrier.follow(&iq, (start * 5.0) as usize, &SQUITTER, 112, false);
                // So far off, the filter itself takes away a part.
                let angle = std::f64::consts::PI * f64::max(offset.abs(), 1.0) / f64::from(SAMPLE_RATE);
                let expected = (60.0 * 2.0 * UNIT * (angle.sin() / angle) as f32).powi(2);
                assert!((0.75..1.1).contains(&(power / expected)), "{offset} Hz off, start {start}: {} of the power", power / expected);
                // Next to nothing may point the other way.
                let least = carrier.straight.iter().copied().fold(0.0, f32::min);
                assert!(least > -0.12 * expected.sqrt(), "{offset} Hz off, start {start}: {least}");
            }
        }
    }
}
