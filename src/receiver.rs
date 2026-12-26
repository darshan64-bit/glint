// SPDX-FileCopyrightText: 2026 darshan64-bit
// SPDX-License-Identifier: MIT

//! The radio: an RTL-SDR stick at this computer, or one at another computer.
//!
//! Glint does not talk to the stick itself. Two programs do, which come with the drivers of the stick in every Linux
//! distribution. With a fixed gain it is `rtl_sdr`: it writes the samples into a pipe, which costs the least, but it
//! takes its settings only when it starts. If Glint is to look for the best gain, it is `rtl_tcp`: it takes orders
//! while it runs, so that no sample is lost when the gain changes. Both end when Glint ends, whatever has happened.
//!
//! A thread of its own takes the samples and puts them into blocks of memory. So there is time to spare when the
//! computer is busy with something else for a moment. And it watches the clock: if samples get lost on the way, the
//! time of arrival of all later messages would be wrong. Multilateration needs it to be right.
//!
//! If the driver ends or hangs, it is started again. The rest of Glint goes on meanwhile: other programs stay
//! connected, and the aircraft stay known. This gives up only after a minute without any samples.

use crate::dsp::SAMPLE_RATE;
use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicI32, AtomicI64, AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

/// Where the radio is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Device {
    /// A stick at this computer: its number, counted from 0, or its serial number.
    Stick(String),
    /// A computer on which `rtl_tcp` is running: name or address, and port.
    Server(String, u16),
}

/// Settings of the radio.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// Where it is.
    pub device: Device,
    /// Amplification in decibels. Without it, Glint looks for the best one.
    pub gain: Option<f32>,
    /// How far the clock of the stick is off, in millionths.
    pub off: i32,
    /// Whether to supply an amplifier at the antenna with power.
    pub bias_tee: bool,
}

/// Samples in the order they were received.
#[derive(Debug)]
pub struct Block {
    /// I and Q in turns, one byte each.
    pub samples: Vec<u8>,
    /// So many samples are missing right before these, because the driver had to be started again.
    pub silent: u64,
    /// The same, but because the stick or the driver has lost them.
    pub lost: u64,
    /// The same, but because this program was too slow.
    pub dropped: u64,
}

/// What the program and the thread that takes the samples share.
#[derive(Debug)]
struct State {
    memory: Mutex<Memory>,
    /// The gain that is wanted, by its number.
    gain: AtomicUsize,
    /// The one that the driver says it has set, in hundredths of a decibel. `i32::MIN` if it is not known.
    decibels: AtomicI32,
    running: Mutex<Running>,
    /// The folder of the thread below `/proc`, where Linux tells its computing time.
    thread: Mutex<String>,
    /// How far the clock of the stick is off, in hundredths of a millionth. `i64::MIN` if it is not known yet.
    off: AtomicI64,
    /// Why there are no more samples.
    reason: Mutex<String>,
}

/// The process of the driver. The thread takes its samples, and the program ends it if there are none.
#[derive(Debug, Default)]
struct Running {
    program: Option<Arc<Mutex<Child>>>,
    /// Computing time in milliseconds of those before it.
    ended: f64,
}

impl Running {
    /// Computing time in milliseconds of all of them.
    fn computing(&self) -> f64 {
        self.ended + self.program.as_ref().and_then(|program| Driver::computing(lock(program).id())).unwrap_or(0.0)
    }

    /// This process is about to end, and its computing time will be gone with it.
    fn end(&mut self, program: &Arc<Mutex<Child>>) {
        if self.program.as_ref().is_some_and(|running| Arc::ptr_eq(running, program)) {
            *self = Self { program: None, ended: self.computing() };
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Blocks of memory for samples. Those that were used last are used again first: they are still in the cache of the
/// processor. Usually two are enough. There are more only while the computer is late.
#[derive(Debug, Default)]
struct Memory {
    free: Vec<Vec<u8>>,
    /// Blocks that exist, wherever they are.
    count: usize,
}

impl Memory {
    /// At most 1.3 s of samples wait, in 6 MB of memory.
    const MOST: usize = 48;
    /// So many are kept when they are not needed.
    const KEPT: usize = 3;

    fn take(&mut self) -> Option<Vec<u8>> {
        self.free.pop().or_else(|| {
            (self.count < Self::MOST).then(|| {
                self.count += 1;
                vec![0; 2 * SAMPLES]
            })
        })
    }

    fn give_back(&mut self, block: Vec<u8>) {
        if self.free.len() < Self::KEPT {
            self.free.push(block);
        } else {
            self.count -= 1;
        }
    }
}

impl State {
    fn new(gain: usize) -> Self {
        Self {
            memory: Mutex::default(),
            gain: AtomicUsize::new(gain),
            decibels: AtomicI32::new(i32::MIN),
            running: Mutex::default(),
            thread: Mutex::default(),
            off: AtomicI64::new(i64::MIN),
            reason: Mutex::default(),
        }
    }

    fn memory(&self) -> MutexGuard<'_, Memory> {
        lock(&self.memory)
    }
}

/// A radio that is running.
#[derive(Debug)]
pub struct Radio {
    /// The connection to a radio at another computer.
    server: Option<TcpStream>,
    blocks: Receiver<Block>,
    state: Arc<State>,
    gains: Gains,
    automatic: Option<AutomaticGain>,
    /// So many times in a row there was no block.
    silence: u32,
}

/// Samples in a block: 27 ms.
const SAMPLES: usize = 1 << 16;

impl Radio {
    /// How long to wait for samples before the caller gets time for something else.
    const TURN: Duration = Duration::from_secs(1);
    /// After so many turns without samples, the driver hangs. Turns are counted, not seconds: if the whole computer
    /// stands still for a while, it is not the driver's fault.
    const PATIENCE: u32 = 10;
    /// After so many, a new driver has not helped either.
    const HOPE: u32 = 90;

    /// Starts to receive.
    pub fn start(settings: &Settings) -> io::Result<Self> {
        match &settings.device {
            Device::Stick(stick) => {
                let state = Arc::new(State::new(Gains::USUAL.nearest(settings.gain.unwrap_or(AutomaticGain::FIRST))));
                let failed = |error: io::Error| match error.kind() {
                    ErrorKind::Other => io::Error::other(format!("the radio does not start. {error}")),
                    _ => error,
                };
                let (driver, gains) = Driver::start(stick, settings, &state).map_err(failed)?;
                Self::receive(None, Source::Stick(driver, settings.clone()), state, gains, settings)
            }
            Device::Server(host, port) => {
                let failed = |error: io::Error| io::Error::new(error.kind(), format!("{host}:{port}: {error}"));
                let mut server = TcpStream::connect((host.as_str(), *port)).map_err(failed)?;
                let gains = Gains::greeting(&mut server)?;
                let gain = gains.nearest(settings.gain.unwrap_or(AutomaticGain::FIRST));
                let mut radio = Self::receive(Some(server.try_clone()?), Source::Server(server), Arc::new(State::new(gain)), gains, settings)?;
                radio.command(Order::Rate, SAMPLE_RATE)?;
                radio.command(Order::Frequency, 1_090_000_000)?;
                radio.command(Order::Correction, settings.off as u32)?;
                radio.command(Order::DigitalGain, 0)?;
                radio.command(Order::ManualGain, 1)?;
                radio.command(Order::GainByNumber, gain as u32)?;
                if settings.bias_tee {
                    radio.command(Order::Power, 1)?;
                }
                Ok(radio)
            }
        }
    }

    fn receive(server: Option<TcpStream>, source: Source, state: Arc<State>, gains: Gains, settings: &Settings) -> io::Result<Self> {
        let (sender, blocks) = sync_channel(Memory::MOST);
        let told = Arc::clone(&state);
        thread::Builder::new().name("radio".to_owned()).stack_size(64 * 1024).spawn(move || take_samples(source, &sender, &told))?;
        Ok(Self { server, blocks, state, gains, automatic: settings.gain.is_none().then(AutomaticGain::default), silence: 0 })
    }

    fn command(&mut self, command: Order, value: u32) -> io::Result<()> {
        let Some(server) = &mut self.server else { return Ok(()) };
        command.send(server, value).map_err(|error| io::Error::other(format!("the radio does not take commands: {error}")))
    }

    /// The next block of samples. `None` if there is none yet: then the caller has time for something else before it
    /// asks again. An error if there will not be any more.
    pub fn block(&mut self) -> io::Result<Option<Block>> {
        match self.blocks.recv_timeout(Self::TURN) {
            Ok(block) => {
                self.silence = 0;
                Ok(Some(block))
            }
            Err(RecvTimeoutError::Timeout) => {
                self.silence += 1;
                let most = if self.server.is_some() { Self::PATIENCE } else { Self::HOPE };
                if self.silence >= most {
                    return Err(io::Error::new(ErrorKind::TimedOut, "the radio does not send any samples"));
                }
                if self.silence % Self::PATIENCE == 0 {
                    // The thread notices that the driver has ended, and starts a new one.
                    if let Some(program) = &lock(&self.state.running).program {
                        let _ = lock(program).kill();
                    }
                }
                Ok(None)
            }
            Err(RecvTimeoutError::Disconnected) => Err(io::Error::other(format!("the radio has stopped. {}", lock(&self.state.reason)))),
        }
    }

    /// Gives a block back, so that its memory can be used again.
    pub fn done(&self, block: Block) {
        self.state.memory().give_back(block.samples);
    }

    /// The gain in decibels, if it is known for this kind of stick.
    pub fn gain(&self) -> Option<f32> {
        let told = self.state.decibels.load(Ordering::Relaxed);
        if told == i32::MIN { self.gains.decibels(self.state.gain.load(Ordering::Relaxed)) } else { Some(told as f32 / 100.0) }
    }

    /// How far the clock of the stick is off, in millionths. It takes ten minutes to find out.
    pub fn off(&self) -> Option<f64> {
        Some(self.state.off.load(Ordering::Relaxed)).filter(|off| *off != i64::MIN).map(|off| off as f64 / 100.0)
    }

    /// Computing time in milliseconds that was needed since the start to get the samples, by the driver and by the
    /// thread that takes them.
    pub fn computing(&self) -> f64 {
        computing_time(&lock(&self.state.thread)).unwrap_or(0) as f64 / 1e6 + lock(&self.state.running).computing()
    }

    /// Looks for a better gain, if that is left to Glint. This wants to know every second what was heard.
    pub fn adjust(&mut self, heard: &Heard) -> io::Result<()> {
        let before = self.state.gain.load(Ordering::Relaxed);
        let Some(gain) = self.automatic.as_mut().map(|automatic| automatic.judge(heard, &self.gains, before)) else { return Ok(()) };
        if gain != before {
            // A stick at this computer is told by the thread. What its driver said at the start does not count any more.
            self.state.gain.store(gain, Ordering::Relaxed);
            self.state.decibels.store(i32::MIN, Ordering::Relaxed);
            self.command(Order::GainByNumber, gain as u32)?;
            eprintln!("gain set to {}", self.gains.decibels(gain).map_or(format!("step {gain}"), |gain| format!("{gain:.1} dB")));
        }
        Ok(())
    }
}

/// What can be told to `rtl_tcp`: one byte, and a number with four bytes.
#[derive(Clone, Copy)]
enum Order {
    Frequency = 0x01,
    Rate = 0x02,
    ManualGain = 0x03,
    Correction = 0x05,
    DigitalGain = 0x08,
    GainByNumber = 0x0D,
    /// Power for an amplifier at the antenna.
    Power = 0x0E,
}

impl Order {
    fn send(self, radio: &mut TcpStream, value: u32) -> io::Result<()> {
        let mut bytes = [self as u8, 0, 0, 0, 0];
        bytes[1..].copy_from_slice(&value.to_be_bytes());
        radio.write_all(&bytes)
    }
}

/// The gains that a stick offers.
#[derive(Clone, Debug, PartialEq)]
struct Gains {
    count: usize,
    decibels: &'static [f32],
}

impl Gains {
    /// Those of the tuners R820T and R828D, which nearly all sticks have, as `rtl_test` lists them.
    const USUAL: Self = Self {
        count: 29,
        decibels: &[
            0.0, 0.9, 1.4, 2.7, 3.7, 7.7, 8.7, 12.5, 14.4, 15.7, 16.6, 19.7, 20.7, 22.9, 25.4, 28.0, 29.7, 32.8, 33.8, 36.4, 37.2, 38.6, 40.2, 42.1, 43.4, 43.9, 44.5, 48.0, 49.6,
        ],
    };

    /// Reads how `rtl_tcp` begins: four letters, the kind of tuner and the number of its gains.
    fn greeting(radio: &mut TcpStream) -> io::Result<Self> {
        let mut greeting = [0; 12];
        radio.set_read_timeout(Some(Radio::TURN * Radio::PATIENCE))?;
        radio.read_exact(&mut greeting).map_err(|_| io::Error::other("the radio does not answer"))?;
        radio.set_read_timeout(None)?;
        if !greeting.starts_with(b"RTL0") {
            return Err(io::Error::new(ErrorKind::InvalidData, "this is no server for RTL-SDR sticks"));
        }
        let number = |at: usize| u32::from_be_bytes([greeting[at], greeting[at + 1], greeting[at + 2], greeting[at + 3]]);
        Ok(Self::of(number(4), number(8) as usize))
    }

    fn of(tuner: u32, count: usize) -> Self {
        let usual = matches!(tuner, 5 | 6) && count == Self::USUAL.count;
        if usual { Self::USUAL } else { Self { count: count.max(1), decibels: &[] } }
    }

    fn decibels(&self, gain: usize) -> Option<f32> {
        self.decibels.get(gain).copied()
    }

    /// The gain that is about so many decibels higher or lower, but at least one step.
    fn changed(&self, gain: usize, decibels: f64) -> usize {
        let step = if decibels > 0.0 { (gain + 1).min(self.count - 1) } else { gain.saturating_sub(1) };
        let Some(wanted) = self.decibels(gain).map(|now| self.nearest(now + decibels as f32)) else { return step };
        if decibels > 0.0 { wanted.max(step) } else { wanted.min(step) }
    }

    /// The gain that is closest to so many decibels. If they are not known, the highest one is a good start.
    fn nearest(&self, wanted: f32) -> usize {
        let distance = |gain: &usize| (self.decibels[*gain] - wanted).abs();
        (0..self.decibels.len()).min_by(|a, b| distance(a).total_cmp(&distance(b))).unwrap_or(self.count - 1)
    }
}

/// What was heard in the last seconds, to judge the gain.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Heard {
    messages: u64,
    /// Those that nearly filled the converter.
    overdriven: u64,
    noise: f64,
    measured: u32,
}

impl Heard {
    /// From this power on, a signal counts as too strong: 3 dB below what fills the converter.
    const STRONG: f32 = 0.5;

    /// Takes in the strength of a message as a fraction of what fills the converter.
    pub fn signal(&mut self, power: f32) {
        self.messages += 1;
        self.overdriven += u64::from(power > Self::STRONG);
    }

    /// Takes in the strength of the noise in a quiet moment, in the same way.
    pub fn noise(&mut self, power: f32) {
        self.noise += f64::from(power);
        self.measured += 1;
    }

    fn add(&mut self, other: &Self) {
        self.messages += other.messages;
        self.overdriven += other.overdriven;
        self.noise += other.noise;
        self.measured += other.measured;
    }
}

/// Looks for the best gain. It should be so high that the noise of the receiver covers the steps of its converter,
/// which has only 8 bits. Any more is of no use, but makes near aircraft too loud.
///
/// It is found in the first seconds. After that it only changes for a good reason that lasts: the strength of the noise
/// comes and goes, and so do near aircraft.
#[derive(Clone, Debug, Default, PartialEq)]
struct AutomaticGain {
    /// What was heard since the last decision, and for how many seconds.
    heard: Heard,
    seconds: u32,
    /// Decisions so far.
    count: u32,
}

impl AutomaticGain {
    /// Where the search begins, in decibels.
    const FIRST: f32 = 42.1;
    /// The noise should be at least this strong: 12 dB above that of the converter itself.
    const NOISE: f64 = 1.6e-4;
    /// Above this, 26 dB below what the converter can take, only the range for strong signals gets smaller.
    const TOO_MUCH: f64 = 2.5e-3;
    /// So many decisions belong to the search, one each second. After that there is one every five minutes.
    const SEARCH: u32 = 10;
    const PATIENCE: u32 = 300;

    /// The gain to use from now on.
    fn judge(&mut self, heard: &Heard, gains: &Gains, gain: usize) -> usize {
        self.heard.add(heard);
        self.seconds += 1;
        let search = self.count < Self::SEARCH;
        if self.heard.measured == 0 || !search && self.seconds < Self::PATIENCE {
            return gain;
        }
        let Heard { messages, overdriven, noise, measured } = std::mem::take(&mut self.heard);
        (self.seconds, self.count) = (0, self.count + 1);
        let noise = noise / f64::from(measured);
        // The noise gets louder by as much as the gain is changed.
        let missing = |wanted: f64| 10.0 * (wanted / noise.max(1e-9)).log10();
        // A gain that has proven itself is only given up if the noise is 3 dB too weak, and no aircraft too loud.
        let quiet = if search { noise < Self::NOISE } else { noise < Self::NOISE / 2.0 && 100 * overdriven <= messages };
        if messages >= 50 && 10 * overdriven > messages && !search {
            gain.saturating_sub(1)
        } else if noise > Self::TOO_MUCH {
            gains.changed(gain, missing(Self::TOO_MUCH))
        } else if quiet {
            gains.changed(gain, missing(Self::NOISE))
        } else {
            gain
        }
    }
}

/// Notices lost samples. They arrive in pieces, some of them late, but never early. So if even the quickest pieces of
/// two seconds are later than those before, there is something missing.
#[derive(Clone, Debug)]
struct Watch {
    /// Samples up to now, with those that were lost.
    samples: u64,
    /// When the current two seconds began, and how many pieces came since then.
    began: f64,
    pieces: u32,
    /// How late the quickest of them was, in seconds.
    quickest: f64,
    /// The same for the time before.
    usual: Option<f64>,
    /// When the measurement of the speed began, and how late the samples were then.
    first: Option<(f64, f64)>,
    /// How far the clock is off, in millionths.
    off: Option<f64>,
}

impl Watch {
    const WINDOW: f64 = 2.0;
    const PIECES: u32 = 20;
    /// Less than this could be chance.
    const LEAST: f64 = 0.015;

    fn new() -> Self {
        Self { samples: 0, began: 0.0, pieces: 0, quickest: f64::INFINITY, usual: None, first: None, off: None }
    }

    /// The stick was off for a moment. Now, so many seconds after the start, the first samples arrive again. Returns
    /// about how many are missing before them.
    fn resumed(&mut self, samples: u64, now: f64) -> u64 {
        let expected = (now - self.usual.unwrap_or(0.0)).max(0.0) * f64::from(SAMPLE_RATE);
        let lost = (expected as u64).saturating_sub(self.samples + samples);
        *self = Self { samples: self.samples + lost, began: now, usual: self.usual, off: self.off, ..Self::new() };
        lost
    }

    /// So many samples have arrived, so many seconds after the start. Returns how many are missing before them.
    fn arrived(&mut self, samples: u64, now: f64) -> u64 {
        self.samples += samples;
        let rate = f64::from(SAMPLE_RATE);
        self.quickest = self.quickest.min(now - self.samples as f64 / rate);
        self.pieces += 1;
        if now - self.began < Self::WINDOW || self.pieces < Self::PIECES {
            return 0;
        }
        let late = std::mem::replace(&mut self.quickest, f64::INFINITY);
        (self.began, self.pieces) = (now, 0);
        let missing = self.usual.map_or(0.0, |usual| late - usual);
        if missing > Self::LEAST {
            let lost = (missing * rate) as u64;
            self.samples += lost;
            return lost;
        }
        self.usual = Some(late);
        // The clock of the stick runs a little too fast or too slow, so that the samples come earlier and earlier or
        // later and later. The first seconds do not count, they are still in disorder.
        match self.first {
            None if now > 10.0 && self.off.is_none() => self.first = Some((now, late)),
            Some((then, before)) if now - then > 600.0 => self.off = Some((before - late) / (now - then) * 1e6),
            _ => {}
        }
        0
    }
}

/// Where the samples come from.
#[derive(Debug)]
enum Source {
    Stick(Driver, Settings),
    Server(TcpStream),
}

impl Source {
    /// Fills a block.
    fn read(&mut self, samples: &mut [u8]) -> io::Result<()> {
        match self {
            Self::Stick(driver, _) => driver.samples.read(samples),
            Self::Server(server) => server.read_exact(samples),
        }
    }
}

/// Takes the samples until there are no more. This thread must never be late. So it does nothing else, above all nothing
/// that is needed only now and then: when memory is short, Linux throws such parts of a program out, and reads them from
/// the card again when they are needed. That can take seconds.
fn take_samples(mut source: Source, blocks: &SyncSender<Block>, state: &Arc<State>) {
    *lock(&state.thread) = std::fs::read_link("/proc/thread-self").map(|folder| folder.to_string_lossy().into_owned()).unwrap_or_default();
    // Without an error, the program has ended.
    let Err(error) = pass_on(&mut source, blocks, state) else { return };
    // The other end of the channel notices that this one is gone, and looks here why.
    *lock(&state.reason) = error.to_string();
}

fn pass_on(source: &mut Source, blocks: &SyncSender<Block>, state: &Arc<State>) -> io::Result<()> {
    let start = Instant::now();
    let mut watch = Watch::new();
    let mut spare = Vec::new();
    let (mut silent, mut lost, mut dropped, mut resumed) = (0, 0, 0, false);
    // When the last samples came, and whether the driver has failed since then.
    let (mut last, mut failed) = (None::<Instant>, false);
    loop {
        // If there is no memory left, the samples have to be thrown away. But they are counted.
        let mut block = state.memory().take();
        if block.is_none() {
            spare.resize(2 * SAMPLES, 0);
        }
        if let Err(error) = source.read(block.as_mut().unwrap_or(&mut spare)) {
            block.into_iter().for_each(|samples| state.memory().give_back(samples));
            let Source::Stick(driver, settings) = &mut *source else { return Err(error) };
            let reason = driver.last_words();
            // If it has worked until now, the stick was perhaps only unplugged for a moment.
            if !last.is_some_and(|last| last.elapsed() < Driver::HOPE) {
                return Err(io::Error::other(reason));
            }
            if !std::mem::replace(&mut failed, true) {
                eprintln!("the radio has stopped, starting it again. {reason}");
            }
            thread::sleep(Duration::from_secs(1));
            driver.renew(settings, state);
            resumed = true;
            continue;
        }
        if std::mem::take(&mut failed) {
            eprintln!("the radio works again after {:.0} s", last.map_or(0.0, |last| last.elapsed().as_secs_f64()));
        }
        last = Some(Instant::now());
        let now = start.elapsed().as_secs_f64();
        if std::mem::take(&mut resumed) {
            silent += watch.resumed(SAMPLES as u64, now);
        }
        lost += watch.arrived(SAMPLES as u64, now);
        match block {
            Some(samples) => {
                if blocks.send(Block { samples, silent, lost, dropped }).is_err() {
                    return Ok(());
                }
                (silent, lost, dropped) = (0, 0, 0);
            }
            None => dropped += SAMPLES as u64,
        }
        if let Some(off) = watch.off {
            state.off.store((off * 100.0) as i64, Ordering::Relaxed);
        }
        if let Source::Stick(driver, _) = source {
            driver.adjust(state.gain.load(Ordering::Relaxed));
        }
    }
}

/// Computing time of a process or thread in nanoseconds, from Linux.
pub fn computing_time(whose: &str) -> Option<u64> {
    std::fs::read_to_string(format!("/proc/{whose}/schedstat")).ok()?.split_whitespace().next()?.parse().ok()
}

/// The program that talks to the stick.
#[derive(Debug)]
struct Driver {
    program: Arc<Mutex<Child>>,
    samples: Samples,
    /// Listens to what the program says, and gives back its last words.
    listener: Option<thread::JoinHandle<String>>,
    /// The number of the gain that it knows.
    gain: usize,
    state: Arc<State>,
}

/// How the samples come from the driver.
#[derive(Debug)]
enum Samples {
    /// From `rtl_sdr`. It ends when nobody reads any more.
    Pipe(ChildStdout),
    /// From `rtl_tcp`, which also takes orders here.
    Connection(TcpStream),
    /// It does not run, and this is why.
    Nothing(String),
}

impl Samples {
    fn read(&mut self, samples: &mut [u8]) -> io::Result<()> {
        match self {
            Self::Pipe(pipe) => pipe.read_exact(samples),
            Self::Connection(connection) => connection.read_exact(samples),
            Self::Nothing(_) => Err(ErrorKind::NotConnected.into()),
        }
    }
}

impl Driver {
    /// If it does not work any more, there are new attempts for so long.
    const HOPE: Duration = Duration::from_secs(60);

    /// Starts it with the gain that is wanted now. Also returns the gains that the stick offers.
    fn start(stick: &str, settings: &Settings, state: &Arc<State>) -> io::Result<(Self, Gains)> {
        if settings.bias_tee {
            Self::supply_power(stick, state)?;
        }
        let wanted = state.gain.load(Ordering::Relaxed);
        // 0 would leave the gain to the stick, which does not know what to listen to.
        let decibels = Gains::USUAL.decibels(wanted).unwrap_or(AutomaticGain::FIRST).max(0.1).to_string();
        let off = settings.off.to_string();
        let mut arguments = vec!["-d", stick, "-g", &decibels, "-f", "1090000000", "-s", "2400000"];
        if settings.gain.is_some() {
            if settings.off != 0 {
                arguments.extend(["-p", &off]);
            }
            // The size of its buffers is that of a block. It has 15 of them: 0.4 s, in 2 MB of memory.
            arguments.extend(["-b", "131072", "-"]);
            let mut driver = Self::run("rtl_sdr", &arguments, state)?;
            driver.gain = wanted;
            return Ok((driver, Gains::USUAL));
        }
        if settings.off != 0 {
            arguments.extend(["-P", &off]);
        }
        // Any port that is free, and only for programs on this computer.
        let address = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?.local_addr()?;
        let port = address.port().to_string();
        // Its buffers are twice as big. If Glint is late, it keeps 32 more of them.
        arguments.extend(["-a", "127.0.0.1", "-p", &port, "-b", "8", "-n", "32"]);
        let mut driver = Self::run("rtl_tcp", &arguments, state)?;
        // It answers as soon as the stick is ready.
        let start = Instant::now();
        let mut connection = loop {
            match TcpStream::connect(address) {
                Ok(connection) => break connection,
                Err(_) if start.elapsed() < Radio::TURN * Radio::PATIENCE && matches!(lock(&driver.program).try_wait(), Ok(None)) => thread::sleep(Duration::from_millis(50)),
                Err(_) => return Err(io::Error::other(driver.last_words())),
            }
        };
        let gains = Gains::greeting(&mut connection)?;
        driver.samples = Samples::Connection(connection);
        // Another kind of tuner has other gains.
        let gain = if wanted < gains.count { wanted } else { gains.nearest(AutomaticGain::FIRST) };
        state.gain.store(gain, Ordering::Relaxed);
        driver.adjust(gain);
        Ok((driver, gains))
    }

    /// Starts it again. If that fails, the next attempt to read tells why.
    fn renew(&mut self, settings: &Settings, state: &Arc<State>) {
        let Device::Stick(stick) = &settings.device else { return };
        match Self::start(stick, settings, state) {
            Ok((driver, _)) => *self = driver,
            Err(error) => self.samples = Samples::Nothing(error.to_string()),
        }
    }

    /// Tells the program which gain is wanted, if that is news.
    fn adjust(&mut self, gain: usize) {
        if gain != self.gain {
            if let Samples::Connection(connection) = &mut self.samples {
                // If it does not take orders any more, it does not send samples either. Then it is started again.
                let _ = Order::GainByNumber.send(connection, gain as u32);
            }
            self.gain = gain;
        }
    }

    /// Switches on the power for an amplifier at the antenna. It stays on until the stick is unplugged, so this is
    /// done again before every start of the driver.
    fn supply_power(stick: &str, state: &Arc<State>) -> io::Result<()> {
        let mut tool = Self::run("rtl_biast", &["-d", stick, "-b", "1"], state)?;
        let start = Instant::now();
        while start.elapsed() < Radio::TURN * Radio::PATIENCE {
            // The lock is free in between, so that the program can also be ended from outside.
            let ended = lock(&tool.program).try_wait()?;
            match ended {
                Some(result) if result.success() => return Ok(()),
                Some(_) => return Err(io::Error::other(tool.last_words())),
                None => thread::sleep(Duration::from_millis(20)),
            }
        }
        Err(io::Error::other(format!("The program rtl_biast does not end. {}", tool.last_words())))
    }

    fn run(program: &str, arguments: &[&str], state: &Arc<State>) -> io::Result<Self> {
        let missing = |error: io::Error| match error.kind() {
            ErrorKind::NotFound => io::Error::new(ErrorKind::NotFound, format!("the program {program} is missing. It is in the package rtl-sdr of your Linux distribution")),
            kind => io::Error::new(kind, format!("cannot start the program {program}: {error}")),
        };
        let mut command = Command::new(program);
        if program == "rtl_tcp" {
            // It waits for connections, so it would not notice that Glint has ended, and keep the stick for itself.
            // This tool, which is part of nearly every Linux, tells the system to end it then. If it was only asked to
            // end, it would finish with this connection and wait for the next one.
            let with_glint = ["--pdeathsig", "KILL"];
            let there = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).any(|folder| folder.join(program).is_file());
            if there && Command::new("setpriv").args(with_glint).arg("true").stderr(Stdio::null()).status().is_ok_and(|result| result.success()) {
                command = Command::new("setpriv");
                command.args(with_glint).arg(program);
            }
            // It notes every order. Nobody would read that.
            command.stdout(Stdio::null());
        } else {
            command.stdout(Stdio::piped());
        }
        let mut child = command.args(arguments).stdin(Stdio::null()).stderr(Stdio::piped()).spawn().map_err(missing)?;
        let (samples, output) = (child.stdout.take().map_or(Samples::Nothing(String::new()), Samples::Pipe), child.stderr.take());
        let mut driver = Self { program: Arc::new(Mutex::new(child)), samples, listener: None, gain: usize::MAX, state: Arc::clone(state) };
        lock(&state.running).program = Some(Arc::clone(&driver.program));
        if let Some(output) = output {
            let state = Arc::clone(state);
            driver.listener = Some(thread::Builder::new().name("driver".to_owned()).stack_size(64 * 1024).spawn(move || listen(output, &state.decibels))?);
        }
        Ok(driver)
    }

    /// Computing time of its process in milliseconds since the start.
    fn computing(process: u32) -> Option<f64> {
        let text = std::fs::read_to_string(format!("/proc/{process}/stat")).ok()?;
        // Behind the name, which may contain anything, the times are the 12th and 13th number, in hundredths of a second.
        let times = text.rsplit_once(')')?.1.split_whitespace().skip(11).take(2);
        Some(times.map_while(|time| time.parse::<u64>().ok()).sum::<u64>() as f64 * 10.0)
    }

    /// Lets the program end, and waits for it.
    fn stop(&mut self) {
        lock(&self.state.running).end(&self.program);
        // `rtl_sdr` ends as soon as it finds out that nobody reads any more. `rtl_tcp` would wait for the next one.
        if let Samples::Pipe(pipe) = std::mem::replace(&mut self.samples, Samples::Nothing(String::new())) {
            drop(pipe);
            for _ in 0..60 {
                if let Ok(Some(_)) = lock(&self.program).try_wait() {
                    return;
                }
                thread::sleep(Duration::from_millis(50));
            }
        }
        let mut program = lock(&self.program);
        let _ = program.kill();
        let _ = program.wait();
    }

    /// Ends the program, and returns the last things that it has said: usually why it does not work.
    fn last_words(&mut self) -> String {
        if let Samples::Nothing(reason) = &self.samples {
            if !reason.is_empty() {
                return reason.clone();
            }
        }
        self.stop();
        format!("Its driver says: {}", self.listener.take().and_then(|listener| listener.join().ok()).unwrap_or_default())
    }
}

/// Listens to what the driver says until it ends. Notes down the gain, and returns the last lines.
fn listen(output: impl Read, gain: &AtomicI32) -> String {
    let mut words = VecDeque::new();
    for line in BufReader::with_capacity(256, output).split(b'\n').map_while(Result::ok) {
        let line = String::from_utf8_lossy(&line).trim().to_owned();
        let decibels = line.strip_prefix("Tuner gain set to ").and_then(|text| text.split(' ').next()?.parse::<f32>().ok());
        if let Some(decibels) = decibels {
            gain.store((decibels * 100.0).round() as i32, Ordering::Relaxed);
        }
        if line.is_empty() {
            continue;
        }
        if words.len() == 6 {
            words.pop_front();
        }
        words.push_back(line);
    }
    Vec::from(words).join(". ")
}

impl Drop for Driver {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth::Random;
    use std::net::TcpListener;

    /// A server like `rtl_tcp`: greets, sends samples that count up, and notes down the commands.
    fn server(blocks: usize) -> (u16, thread::JoinHandle<Vec<[u8; 5]>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let run = move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.write_all(b"RTL0\0\0\0\x05\0\0\0\x1D").unwrap();
            for block in 0..blocks {
                stream.write_all(&vec![block as u8; 2 * SAMPLES]).unwrap();
            }
            stream.shutdown(std::net::Shutdown::Write).unwrap();
            let mut commands = Vec::new();
            let mut command = [0; 5];
            while stream.read_exact(&mut command).is_ok() {
                commands.push(command);
            }
            commands
        };
        (port, thread::spawn(run))
    }

    fn settings(port: u16, gain: Option<f32>) -> Settings {
        Settings { device: Device::Server("127.0.0.1".to_owned(), port), gain, off: -2, bias_tee: gain.is_some() }
    }

    /// The next block, however long it takes.
    fn next(radio: &mut Radio) -> io::Result<Block> {
        loop {
            if let Some(block) = radio.block()? {
                return Ok(block);
            }
        }
    }

    #[test]
    fn samples_arrive_in_order_and_settings_get_there() {
        let (port, server) = server(40);
        let mut radio = Radio::start(&settings(port, Some(43.0))).unwrap();
        assert_eq!(radio.gain(), Some(43.4));
        let mut received = 0;
        while let Ok(block) = next(&mut radio) {
            // If this computer is busy, some may be dropped. Then it is known how many.
            received += (block.dropped / SAMPLES as u64) as usize;
            assert!(block.samples.iter().all(|&sample| usize::from(sample) == received), "{received}");
            received += 1;
            radio.done(block);
        }
        assert!(received > 30, "{received}");
        assert!(next(&mut radio).unwrap_err().to_string().starts_with("the radio has stopped"));
        // A fixed gain stays.
        radio.adjust(&Heard::default()).unwrap();
        drop(radio);
        let commands = server.join().unwrap();
        assert_eq!(commands[..2], [[2, 0x00, 0x24, 0x9F, 0x00], [1, 0x40, 0xF8, 0x14, 0x80]]);
        assert_eq!(commands[2..], [[5, 0xFF, 0xFF, 0xFF, 0xFE], [8, 0, 0, 0, 0], [3, 0, 0, 0, 1], [13, 0, 0, 0, 24], [14, 0, 0, 0, 1]]);
    }

    #[test]
    fn something_else_is_no_radio() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let other = thread::spawn(move || listener.accept().unwrap().0.write_all(b"HTTP/1.1 400 Bad Request\r\n").unwrap());
        assert_eq!(Radio::start(&settings(port, None)).unwrap_err().kind(), ErrorKind::InvalidData);
        other.join().unwrap();
        // Nothing at all listens on this one.
        assert!(Radio::start(&settings(1, None)).unwrap_err().to_string().starts_with("127.0.0.1:1: "));
    }

    #[test]
    fn gains() {
        let usual = Gains::of(5, 29);
        assert_eq!([0.0, 20.0, 43.0, 100.0].map(|wanted| usual.decibels(usual.nearest(wanted))), [Some(0.0), Some(19.7), Some(43.4), Some(49.6)]);
        let other = Gains::of(3, 7);
        assert_eq!((other.nearest(20.0), other.decibels(6)), (6, None));
    }

    #[test]
    fn the_gain_finds_its_place() {
        let heard = |messages: u64, overdriven: u64, noise: f32| {
            let mut all = Heard::default();
            (0..messages).for_each(|index| all.signal(if index < overdriven { 0.9 } else { 0.1 }));
            all.noise(noise);
            all
        };
        let mut automatic = AutomaticGain::default();
        // At first every second counts. A little too quiet: one step more. 6 dB too quiet: from 37.2 to 43.4 dB.
        // Loud noise: 6 dB less. Loud aircraft do not count yet.
        let search = [heard(0, 0, 1.5e-4), heard(0, 0, 4e-5), heard(0, 0, 1e-2), heard(100, 50, 4e-4), Heard::default()];
        assert_eq!(search.map(|heard| automatic.judge(&heard, &Gains::USUAL, 20)), [21, 24, 16, 20, 20]);
        while automatic.count < AutomaticGain::SEARCH {
            assert_eq!(automatic.judge(&heard(0, 0, 4e-4), &Gains::USUAL, 20), 20);
        }
        // Later it takes minutes, and more than a little.
        let mut later = |heard: Heard| {
            (1..AutomaticGain::PATIENCE).for_each(|second| assert_eq!(automatic.judge(&heard, &Gains::USUAL, 20), 20, "second {second}"));
            automatic.judge(&heard, &Gains::USUAL, 20)
        };
        assert_eq!([heard(2, 0, 1e-4), heard(2, 0, 4e-5), heard(2, 0, 1e-2)].map(&mut later), [20, 24, 16]);
        // Half of the messages are too loud. But if there are only a few, that says nothing.
        assert_eq!((later(heard(2, 1, 4e-4)), later(heard(0, 0, 4e-4))), (19, 20));
        // Little noise, but one of twenty is too loud: both have to put up with it.
        let mut second = 0;
        let mut now = || {
            second += 1;
            heard(20, u64::from(second % 20 == 0) * 20, 4e-5)
        };
        assert!((0..3 * AutomaticGain::PATIENCE).all(|_| automatic.judge(&now(), &Gains::USUAL, 20) == 20));
        // At the ends, and with a stick whose gains are not known.
        let other = Gains::of(3, 7);
        assert_eq!((Gains::USUAL.changed(28, 3.0), Gains::USUAL.changed(0, -3.0), other.changed(3, 9.0), other.changed(3, -9.0), other.changed(6, 1.0)), (28, 0, 4, 2, 6));
    }

    /// Pieces of 54 ms arrive late by up to 40 ms, and the clock of the stick is 20 millionths fast.
    #[test]
    fn lost_samples_are_noticed() {
        let mut random = Random::new(8);
        let mut watch = Watch::new();
        let (piece, rate) = (131_072u64, f64::from(SAMPLE_RATE) * 1.000_02);
        let (mut sent, mut noticed) = (0u64, Vec::new());
        for index in 0..40_000u32 {
            sent += piece;
            // 100 ms are lost, and later 25 ms.
            sent += match index {
                10_000 => 240_000,
                20_000 => 60_000,
                _ => 0,
            };
            let mut late = 0.04 * random.fraction().powi(2);
            // Once, the computer stands still for three seconds.
            if (30_000..30_055).contains(&index) {
                late += 0.054 * f64::from(30_055 - index);
            }
            let lost = watch.arrived(piece, sent as f64 / rate + late);
            if lost > 0 {
                noticed.push((index, lost));
            }
        }
        let [(first, hundred), (second, twenty_five)] = noticed[..] else { panic!("{noticed:?}") };
        assert!((10_000..10_080).contains(&first) && hundred.abs_diff(240_000) < 4_000, "{noticed:?}");
        assert!((20_000..20_080).contains(&second) && twenty_five.abs_diff(60_000) < 4_000, "{noticed:?}");
        assert!((watch.off.unwrap() - 20.0).abs() < 2.0, "{:?}", watch.off);
    }

    #[test]
    fn memory_is_used_again_and_is_limited() {
        let mut memory = Memory::default();
        let first = memory.take().unwrap();
        let place = first.as_ptr();
        memory.give_back(first);
        assert_eq!((memory.take().map(|block| (block.as_ptr(), block.len())), memory.count), (Some((place, 2 * SAMPLES)), 1));
        let many: Vec<_> = std::iter::from_fn(|| memory.take()).collect();
        assert_eq!((many.len(), memory.count), (Memory::MOST - 1, Memory::MOST));
        many.into_iter().for_each(|block| memory.give_back(block));
        assert_eq!((memory.free.len(), memory.count), (Memory::KEPT, Memory::KEPT + 1));
    }

    /// Runs a shell in place of the driver.
    fn shell(script: &str, state: &Arc<State>) -> Driver {
        Driver::run("sh", &["-c", script], state).unwrap()
    }

    #[test]
    fn the_driver_ends_with_glint() {
        let state = Arc::new(State::new(3));
        // Like the real one, it writes until nobody reads any more.
        let mut driver = shell("echo Found a stick >&2; exec cat /dev/zero", &state);
        let mut samples = vec![1; 2 * SAMPLES];
        driver.samples.read(&mut samples).unwrap();
        assert!(samples.iter().all(|&sample| sample == 0));
        assert!(Driver::computing(lock(&driver.program).id()).is_some());
        let start = Instant::now();
        driver.stop();
        assert!(start.elapsed() < Duration::from_secs(2) && lock(&driver.program).try_wait().unwrap().is_some());
        // One that ends by itself, and why.
        let mut driver = shell("echo >&2; echo No supported devices found. >&2; exit 1", &state);
        assert!(driver.samples.read(&mut [0]).is_err());
        assert_eq!(driver.last_words(), "Its driver says: No supported devices found.");
        let error = Driver::run("a-program-that-does-not-exist", &[], &state).unwrap_err().to_string();
        assert!(error.contains("a-program-that-does-not-exist is missing") && error.contains("rtl-sdr"), "{error}");
    }

    #[test]
    fn it_is_known_why_there_are_no_samples() {
        let (settings, state) = (Settings { device: Device::Stick("0".to_owned()), gain: Some(2.7), off: 0, bias_tee: false }, Arc::new(State::new(3)));
        let driver = shell("echo Tuner gain set to 2.60 dB. >&2; for line in 1 2 3 4 5 6; do echo $line >&2; done", &state);
        let mut radio = Radio::receive(None, Source::Stick(driver, settings.clone()), state, Gains::USUAL, &settings).unwrap();
        assert_eq!(next(&mut radio).unwrap_err().to_string(), "the radio has stopped. Its driver says: 1. 2. 3. 4. 5. 6");
        // The driver knows better than the table.
        assert_eq!(radio.gain(), Some(2.6));
    }

    /// Every new driver begins at 0 again, but the sum must never get smaller.
    #[test]
    fn computing_time_adds_up() {
        let state = Arc::new(State::new(3));
        let mut before = 0.0;
        for _ in 0..2 {
            let mut driver = shell("i=0; while [ $i -lt 200000 ]; do i=$((i + 1)); done; exec cat /dev/zero", &state);
            // It has done its work when the first sample arrives.
            driver.samples.read(&mut [0]).unwrap();
            let now = lock(&state.running).computing();
            assert!(now > before, "{now} after {before}");
            driver.stop();
            before = lock(&state.running).computing();
            assert!(before >= now, "{before} after {now}");
        }
    }

    /// The driver was started again.
    #[test]
    fn a_break_is_noticed_at_once() {
        let mut watch = Watch::new();
        let (piece, rate) = (65_536, f64::from(SAMPLE_RATE));
        let mut sent = 0;
        for _ in 0..400 {
            sent += piece;
            assert_eq!(watch.arrived(piece, sent as f64 / rate + 0.02), 0);
        }
        // Two million samples are missing.
        sent += 2_000_000 + piece;
        let now = sent as f64 / rate + 0.022;
        assert!(watch.resumed(piece, now).abs_diff(2_000_000) < 10_000);
        assert_eq!(watch.arrived(piece, now), 0);
        for _ in 0..400 {
            sent += piece;
            assert_eq!(watch.arrived(piece, sent as f64 / rate + 0.02), 0);
        }
        assert!(watch.samples.abs_diff(sent) < 10_000);
    }
}
