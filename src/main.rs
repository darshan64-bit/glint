// SPDX-FileCopyrightText: 2026 darshan64-bit
// SPDX-License-Identifier: MIT

//! The `glint` program: takes samples from a radio or a recording and tells everybody what is in them.
//!
//! One thread does nearly everything, block after block: read the messages, follow the aircraft, serve the network,
//! write the files. Only the radio has a thread of its own, so that no samples get lost meanwhile.

use glint::aircraft::{Message, Tracker};
use glint::config::{Config, Input, HELP};
use glint::dsp::{Counts, Demodulator, Evidence, Frame, Judge, CLOCK_RATE, SAMPLE_RATE};
use glint::identity::Standing;
use glint::json;
use glint::net::{Access, Network, Protocol};
use glint::outline::Outline;
use glint::receiver::{computing_time, Heard, Radio};
use glint::stats::{Computing, Statistics};
use glint::table;
use glint::web::{self, Page, Request};
use std::fmt::Write as _;
use std::fs::File;
use std::io::{self, BufWriter, ErrorKind, IsTerminal, Read, StdoutLock, Write};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixDatagram};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const SECOND: u64 = CLOCK_RATE as u64;

/// Which time of day belongs to which tick.
#[derive(Debug, PartialEq)]
struct Clock {
    /// The time of tick 0, in seconds since 1970.
    zero: f64,
}

impl Clock {
    fn now() -> f64 {
        SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs_f64()
    }

    fn time(&self, tick: u64) -> f64 {
        self.zero + tick as f64 / f64::from(CLOCK_RATE)
    }

    /// Learns that this tick has just come in.
    fn compare(&mut self, tick: u64, now: f64) {
        let late = now - self.time(tick);
        // Samples are never early, but often a little late. So believe the quickest ones, and follow slowly if the
        // clocks run apart. A great difference means that somebody has set the clock of the computer.
        self.zero += if late > 1.0 { late } else { late.min(0.0005) };
    }
}

/// Writes messages as text to standard output.
struct Printer {
    out: BufWriter<StdoutLock<'static>>,
    time: bool,
    line: String,
    failure: Option<io::Error>,
}

impl Printer {
    fn print(&mut self, frame: &Frame) {
        self.line.clear();
        // Writing to a String cannot fail.
        let _ = if self.time { write!(self.line, "@{:012X}", frame.timestamp() & 0xFFFF_FFFF_FFFF) } else { write!(self.line, "*") };
        for byte in frame.bytes() {
            let _ = write!(self.line, "{byte:02X}");
        }
        self.line.push_str(";\n");
        if let Err(error) = self.out.write_all(self.line.as_bytes()) {
            self.failure = Some(error);
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        self.failure.take().map_or_else(|| self.out.flush(), Err)
    }
}

/// The folder for the files that maps read.
struct Files {
    directory: PathBuf,
    interval: u64,
    text: String,
    /// Problems are only reported once.
    failing: bool,
}

impl Files {
    fn write(&mut self, name: &str, contents: &str) {
        write(&self.directory, name, contents, &mut self.failing);
    }
}

/// Replaces a file, and reports the first problem of several in a row.
fn write(directory: &Path, name: &str, contents: &str, failing: &mut bool) {
    let result = json::replace(directory, name, contents);
    if let (Err(error), false) = (&result, *failing) {
        eprintln!("cannot write {name} to {}: {error}", directory.display());
    }
    *failing = result.is_err();
}

/// The table in the terminal.
struct Screen {
    text: String,
    /// Columns and rows.
    size: (usize, usize),
    drawn: u32,
}

impl Screen {
    fn show(&mut self, tracker: &Tracker, tick: u64, messages: u64) -> io::Result<()> {
        // The window may change its size. Asking for it takes a program of its own, so that is done now and then.
        if self.drawn % 5 == 0 {
            self.size = Self::size().unwrap_or(self.size);
        }
        table::draw(&mut self.text, tracker, tick, messages, self.size);
        let mut out = io::stdout().lock();
        if self.drawn == 0 {
            out.write_all(table::CLEAR.as_bytes())?;
        }
        self.drawn = self.drawn.wrapping_add(1);
        out.write_all(self.text.as_bytes())?;
        out.flush()
    }

    fn size() -> Option<(usize, usize)> {
        let terminal = File::open("/dev/tty").ok()?;
        let answer = Command::new("stty").arg("size").stdin(terminal).stderr(Stdio::null()).output().ok()?;
        let (rows, columns) = std::str::from_utf8(&answer.stdout).ok()?.trim().split_once(' ')?;
        let number = |text: &str| text.parse().ok().filter(|number| (1..=1000).contains(number));
        Some((number(columns)?, number(rows)?))
    }
}

/// Tells systemd, if it has started Glint, that everything is fine.
struct Supervisor(Option<(UnixDatagram, SocketAddr)>);

impl Supervisor {
    fn find() -> Self {
        let connect = |name: String| {
            let address = match name.strip_prefix('@') {
                Some(name) => SocketAddr::from_abstract_name(name),
                None => SocketAddr::from_pathname(&name),
            };
            Some((UnixDatagram::unbound().ok()?, address.ok()?))
        };
        Self(std::env::var("NOTIFY_SOCKET").ok().and_then(connect))
    }

    fn tell(&self, text: &str) {
        if let Some((socket, address)) = &self.0 {
            // If nobody listens, there is nothing to do about it.
            let _ = socket.send_to_addr(text.as_bytes(), address);
        }
    }
}

/// When something is to be done again, in ticks.
struct Every {
    next: u64,
}

impl Every {
    /// Whether it is time. If so, the next time is so much later.
    fn is_due(&mut self, now: u64, interval: u64) -> bool {
        let due = now >= self.next;
        if due {
            self.next = now - (now - self.next) % interval + interval;
        }
        due
    }
}

impl Judge for Station {
    /// Decides whether to believe a frame, and passes it on.
    fn believe(&mut self, frame: &Frame) -> bool {
        let Some(message) = self.tracker.receive(frame) else {
            self.held_back += u64::from(matches!(frame.evidence, Evidence::Repaired(_)) && !frame.has_address_in_parity());
            return false;
        };
        self.statistics.current.signal(frame.signal);
        self.heard.signal(frame.signal);
        let received = UNIX_EPOCH + Duration::from_secs_f64(self.clock.time(frame.timestamp()).max(0.0));
        self.network.send(frame, &message, received);
        if let (Some(station), Some(place)) = (self.tracker.station().place, message.place) {
            self.outline.add(station, place, message.report.altitude.unwrap_or(0), frame.tick);
        }
        self.announce(&message, frame.tick);
        if let Some(printer) = &mut self.printer {
            printer.print(frame);
        }
        true
    }

    fn expected(&self, format: u8) -> &[u32] {
        self.tracker.addresses().expected(format)
    }
}

/// Everything that happens with a message after it was read.
struct Station {
    clock: Clock,
    tracker: Tracker,
    network: Network,
    statistics: Statistics,
    heard: Heard,
    printer: Option<Printer>,
    files: Option<Files>,
    /// The file for Prometheus, as folder and name, and whether the last attempt to write it has failed.
    metrics: Option<(PathBuf, String, bool)>,
    /// The contents of `receiver.json`.
    receiver: String,
    /// How far the antenna hears.
    outline: Outline,
    /// Whether others may know it. It tells where the antenna stands.
    outline_shown: bool,
    screen: Option<Screen>,
    /// One aircraft, or a list of them, for the network.
    text: String,
    /// How often to send lists and to print statistics, in ticks.
    list_interval: u64,
    stats_interval: Option<u64>,
    supervisor: Supervisor,
    /// Repaired frames that were not believed because no other frame proves their address.
    held_back: u64,
    /// The work of the demodulator and the computing time up to the beginning of this minute.
    before: (Counts, Computing),
    refresh: Every,
    update: Every,
    tune: Every,
    report: Every,
    minute: Every,
    list: Every,
    look: Every,
    talk: Every,
}

impl Station {
    fn new(config: &Config) -> Result<Self, String> {
        let mut network = Network::new(config.reduce_interval, config.forward);
        for (access, port, protocol) in &config.ports {
            network.listen(*access, *port, *protocol).map_err(|error| format!("cannot open port {port}: {error}"))?;
        }
        config.targets.iter().for_each(|target| network.connect(target.clone()));
        let receiver = json::receiver(config.shown_place(), config.interval);
        let files = match &config.directory {
            None => None,
            Some(directory) => {
                std::fs::create_dir_all(directory)
                    .and_then(|()| json::replace(directory, "receiver.json", &receiver))
                    .map_err(|error| format!("cannot write to {}: {error}", directory.display()))?;
                Some(Files { directory: directory.clone(), interval: (config.interval * f64::from(CLOCK_RATE)) as u64, text: String::new(), failing: false })
            }
        };
        let metrics = match &config.metrics {
            None => None,
            Some(path) => {
                let name = path.file_name().and_then(|name| name.to_str()).ok_or_else(|| format!("--write-prom takes the name of a file, not {}", path.display()))?;
                // Without a folder it is the current one.
                let directory = path.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or(Path::new("."));
                Some((directory.to_owned(), name.to_owned(), false))
            }
        };
        if config.interactive && !io::stdout().is_terminal() {
            return Err("--interactive needs a terminal".to_owned());
        }
        let now = Clock::now();
        Ok(Self {
            clock: Clock { zero: now },
            tracker: Tracker::new(config.station),
            network,
            statistics: Statistics::new(now),
            heard: Heard::default(),
            printer: config.raw.then(|| Printer { out: BufWriter::new(io::stdout().lock()), time: config.time, line: String::with_capacity(64), failure: None }),
            files,
            metrics,
            receiver,
            outline: Outline::new(config.outline_hours),
            outline_shown: config.accuracy > 0,
            screen: config.interactive.then(|| Screen { text: String::new(), size: (80, 24), drawn: 0 }),
            text: String::new(),
            list_interval: (config.list_interval * f64::from(CLOCK_RATE)) as u64,
            stats_interval: config.stats_interval.map(|seconds| u64::from(seconds) * SECOND),
            supervisor: Supervisor::find(),
            held_back: 0,
            before: Default::default(),
            refresh: Every { next: SECOND },
            update: Every { next: SECOND },
            tune: Every { next: SECOND },
            report: Every { next: 10 * SECOND },
            minute: Every { next: 60 * SECOND },
            list: Every { next: SECOND },
            look: Every { next: SECOND },
            talk: Every { next: config.stats_interval.map_or(0, |seconds| u64::from(seconds) * SECOND) },
        })
    }

    /// Does what is due after a block of samples. `counts` is the work of the demodulator, `tick` the end of the block.
    fn work(&mut self, counts: Counts, tick: u64, mut radio: Option<&mut Radio>) -> io::Result<()> {
        self.network.serve(Instant::now());
        for incoming in std::mem::take(&mut self.network.inbox) {
            if incoming.multilateration {
                if let Some(message) = self.tracker.receive_multilateration(incoming.frame(), tick) {
                    self.network.send_multilateration(incoming.frame(), &message);
                    self.announce(&message, tick);
                }
                self.network.traffic.accepted += 1;
            } else if let Some(message) = self.tracker.receive_remote(incoming.frame(), incoming.signal, tick) {
                self.network.traffic.accepted += 1;
                // Nobody knows when it has arrived there, compared with the clock here.
                self.network.send_bytes(incoming.frame(), 0, incoming.signal, &message, SystemTime::now());
                self.announce(&message, tick);
            } else {
                self.network.traffic.refused += 1;
            }
        }
        // There is no message to pass on here, only what somebody has made of it.
        for decoded in std::mem::take(&mut self.network.decoded) {
            self.network.traffic.accepted += 1;
            if let Some(message) = self.tracker.receive_decoded(&decoded, tick) {
                self.announce(&message, tick);
            }
        }
        for (number, request) in std::mem::take(&mut self.network.requests) {
            let answer = self.answer(&request, tick, radio.as_deref());
            self.network.answer(number, answer);
        }
        if let Some(printer) = &mut self.printer {
            printer.flush()?;
        }
        if self.refresh.is_due(tick, SECOND) {
            self.supervisor.tell("WATCHDOG=1");
            self.tracker.refresh(tick, year(self.clock.time(tick)));
            self.network.tidy(tick);
        }
        if self.files.as_ref().is_some_and(|files| self.update.is_due(tick, files.interval)) {
            self.write_aircraft(tick);
        }
        if self.network.wanted(Protocol::VirtualRadarOut) && self.list.is_due(tick, self.list_interval) {
            json::virtual_radar(&mut self.text, &self.tracker, tick, self.clock.time(tick));
            self.network.send_text(Protocol::VirtualRadarOut, &self.text);
        }
        if self.screen.is_some() && self.look.is_due(tick, SECOND) {
            let messages = self.messages();
            if let Some(screen) = &mut self.screen {
                screen.show(&self.tracker, tick, messages)?;
            }
        }
        if self.tune.is_due(tick, SECOND) {
            if let Some(radio) = &mut radio {
                radio.adjust(&std::mem::take(&mut self.heard))?;
            }
        }
        if self.minute.is_due(tick, 60 * SECOND) {
            self.collect(counts, radio.as_deref());
            self.statistics.next_minute(self.clock.time(tick));
            self.before = (counts, computing(radio.as_deref()));
        }
        if self.report.is_due(tick, 10 * SECOND) {
            self.collect(counts, radio.as_deref());
            self.write_statistics(tick, radio.as_deref());
        }
        if self.stats_interval.is_some_and(|interval| self.talk.is_due(tick, interval)) {
            self.collect(counts, radio.as_deref());
            self.tell(tick);
        }
        Ok(())
    }

    /// Tells everybody who wants to know it at once where an aircraft is.
    fn announce(&mut self, message: &Message, tick: u64) {
        if message.place.is_none() || !self.network.wanted(Protocol::JsonOut) {
            return;
        }
        // Noise can look like a single message, so that the second one counts, as in the files.
        if let Some(aircraft) = self.tracker.find(message.address, message.icao).filter(|aircraft| aircraft.messages > 1) {
            json::line(&mut self.text, aircraft, &self.tracker, tick, self.clock.time(tick));
            self.network.send_text(Protocol::JsonOut, &self.text);
        }
    }

    /// Messages since the start, those of the last moment included.
    fn messages(&self) -> u64 {
        self.statistics.messages() + self.tracker.counts.messages
    }

    /// What somebody gets who asks over HTTP.
    fn answer(&self, request: &Request, tick: u64, radio: Option<&Radio>) -> Vec<u8> {
        const TEXT: &str = "text/plain; charset=utf-8";
        const JSON: &str = "application/json";
        let (target, only_description) = match request {
            Request::Get { target, only_description } => (target, *only_description),
            Request::Other => return web::answer(405, TEXT, "Glint only answers GET and HEAD\n", false),
            Request::Broken => return web::answer(400, TEXT, "This is no request\n", false),
        };
        let (page, filter) = match web::read(target, &self.tracker) {
            Ok(Some(found)) => found,
            Ok(None) => return web::answer(404, TEXT, "There is no such page. / has a list\n", only_description),
            Err(explanation) => return web::answer(400, TEXT, &format!("{explanation}\n"), only_description),
        };
        let (now, radio_gain, radio_off) = (self.clock.time(tick), radio.and_then(Radio::gain), radio.and_then(Radio::off));
        let (kind, body) = match page {
            Page::Index => (TEXT, web::INDEX.to_owned()),
            Page::Aircraft => {
                let mut text = String::new();
                json::some_aircraft(&mut text, &self.tracker, tick, now, self.messages(), |aircraft| filter.wants(aircraft, tick));
                (JSON, text)
            }
            Page::Receiver => (JSON, self.receiver.clone()),
            Page::Statistics => (JSON, self.statistics.json(&self.tracker, tick, now, radio_gain, radio_off)),
            Page::Status => (JSON, self.statistics.status(&self.tracker, tick, now)),
            Page::Outline if self.outline_shown => (JSON, self.outline.json(tick)),
            Page::Outline => return web::answer(404, TEXT, "The outline would tell where the antenna stands\n", only_description),
            Page::Metrics => ("text/plain; version=0.0.4; charset=utf-8", self.statistics.metrics(&self.tracker, tick, radio_gain, radio_off)),
        };
        web::answer(200, kind, &body, only_description)
    }

    /// Brings the statistics of the current minute up to date.
    fn collect(&mut self, counts: Counts, radio: Option<&Radio>) {
        let current = &mut self.statistics.current;
        current.demodulated = counts.since(&self.before.0);
        current.tracked.add(&std::mem::take(&mut self.tracker.counts));
        let traffic = std::mem::take(&mut self.network.traffic);
        current.traffic.bytes_in += traffic.bytes_in;
        current.traffic.bytes_out += traffic.bytes_out;
        current.traffic.accepted += traffic.accepted;
        current.traffic.refused += traffic.refused;
        let computing = computing(radio);
        current.computing = Computing { decoding: computing.decoding - self.before.1.decoding, reading: computing.reading - self.before.1.reading };
    }

    fn write_aircraft(&mut self, tick: u64) {
        let messages = self.messages();
        let Some(files) = &mut self.files else { return };
        let mut text = std::mem::take(&mut files.text);
        json::all_aircraft(&mut text, &self.tracker, tick, self.clock.time(tick), messages);
        files.write("aircraft.json", &text);
        files.text = text;
    }

    fn write_statistics(&mut self, tick: u64, radio: Option<&Radio>) {
        let (gain, off) = (radio.and_then(Radio::gain), radio.and_then(Radio::off));
        if let Some((directory, name, failing)) = &mut self.metrics {
            write(directory, name, &self.statistics.metrics(&self.tracker, tick, gain, off), failing);
        }
        let Some(files) = &mut self.files else { return };
        let now = self.clock.time(tick);
        if self.outline_shown && self.tracker.station().place.is_some() {
            files.write("outline.json", &self.outline.json(tick));
        }
        files.write("stats.json", &self.statistics.json(&self.tracker, tick, now, gain, off));
        files.write("status.json", &self.statistics.status(&self.tracker, tick, now));
    }

    /// Writes everything a last time at the end of a recording, and what is still on its way to other programs.
    fn finish(&mut self, counts: Counts, tick: u64) -> io::Result<()> {
        self.work(counts, tick, None)?;
        self.tracker.refresh(tick, year(self.clock.time(tick)));
        self.collect(counts, None);
        self.write_aircraft(tick);
        self.write_statistics(tick, None);
        self.network.serve(Instant::now());
        Ok(())
    }

    /// Statistics for people.
    fn tell(&self, tick: u64) {
        let total = self.statistics.total();
        let counts = &total.demodulated;
        let seconds = counts.samples as f64 / f64::from(SAMPLE_RATE);
        eprintln!("{seconds:.1} s of signal, {} samples", counts.samples);
        eprintln!("{} places looked like a preamble, {} were read to the end", counts.candidates, counts.read);
        eprintln!("{} frames without an error", counts.clean);
        eprintln!("{} frames with the address in the parity, from known aircraft", counts.address_only);
        eprintln!("{} frames with 1 repaired bit, {} with 2, {} with 3", counts.repaired[0], counts.repaired[1], counts.repaired[2]);
        eprintln!("{} repaired frames held back, because no clean frame proves their address", self.held_back);
        eprintln!("{} frames held back, because they are rather from an aircraft with a similar address", total.tracked.mistaken);
        let addresses = self.tracker.addresses();
        let [verified, heard] = [Standing::Verified, Standing::Heard].map(|least| addresses.count(least, tick));
        eprintln!("{verified} addresses verified at the end, {} heard once", heard - verified);
        eprintln!("{} positions of aircraft, {} not believed", total.tracked.places.iter().sum::<u64>(), total.tracked.too_far + total.tracked.too_fast);
        if let Some(peak) = peak_memory() {
            let computing = (total.computing.decoding + total.computing.reading) / 1000.0;
            eprintln!("{:.1} MB of memory at most, {computing:.2} s of computing time ({:.1} % of one core in real time)", peak as f64 / 1024.0, 100.0 * computing / seconds.max(1e-9));
        }
    }
}

/// The year with its fraction, near enough for the magnetic field.
fn year(time: f64) -> f64 {
    1970.0 + time / 31_556_952.0
}

/// Computing time since the start.
fn computing(radio: Option<&Radio>) -> Computing {
    Computing { decoding: computing_time("self").unwrap_or(0) as f64 / 1e6, reading: radio.map_or(0.0, Radio::computing) }
}

/// The most memory that this process has used in kB, from Linux.
fn peak_memory() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    status.lines().find_map(|line| line.strip_prefix("VmHWM:"))?.trim().trim_end_matches(" kB").parse().ok()
}

/// Replays a recording.
fn replay(mut input: impl Read, config: &Config, throttled: bool, station: &mut Station) -> io::Result<()> {
    let mut demodulator = Demodulator::new(config.demodulator.clone());
    let mut buffer = vec![0; 1 << 16];
    let start = Instant::now();
    loop {
        match input.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => demodulator.push(&buffer[..count], station),
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
        let tick = demodulator.clock();
        if throttled {
            thread::sleep(Duration::from_secs_f64(tick as f64 / f64::from(CLOCK_RATE)).saturating_sub(start.elapsed()));
        }
        station.statistics.current.noise(demodulator.take_power());
        station.work(demodulator.counts(), tick, None)?;
    }
    let tick = demodulator.clock();
    let counts = demodulator.finish(station);
    station.finish(counts, tick)?;
    if config.stats {
        station.tell(tick);
    }
    Ok(())
}

/// Tells when samples are missing, but not more than once a minute.
#[derive(Debug, Default)]
struct Losses {
    /// Those that nobody was told about yet.
    samples: u64,
    told: Option<Instant>,
}

impl Losses {
    const PAUSE: Duration = Duration::from_secs(60);
    /// Nobody notices less than a tenth of a second.
    const LEAST: u64 = SAMPLE_RATE as u64 / 10;

    /// So many more are missing now. Returns what there is to say about it.
    fn news(&mut self, samples: u64, now: Instant) -> Option<String> {
        self.samples += samples;
        if self.samples < Self::LEAST || self.told.is_some_and(|told| now - told < Self::PAUSE) {
            return None;
        }
        self.told = Some(now);
        let seconds = std::mem::take(&mut self.samples) as f64 / f64::from(SAMPLE_RATE);
        Some(format!("{seconds:.1} s of samples are missing. Probably this computer was busy with something else"))
    }
}

/// Receives until something breaks.
fn receive(mut radio: Radio, config: &Config, station: &mut Station) -> io::Result<()> {
    let mut demodulator = Demodulator::new(config.demodulator.clone());
    let mut losses = Losses::default();
    let mut first = true;
    loop {
        let Some(block) = radio.block()? else {
            // Nothing comes from the radio at the moment. The other programs stay connected meanwhile.
            station.supervisor.tell("WATCHDOG=1");
            station.work(demodulator.counts(), demodulator.clock(), None)?;
            continue;
        };
        let missing = block.silent + block.lost + block.dropped;
        if missing > 0 {
            demodulator.skip(missing, station);
            station.statistics.current.lost += block.silent + block.lost;
            station.statistics.current.dropped += block.dropped;
        }
        // The driver tells itself when it was off.
        if let Some(news) = losses.news(missing - block.silent, Instant::now()) {
            eprintln!("{news}");
        }
        demodulator.push(&block.samples, station);
        radio.done(block);
        station.clock.compare(demodulator.clock(), Clock::now());
        station.statistics.current.noise(demodulator.take_power());
        station.heard.noise(demodulator.noise());
        station.work(demodulator.counts(), demodulator.clock(), Some(&mut radio))?;
        if std::mem::take(&mut first) {
            station.supervisor.tell("READY=1");
        }
    }
}

/// Works without a radio, with what other receivers send over the network.
fn relay(station: &mut Station) -> io::Result<()> {
    station.supervisor.tell("READY=1");
    let start = Instant::now();
    loop {
        thread::sleep(Duration::from_millis(50));
        let tick = (start.elapsed().as_secs_f64() * f64::from(CLOCK_RATE)) as u64;
        station.clock.compare(tick, Clock::now());
        station.work(Counts::default(), tick, None)?;
    }
}

fn run() -> Result<(), String> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if arguments.is_empty() || arguments.iter().any(|argument| argument == "--help" || argument == "-h") {
        print!("{HELP}");
        return Ok(());
    }
    if arguments.iter().any(|argument| argument == "--version") {
        println!("glint {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let config = Config::parse(arguments)?;
    if !config.ignored.is_empty() {
        eprintln!("ignored, because Glint has no use for it: {}", config.ignored.join(" "));
    }
    let mut station = Station::new(&config)?;
    let here: Vec<String> = config.ports.iter().filter(|(access, _, protocol)| *access == Access::Here && protocol.is_input()).map(|(_, port, _)| port.to_string()).collect();
    if !here.is_empty() && !matches!(config.input, Input::Recording { .. }) {
        eprintln!("takes messages on port {} from programs on this computer only", here.join(" and "));
    }
    let result = match &config.input {
        Input::Recording { name, throttled } => {
            let result = if name == "-" { replay(io::stdin().lock(), &config, *throttled, &mut station) } else { File::open(name).and_then(|file| replay(file, &config, *throttled, &mut station)) };
            result.map_err(|error| (error.kind(), format!("{name}: {error}")))
        }
        Input::Radio(settings) => Radio::start(settings).and_then(|radio| receive(radio, &config, &mut station)).map_err(|error| (error.kind(), error.to_string())),
        Input::Network => relay(&mut station).map_err(|error| (error.kind(), error.to_string())),
    };
    match result {
        // Whoever reads our output has heard enough, as `head` does.
        Err((ErrorKind::BrokenPipe, _)) => Ok(()),
        result => result.map_err(|(_, message)| message),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("glint: {message}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_time_of_day_follows_the_quickest_samples() {
        let mut clock = Clock { zero: 1000.0 };
        // Usually 100 ms late, now and then only 20 ms.
        for block in 1..=2000u32 {
            let late = if block % 10 == 0 { 0.02 } else { 0.1 };
            clock.compare(u64::from(block) * SECOND / 40, 1000.0 + f64::from(block) / 40.0 + late);
        }
        assert!((clock.zero - 1000.02).abs() < 0.006, "{clock:?}");
        // Somebody corrects the clock by an hour, and back again.
        clock.compare(51 * SECOND, 4651.0);
        assert!((clock.time(51 * SECOND) - 4651.0).abs() < 0.001);
        clock.compare(52 * SECOND, 1052.0);
        assert!((clock.time(52 * SECOND) - 1052.0).abs() < 0.001);
    }

    #[test]
    fn duties_come_regularly() {
        let mut every = Every { next: 10 };
        let due: Vec<u64> = (0..60).filter(|&now| every.is_due(now, 10)).collect();
        assert_eq!(due, [10, 20, 30, 40, 50]);
        // After a long pause, once is enough.
        assert_eq!((95..125).filter(|&now| every.is_due(now, 10)).collect::<Vec<_>>(), [95, 100, 110, 120]);
    }

    #[test]
    fn lost_samples_are_no_secret() {
        let (mut losses, start) = (Losses::default(), Instant::now());
        let news = [(0, 0), (100_000, 1), (150_000, 2), (2_400_000, 3), (0, 61), (0, 62), (0, 200)].map(|(samples, second)| losses.news(samples, start + Duration::from_secs(second)));
        // A little is not worth a word, but it adds up. After that there is a minute of silence.
        let told: Vec<_> = news.iter().map(|news| news.as_deref().map(|text| &text[..5])).collect();
        assert_eq!(told, [None, None, Some("0.1 s"), None, None, Some("1.0 s"), None]);
    }

    #[test]
    fn the_year_is_near_enough() {
        assert!((year(1_798_224_000.0) - 2026.98).abs() < 0.01, "{}", year(1_798_224_000.0));
    }
}
