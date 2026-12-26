// SPDX-FileCopyrightText: 2026 darshan64-bit
// SPDX-License-Identifier: MIT

//! The radio: an RTL-SDR stick at this computer, or one at another computer.
//!
//! Glint does not talk to the stick itself. The program `rtl_sdr` does, which comes with the drivers of the stick in
//! every Linux distribution. Glint starts it and gets the samples from it through a pipe, which costs little. When
//! nobody reads from the pipe any more, the program ends, whatever has happened to Glint.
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
use std::net::TcpStream;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicI32, AtomicI64, AtomicU64, AtomicUsize, Ordering};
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
    /// So many samples are missing right before these, because the stick or the driver has lost them.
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
    /// Computing time of the thread in nanoseconds.
    computing: AtomicU64,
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

    /// The process is about to end, and its computing time will be gone with it.
    fn end(&mut self) {
        *self = Self { program: None, ended: self.computing() };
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
            computing: AtomicU64::new(0),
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
            Device::Stick(_) => {
                let gains = Gains::USUAL;
                let gain = gains.nearest(settings.gain.unwrap_or(AutomaticGain::FIRST));
                let state = Arc::new(State::new(gain));
                if settings.bias_tee {
                    Driver::supply_power(settings, &state)?;
                }
                let driver = Driver::start(settings, gain, &state)?;
                Self::receive(None, Source::Stick(driver, settings.clone()), state, gains, settings)
            }
            Device::Server(host, port) => {
                let failed = |error: io::Error| io::Error::new(error.kind(), format!("{host}:{port}: {error}"));
                let mut server = TcpStream::connect((host.as_str(), *port)).map_err(failed)?;
                // It begins with four letters, the kind of tuner and the number of its gains.
                let mut greeting = [0; 12];
                server.set_read_timeout(Some(Self::TURN * Self::PATIENCE))?;
                server.read_exact(&mut greeting).map_err(|_| io::Error::other("the radio does not answer"))?;
                if !greeting.starts_with(b"RTL0") {
                    return Err(io::Error::new(ErrorKind::InvalidData, "this is no server for RTL-SDR sticks"));
                }
                let number = |at: usize| u32::from_be_bytes([greeting[at], greeting[at + 1], greeting[at + 2], greeting[at + 3]]);
                let gains = Gains::of(number(4), number(8) as usize);
                let gain = gains.nearest(settings.gain.unwrap_or(AutomaticGain::FIRST));
                let mut radio = Self::receive(Some(server.try_clone()?), Source::Server(server), Arc::new(State::new(gain)), gains, settings)?;
                radio.command(Order::Rate, SAMPLE_RATE)?;
                radio.command(Order::Frequency, 1_090_000_000)?;
                radio.command(Order::Correction, settings.off as u32)?;
                radio.command(Order::DigitalGain, 0)?;
                radio.command(Order::ManualGain, 1)?;
                radio.command(Order::GainByNumber, gain as u32)?;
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
        let mut bytes = [command as u8, 0, 0, 0, 0];
        bytes[1..].copy_from_slice(&value.to_be_bytes());
        let Some(server) = &mut self.server else { return Ok(()) };
        server.write_all(&bytes).map_err(|error| io::Error::other(format!("the radio does not take commands: {error}")))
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
        self.state.computing.load(Ordering::Relaxed) as f64 / 1e6 + lock(&self.state.running).computing()
    }

    /// Looks for a better gain, if that is left to Glint. This wants to know every ten seconds what was heard.
    pub fn adjust(&mut self, heard: &Heard) -> io::Result<()> {
        let before = self.state.gain.load(Ordering::Relaxed);
        let Some(gain) = self.automatic.as_mut().map(|automatic| automatic.judge(heard, &self.gains, before)) else { return Ok(()) };
        if gain != before {
            // A stick at this computer is told by the thread.
            self.state.gain.store(gain, Ordering::Relaxed);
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
}

/// Looks for the best gain. It should be so high that the noise of the receiver covers the steps of its converter,
/// which has only 8 bits. Any more is of no use, but makes near aircraft too loud.
#[derive(Clone, Debug, Default, PartialEq)]
struct AutomaticGain {
    /// What was heard since the last change.
    messages: u64,
    overdriven: u64,
    /// After a change to less, there is no change to more for so many calls.
    rest: u32,
}

impl AutomaticGain {
    /// Where the search begins, in decibels.
    const FIRST: f32 = 42.1;
    /// The noise should be at least this strong: 12 dB above that of the converter itself.
    const NOISE: f64 = 1.6e-4;
    /// Above this, 26 dB below what the converter can take, only the range for strong signals gets smaller.
    const TOO_MUCH: f64 = 2.5e-3;
    const REST: u32 = 90;

    /// The gain to use from now on.
    fn judge(&mut self, heard: &Heard, gains: &Gains, gain: usize) -> usize {
        self.messages += heard.messages;
        self.overdriven += heard.overdriven;
        self.rest = self.rest.saturating_sub(1);
        if heard.measured == 0 {
            return gain;
        }
        let noise = heard.noise / f64::from(heard.measured);
        // The noise gets louder by as much as the gain is changed.
        let missing = |wanted: f64| 10.0 * (wanted / noise.max(1e-9)).log10();
        let wanted = if self.messages >= 50 && 20 * self.overdriven > self.messages {
            gain.saturating_sub(1)
        } else if noise > Self::TOO_MUCH {
            gains.changed(gain, missing(Self::TOO_MUCH))
        } else if noise < Self::NOISE && self.rest == 0 && 100 * self.overdriven <= self.messages {
            gains.changed(gain, missing(Self::NOISE))
        } else {
            gain
        };
        if wanted != gain {
            *self = Self { rest: if wanted < gain { Self::REST } else { self.rest }, ..Self::default() };
        } else if self.messages > 5000 {
            // Only the last few minutes count.
            (self.messages, self.overdriven) = (self.messages / 2, self.overdriven / 2);
        }
        wanted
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
            Self::Stick(driver, _) => driver.samples.as_mut().ok_or(ErrorKind::NotConnected)?.read_exact(samples),
            Self::Server(server) => server.read_exact(samples),
        }
    }

    /// Sets another gain, if that is wanted. This takes about a second in which nothing is received: the driver takes
    /// its settings only when it starts. Returns whether that was the case.
    fn adjust(&mut self, state: &Arc<State>) -> io::Result<bool> {
        match self {
            Self::Stick(driver, settings) if driver.gain != state.gain.load(Ordering::Relaxed) => driver.renew(settings, state).map(|()| true),
            _ => Ok(false),
        }
    }
}

/// Takes the samples until there are no more.
fn take_samples(mut source: Source, blocks: &SyncSender<Block>, state: &Arc<State>) {
    // Without an error, the program has ended.
    let Err(error) = pass_on(&mut source, blocks, state) else { return };
    // The other end of the channel notices that this one is gone, and looks here why.
    *lock(&state.reason) = match &mut source {
        Source::Stick(driver, _) if driver.samples.is_some() => driver.last_words(),
        _ => error.to_string(),
    };
}

fn pass_on(source: &mut Source, blocks: &SyncSender<Block>, state: &Arc<State>) -> io::Result<()> {
    let start = Instant::now();
    let mut watch = Watch::new();
    let mut spare = Vec::new();
    let (mut lost, mut dropped, mut count, mut resumed) = (0, 0, 0u32, false);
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
            // It has worked until now. So perhaps the stick was only unplugged for a moment.
            let (Source::Stick(driver, settings), true) = (&mut *source, last.is_some_and(|last| last.elapsed() < Driver::HOPE)) else {
                return Err(error);
            };
            if !std::mem::replace(&mut failed, true) {
                eprintln!("the radio has stopped, starting it again. {}", driver.last_words());
            }
            thread::sleep(Duration::from_secs(1));
            driver.renew(settings, state)?;
            resumed = true;
            continue;
        }
        if std::mem::take(&mut failed) {
            eprintln!("the radio works again after {:.0} s", last.map_or(0.0, |last| last.elapsed().as_secs_f64()));
        }
        last = Some(Instant::now());
        let now = start.elapsed().as_secs_f64();
        if std::mem::take(&mut resumed) {
            lost += watch.resumed(SAMPLES as u64, now);
        }
        lost += watch.arrived(SAMPLES as u64, now);
        match block {
            Some(samples) => {
                if blocks.send(Block { samples, lost, dropped }).is_err() {
                    return Ok(());
                }
                (lost, dropped) = (0, 0);
            }
            None => dropped += SAMPLES as u64,
        }
        count += 1;
        if count % 64 == 0 {
            state.computing.store(computing_time("thread-self").unwrap_or(0), Ordering::Relaxed);
            if let Some(off) = watch.off {
                state.off.store((off * 100.0) as i64, Ordering::Relaxed);
            }
        }
        resumed = source.adjust(state)?;
    }
}

/// Computing time of a process or thread in nanoseconds, from Linux.
pub fn computing_time(whose: &str) -> Option<u64> {
    std::fs::read_to_string(format!("/proc/{whose}/schedstat")).ok()?.split_whitespace().next()?.parse().ok()
}

/// The program that talks to the stick, and writes the samples into a pipe.
#[derive(Debug)]
struct Driver {
    program: Arc<Mutex<Child>>,
    /// The other end of the pipe. The program ends when this is closed.
    samples: Option<ChildStdout>,
    /// Listens to what the program says, and gives back its last words.
    listener: Option<thread::JoinHandle<String>>,
    /// The number of the gain it was started with.
    gain: usize,
}

impl Driver {
    /// If it does not work any more, there are new attempts for so long.
    const HOPE: Duration = Duration::from_secs(60);

    fn start(settings: &Settings, gain: usize, state: &Arc<State>) -> io::Result<Self> {
        let Device::Stick(stick) = &settings.device else { return Err(ErrorKind::Unsupported.into()) };
        // 0 would leave the gain to the stick, which does not know what to listen to.
        let decibels = Gains::USUAL.decibels(gain).unwrap_or(0.0).max(0.1);
        let mut arguments = vec!["-d".to_owned(), stick.clone(), "-g".to_owned(), decibels.to_string()];
        if settings.off != 0 {
            arguments.extend(["-p".to_owned(), settings.off.to_string()]);
        }
        // The size of its buffers is that of a block. It has 15 of them: 0.4 s, in 2 MB of memory.
        arguments.extend(["-f", "1090000000", "-s", "2400000", "-b", "131072", "-"].map(str::to_owned));
        let driver = Self::run("rtl_sdr", &arguments, gain, state)?;
        lock(&state.running).program = Some(Arc::clone(&driver.program));
        Ok(driver)
    }

    /// Ends the program and starts it again, with the gain that is wanted now.
    fn renew(&mut self, settings: &Settings, state: &Arc<State>) -> io::Result<()> {
        lock(&state.running).end();
        self.stop();
        *self = Self::start(settings, state.gain.load(Ordering::Relaxed), state)?;
        Ok(())
    }

    /// Switches on the power for an amplifier at the antenna. It stays on until the stick is unplugged.
    fn supply_power(settings: &Settings, state: &Arc<State>) -> io::Result<()> {
        let Device::Stick(stick) = &settings.device else { return Ok(()) };
        let mut tool = Self::run("rtl_biast", &["-d", stick, "-b", "1"].map(str::to_owned), 0, state)?;
        let result = lock(&tool.program).wait()?;
        if result.success() { Ok(()) } else { Err(io::Error::other(tool.last_words())) }
    }

    fn run(program: &str, arguments: &[String], gain: usize, state: &Arc<State>) -> io::Result<Self> {
        let missing = |error: io::Error| match error.kind() {
            ErrorKind::NotFound => io::Error::new(ErrorKind::NotFound, format!("the program {program} is missing. It is in the package rtl-sdr of your Linux distribution")),
            kind => io::Error::new(kind, format!("cannot start the program {program}: {error}")),
        };
        let mut program = Command::new(program).args(arguments).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(missing)?;
        let (samples, output) = (program.stdout.take(), program.stderr.take());
        let mut driver = Self { program: Arc::new(Mutex::new(program)), samples, listener: None, gain };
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
        // It ends as soon as it finds out that nobody reads any more.
        drop(self.samples.take());
        for _ in 0..60 {
            if let Ok(Some(_)) = lock(&self.program).try_wait() {
                return;
            }
            thread::sleep(Duration::from_millis(50));
        }
        let mut program = lock(&self.program);
        let _ = program.kill();
        let _ = program.wait();
    }

    /// The last things that the program has said before it ended, usually why it does not work.
    fn last_words(&mut self) -> String {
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
        Settings { device: Device::Server("127.0.0.1".to_owned(), port), gain, off: -2, bias_tee: false }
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
        assert_eq!(commands[2..], [[5, 0xFF, 0xFF, 0xFF, 0xFE], [8, 0, 0, 0, 0], [3, 0, 0, 0, 1], [13, 0, 0, 0, 24]]);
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
        let mut judge = |heard: Heard| automatic.judge(&heard, &Gains::USUAL, 20);
        // A little too quiet: one step more. 6 dB too quiet: from 37.2 to 43.4 dB.
        assert_eq!((judge(heard(100, 0, 1.5e-4)), judge(heard(100, 0, 4e-5))), (21, 24));
        assert_eq!((judge(heard(100, 0, 4e-4)), judge(heard(100, 4, 4e-4))), (20, 20));
        // Too many are too loud: less, and no more for a while.
        assert_eq!(judge(heard(100, 20, 4e-4)), 19);
        assert_eq!((0..100).position(|_| judge(heard(10, 0, 1e-4)) > 20), Some(AutomaticGain::REST as usize - 1));
        // Three loud ones out of ten say nothing yet. Very much noise does: 6 dB less.
        assert_eq!((judge(heard(10, 3, 4e-4)), judge(heard(0, 0, 1e-2)), judge(Heard::default())), (20, 16, 20));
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
        Driver::run("sh", &["-c".to_owned(), script.to_owned()], 3, state).unwrap()
    }

    #[test]
    fn the_driver_ends_with_glint() {
        let state = Arc::new(State::new(3));
        // Like the real one, it writes until nobody reads any more.
        let mut driver = shell("echo Found a stick >&2; exec cat /dev/zero", &state);
        let mut samples = vec![1; 2 * SAMPLES];
        driver.samples.as_mut().unwrap().read_exact(&mut samples).unwrap();
        assert!(samples.iter().all(|&sample| sample == 0));
        assert!(Driver::computing(lock(&driver.program).id()).is_some());
        let start = Instant::now();
        driver.stop();
        assert!(start.elapsed() < Duration::from_secs(2) && lock(&driver.program).try_wait().unwrap().is_some());
        // One that ends by itself, and why.
        assert_eq!(shell("echo; echo No supported devices found. >&2; exit 1", &state).last_words(), "Its driver says: No supported devices found.");
        let error = Driver::run("a-program-that-does-not-exist", &[], 0, &state).unwrap_err().to_string();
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
            lock(&state.running).program = Some(Arc::clone(&driver.program));
            // It has done its work when the first sample arrives.
            driver.samples.as_mut().unwrap().read_exact(&mut [0]).unwrap();
            let now = lock(&state.running).computing();
            assert!(now > before, "{now} after {before}");
            lock(&state.running).end();
            driver.stop();
            before = lock(&state.running).computing();
            assert!(before >= now, "{before} after {now}");
        }
    }

    /// While the gain is changed, nothing is received.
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
