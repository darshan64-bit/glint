// SPDX-FileCopyrightText: 2026 darshan64-bit
// SPDX-License-Identifier: MIT

//! Glint decodes Mode S and ADS-B transmissions on 1090 MHz.
//!
//! The program `glint` is made from this library. How it works is told in `docs/ARCHITECTURE.md`. This is the way from
//! samples to messages, with an artificial receiver:
//!
//! ```
//! use glint::identity::Addresses;
//! use glint::dsp::{Config, Demodulator, Frame};
//! use glint::synth::{Filter, Receiver, Transmission};
//!
//! // A message 15 dB above the noise.
//! let frame = vec![0x8D, 0x40, 0x62, 0x1D, 0x58, 0xC3, 0x82, 0xD6, 0x90, 0xC8, 0xAC, 0x28, 0x63, 0xA7];
//! let mut receiver = Receiver::new(Filter::Steep, 3.0, 1);
//! let amplitude = receiver.amplitude(15.0);
//! let transmission = Transmission { frame: frame.clone(), start: 500.0, amplitude, ..Transmission::default() };
//! let samples: Vec<u8> = receiver.record(&[transmission], 5000);
//!
//! let mut addresses = Addresses::new();
//! let mut received = Vec::new();
//! // Glint asks about every possible frame whether it can be believed.
//! let mut judge = |frame: &Frame| {
//!     let believed = addresses.judge(frame);
//!     if believed {
//!         received.push(frame.clone());
//!     }
//!     believed
//! };
//! let mut demodulator = Demodulator::new(Config::default());
//! demodulator.push(&samples, &mut judge);
//! demodulator.finish(&mut judge);
//!
//! assert_eq!(received.len(), 1);
//! assert_eq!((received[0].bytes(), received[0].address()), (&frame[..], 0x40621D));
//! ```

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod aircraft;
pub mod config;
pub mod cpr;
pub mod crc;
pub mod dsp;
pub mod identity;
pub mod json;
pub mod magnetic;
pub mod modes;
pub mod net;
pub mod outline;
pub mod output;
pub mod position;
pub mod receiver;
pub mod stats;
pub mod synth;
pub mod table;
pub mod web;
