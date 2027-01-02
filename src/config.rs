// SPDX-FileCopyrightText: 2026 darshan64-bit
// SPDX-License-Identifier: MIT

//! What the command line asks for.
//!
//! Names and meanings of the options are those that have become common among decoders for ADS-B, so that existing
//! settings and scripts keep working. Options that make no sense for Glint are accepted and ignored.

use crate::cpr::{Place, NAUTICAL_MILE};
use crate::dsp;
use crate::net::{Access, Protocol, Target};
use crate::position::Station;
use crate::receiver::{Device, Settings};
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;

/// The text for `--help`.
pub const HELP: &str = "\
Glint decodes ADS-B and Mode S on 1090 MHz.

Usage: glint --device 0 [options]          receive with an RTL-SDR stick
       glint --iq-file FILE [options]      replay a recording

Receiver
  --device N              the stick with this number, from 0, or with this serial number
  --device-type TYPE      rtlsdr: a stick at this computer (default); rtltcp: a computer where
                          rtl_tcp is running, then --device is HOST:PORT; none: only the network
  --gain DB               amplification from 0 to 49.6, or auto (default)
  --ppm N                 how far the clock of the stick is off, in millionths
  --enable-biastee        supply an amplifier at the antenna with power
  --iq-file FILE          a recording with 2.4 million samples per second, I and Q in turns, 8 bits
                          without sign, as `rtl_sdr -s 2400000` writes them; - is standard input
  --throttle              replay it as fast as it was recorded, and not as fast as possible

Decoder
  --lat DEGREES --lon DEGREES
                          where the antenna stands: for distances, aircraft on the ground and
                          to recognise wrong positions
  --max-range MILES       ignore positions further away, in nautical miles (default 450)
  --fix N                 repair up to N doubtful bits in a message, from 0 to 3 (default)
  --threshold X           how far a preamble must stand out from the noise (default 1.5); lower
                          finds weaker signals and takes more computing time

Files
  --write-json DIR        write aircraft.json, receiver.json, stats.json, status.json and
                          outline.json there
  --write-json-every SEC  how often to write aircraft.json (default 1)
  --json-location-accuracy N
                          the place of the antenna in receiver.json: 0 not at all, 1 rounded to
                          about a kilometre, 2 exactly (default)
  --range-outline-hours N outline.json has the farthest places of the last N hours, from 1 to 168
                          (default 24)
  --write-prom FILE       write numbers for Prometheus there every 10 seconds

Network (ports may be lists like 30004,30104; 0 means none; 192.168.1.5:30005 opens a port only at
         this address of the computer, and 0.0.0.0:30004 at all of them)
  --net                   open the usual ports: 30002, 30003, 30004, 30005 and 30104
  --net-bo-port PORTS     messages in the Beast format, with time and strength
  --net-ro-port PORTS     messages as text (AVR)
  --net-sbs-port PORTS    decoded values as text (BaseStation)
  --net-beast-reduce-out-port PORTS
                          the same as --net-bo-port with fewer messages, for slow connections
  --net-bi-port PORTS     take messages and results of MLAT in the Beast format, only from
                          programs on this computer if no address is given
  --net-ri-port PORTS     the same for messages as text (AVR)
  --net-sbs-in-port PORTS the same for decoded values as text (BaseStation)
  --net-json-port PORTS   one line of JSON for every place of an aircraft
  --net-vrs-port PORTS    lists of all aircraft for Virtual Radar Server
  --net-vrs-interval SEC  how often to send them (default 5)
  --net-http-port PORTS   answer questions over HTTP, only from programs on this computer if no
                          address is given: /aircraft.json, /metrics and others, see /
  --forward-mlat          pass on results of MLAT to everybody who takes Beast, marked as such, but
                          not to ports and servers for beast_reduce
  --forward-mlat-sbs      the same for BaseStation, where nothing marks them
  --net-bind-address IP   the address for all ports without one of their own, for example 127.0.0.1
  --net-connector HOST,PORT,PROTOCOL[,uuid=ID]
                          connect to a server; PROTOCOL is beast_out, beast_reduce_out,
                          beast_reduce_plus_out, raw_out, sbs_out, json_out, vrs_out, beast_in,
                          raw_in or sbs_in. May be repeated
  --net-beast-reduce-interval SEC
                          shortest time between two similar messages for beast_reduce (default 0.5)

Text
  --raw                   print every message in hexadecimal: *8D40621D58C382D690C8AC2863A7;
                          Without any other output this is the default
  --time                  put the time in front of each: @ and 12 hex digits instead of *. It counts
                          at 12 MHz from the first sample to the end of bit 56 of the message
  --stats                 print statistics to standard error at the end of a recording
  --stats-every SEC       print them so often, at least 10 seconds apart
  --quiet                 print no messages
  --interactive           show a table of the aircraft in the terminal instead
  --help, --version
";

/// Where the samples come from.
#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    /// A recording. `-` is standard input.
    Recording {
        /// Its name.
        name: String,
        /// Whether to replay it as fast as it was recorded.
        throttled: bool,
    },
    /// A radio.
    Radio(Settings),
    /// Nowhere. Other receivers send their messages over the network.
    Network,
}

/// What the command line asks for.
#[derive(Clone, Debug)]
pub struct Config {
    /// Where the samples come from.
    pub input: Input,
    /// Settings of the demodulator.
    pub demodulator: dsp::Config,
    /// What the receiver knows about itself.
    pub station: Station,
    /// Where to write the files.
    pub directory: Option<PathBuf>,
    /// How often, in seconds.
    pub interval: f64,
    /// How exactly to write there where the antenna stands: 0, 1 or 2.
    pub accuracy: u8,
    /// Ports to open, and for whom.
    pub ports: Vec<(Access, u16, Protocol)>,
    /// Servers to connect to.
    pub targets: Vec<Target>,
    /// For [`Protocol::BeastReducedOut`], in seconds.
    pub reduce_interval: f64,
    /// Whether to print the messages.
    pub raw: bool,
    /// Whether to show a table of the aircraft.
    pub interactive: bool,
    /// Whether to print the time of each.
    pub time: bool,
    /// Whether to print statistics at the end.
    pub stats: bool,
    /// How often to print them meanwhile, in seconds.
    pub stats_interval: Option<u32>,
    /// For so many hours the outline of the range is remembered.
    pub outline_hours: u32,
    /// Where to write the numbers for Prometheus.
    pub metrics: Option<PathBuf>,
    /// For [`Protocol::VirtualRadarOut`], in seconds.
    pub list_interval: f64,
    /// Whether to pass on results of multilateration, as Beast and as BaseStation.
    pub forward: [bool; 2],
    /// Options that were understood, but mean nothing to Glint.
    pub ignored: Vec<String>,
}

/// Options of other decoders that need no counterpart, and whether they take a value.
const IGNORED: [(&str, bool); 21] = [
    ("--aggressive", false),
    ("--auto-exit", true),
    ("--dcfilter", false),
    ("--db-file", true),
    ("--freq", true),
    ("--json-reliable", true),
    ("--mlat", false),
    ("--modeac", false),
    ("--modeac-auto", false),
    ("--metric", false),
    ("--net-buffer", true),
    ("--net-heartbeat", true),
    ("--net-ro-interval", true),
    ("--net-ro-size", true),
    ("--net-verbatim", false),
    ("--no-interactive", false),
    ("--preamble-threshold", true),
    ("--stats-range", false),
    ("--write-json-globe-index", false),
    ("--write-state", true),
    ("--phase-enhance", false),
];

impl Config {
    /// Reads the options.
    pub fn parse(arguments: impl IntoIterator<Item = String>) -> Result<Self, String> {
        let mut arguments = arguments.into_iter().peekable();
        let (mut device, mut kind, mut recording, mut throttled) = (None, None, None, false);
        let mut radio = Settings { device: Device::Stick("0".to_owned()), gain: None, off: 0, bias_tee: false };
        let (mut latitude, mut longitude, mut net, mut quiet, mut raw) = (None, None, false, false, false);
        let mut ports: Vec<(Protocol, Vec<Port>)> = Vec::new();
        let mut bind: Option<IpAddr> = None;
        let mut config = Self {
            input: Input::Network,
            demodulator: dsp::Config::default(),
            station: Station::default(),
            directory: None,
            interval: 1.0,
            accuracy: 2,
            ports: Vec::new(),
            targets: Vec::new(),
            reduce_interval: 0.5,
            raw: false,
            interactive: false,
            time: false,
            stats: false,
            stats_interval: None,
            outline_hours: 24,
            metrics: None,
            list_interval: 5.0,
            forward: [false; 2],
            ignored: Vec::new(),
        };
        while let Some(argument) = arguments.next() {
            // Both "--fix 1" and "--fix=1" are common.
            let (name, mut attached) = match argument.split_once('=') {
                Some((name, value)) => (name.to_owned(), Some(value.to_owned())),
                None => (argument, None),
            };
            let mut value = || attached.take().or_else(|| arguments.next()).ok_or(format!("{name} needs a value"));
            fn number<T: std::str::FromStr + PartialOrd>(name: &str, value: &str, least: T, most: T, what: &str) -> Result<T, String> {
                value.trim().parse().ok().filter(|number| (least..=most).contains(number)).ok_or(format!("{name} takes {what}, not {value}"))
            }
            match name.as_str() {
                "--device" => device = Some(value()?),
                "--device-type" => kind = Some(value()?),
                "--gain" => {
                    let wanted = value()?;
                    // Some programs use -10 for this.
                    let automatic = ["auto", "autogain", "-10", "-10.0"].contains(&wanted.as_str());
                    radio.gain = if automatic { None } else { Some(number(&name, &wanted, 0.0, 60.0, "auto or a number of decibels from 0 to 49.6")?) };
                }
                "--ppm" => radio.off = number(&name, &value()?, -200, 200, "a whole number from -200 to 200")?,
                "--enable-biastee" => radio.bias_tee = true,
                "--iq-file" | "--ifile" => recording = Some(value()?),
                "--throttle" => throttled = true,
                "--lat" => latitude = Some(number(&name, &value()?, -90.0, 90.0, "degrees from -90 to 90")?),
                "--lon" => longitude = Some(number(&name, &value()?, -180.0, 180.0, "degrees from -180 to 180")?),
                "--max-range" => config.station.range = number(&name, &value()?, 1.0, 1000.0, "nautical miles from 1 to 1000")? * NAUTICAL_MILE,
                "--fix" => {
                    // Elsewhere it takes no value.
                    let given = attached.take().or_else(|| arguments.next_if(|next| !next.starts_with("--")));
                    if let Some(bits) = given {
                        config.demodulator.repair = number(&name, &bits, 0, 3, "0, 1, 2 or 3")?;
                    }
                }
                "--no-fix" => config.demodulator.repair = 0,
                "--threshold" => config.demodulator.threshold = number(&name, &value()?, 1.0, 10.0, "a number from 1 to 10")?,
                "--write-json" => config.directory = Some(PathBuf::from(value()?)),
                "--write-json-every" => config.interval = number(&name, &value()?, 0.1, 3600.0, "seconds from 0.1 to 3600")?,
                "--json-location-accuracy" => config.accuracy = number(&name, &value()?, 0, 2, "0, 1 or 2")?,
                "--net" => net = true,
                "--net-only" => (net, kind) = (true, Some("none".to_owned())),
                "--net-bo-port" => ports.push((Protocol::BeastOut, list(&name, &value()?)?)),
                "--net-ro-port" => ports.push((Protocol::AvrOut, list(&name, &value()?)?)),
                "--net-sbs-port" => ports.push((Protocol::BaseStationOut, list(&name, &value()?)?)),
                "--net-bi-port" => ports.push((Protocol::BeastIn, list(&name, &value()?)?)),
                "--net-beast-reduce-out-port" => ports.push((Protocol::BeastReducedOut, list(&name, &value()?)?)),
                "--net-ri-port" => ports.push((Protocol::AvrIn, list(&name, &value()?)?)),
                "--net-sbs-in-port" => ports.push((Protocol::BaseStationIn, list(&name, &value()?)?)),
                "--net-json-port" => ports.push((Protocol::JsonOut, list(&name, &value()?)?)),
                "--net-vrs-port" => ports.push((Protocol::VirtualRadarOut, list(&name, &value()?)?)),
                "--net-vrs-interval" => config.list_interval = number(&name, &value()?, 0.5, 3600.0, "seconds from 0.5 to 3600")?,
                "--net-http-port" => ports.push((Protocol::Http, list(&name, &value()?)?)),
                "--forward-mlat" => config.forward[0] = true,
                "--forward-mlat-sbs" => config.forward[1] = true,
                // Elsewhere this may be a fraction.
                "--range-outline-hours" => config.outline_hours = number(&name, &value()?, 1.0, 168.0_f64, "hours from 1 to 168")?.ceil() as u32,
                "--write-prom" => config.metrics = Some(PathBuf::from(value()?)),
                "--net-bind-address" => {
                    let address = value()?;
                    bind = Some(address.parse().map_err(|_| format!("{name} takes an address like 127.0.0.1, not {address}"))?);
                }
                "--net-connector" => config.targets.push(target(&value()?)?),
                "--net-beast-reduce-interval" => config.reduce_interval = number(&name, &value()?, 0.0, 15.0, "seconds from 0 to 15")?,
                "--raw" => raw = true,
                "--time" => config.time = true,
                "--stats" => config.stats = true,
                "--stats-every" => config.stats_interval = Some(number(&name, &value()?, 10.0, 1e6, "seconds, at least 10")? as u32),
                "--quiet" => quiet = true,
                "--interactive" => config.interactive = true,
                _ => {
                    let Some((_, takes_value)) = IGNORED.iter().find(|(ignored, _)| *ignored == name) else {
                        return Err(format!("unknown option {name}"));
                    };
                    if *takes_value {
                        value()?;
                    }
                    config.ignored.push(name.clone());
                }
            }
            if attached.is_some() {
                return Err(format!("{name} takes no value"));
            }
        }

        // A table of a recording that is over in a second tells nobody anything.
        throttled |= config.interactive;
        config.input = match (recording, kind.as_deref(), device) {
            (Some(name), ..) => Input::Recording { name, throttled },
            (None, Some("none"), _) => Input::Network,
            (None, Some("rtltcp"), Some(server)) => {
                let (host, port) = server.rsplit_once(':').unwrap_or((&server, "1234"));
                let port = port.parse().map_err(|_| format!("--device takes HOST:PORT for this type, not {server}"))?;
                Input::Radio(Settings { device: Device::Server(host.trim_matches(['[', ']']).to_owned(), port), ..radio })
            }
            (None, Some("rtltcp"), None) => return Err("--device-type rtltcp needs --device HOST:PORT".to_owned()),
            (None, None | Some("rtlsdr"), Some(stick)) => Input::Radio(Settings { device: Device::Stick(stick), ..radio }),
            (None, Some("rtlsdr"), None) => Input::Radio(radio),
            (None, Some(other), _) => return Err(format!("--device-type takes rtlsdr, rtltcp or none, not {other}")),
            (None, None, None) => return Err("nothing to do: name a stick with --device or a recording with --iq-file".to_owned()),
        };
        config.station.place = match (latitude, longitude) {
            // Nobody lives there. It stands for a place that was not set.
            (Some(0.0), Some(0.0)) | (None, None) => None,
            (Some(latitude), Some(longitude)) => Some(Place { latitude, longitude }),
            _ => return Err("--lat and --lon belong together".to_owned()),
        };
        // What is asked for replaces the usual ports.
        for (protocol, usual) in [(Protocol::BeastOut, &[30005][..]), (Protocol::AvrOut, &[30002]), (Protocol::BaseStationOut, &[30003]), (Protocol::BeastIn, &[30004, 30104]), (Protocol::BeastReducedOut, &[]), (Protocol::JsonOut, &[]), (Protocol::VirtualRadarOut, &[]), (Protocol::AvrIn, &[]), (Protocol::BaseStationIn, &[]), (Protocol::Http, &[])] {
            let asked: Vec<Port> = ports.iter().filter(|(other, _)| *other == protocol).flat_map(|(_, ports)| ports).copied().collect();
            let given = ports.iter().any(|(other, _)| *other == protocol);
            let wanted = if given { asked } else if net { usual.iter().map(|port| (None, *port)).collect() } else { Vec::new() };
            // Whoever can send messages can put aircraft on the map. So that is only for this computer, unless asked for. The
            // same goes for questions, because web pages could ask them, too.
            let usual = if protocol.is_input() || protocol == Protocol::Http { Access::Here } else { Access::Everywhere };
            let access = |own: Option<IpAddr>| own.or(bind).map_or(usual, Access::At);
            config.ports.extend(wanted.into_iter().filter(|(_, port)| *port != 0).map(|(own, port)| (access(own), port, protocol)));
        }
        let silent = config.directory.is_none() && config.metrics.is_none() && config.ports.is_empty() && config.targets.is_empty() && !config.interactive;
        config.raw = (raw || silent) && !quiet;
        if config.raw && config.interactive {
            return Err("--raw and --interactive both need the terminal".to_owned());
        }
        Ok(config)
    }

    /// The place of the antenna as it shall appear in `receiver.json`.
    pub fn shown_place(&self) -> Option<Place> {
        let round = |degrees: f64| (degrees * 100.0).round() / 100.0;
        match self.accuracy {
            0 => None,
            1 => self.station.place.map(|place| Place { latitude: round(place.latitude), longitude: round(place.longitude) }),
            _ => self.station.place,
        }
    }
}

/// A port, and the address that it is opened at, if it has one of its own.
type Port = (Option<IpAddr>, u16);

/// Ports, separated by commas.
fn list(name: &str, text: &str) -> Result<Vec<Port>, String> {
    let one = |text: &str| text.parse().map(|port| (None, port)).or_else(|_| text.parse::<SocketAddr>().map(|both| (Some(both.ip()), both.port())));
    text.split(',').map(|port| one(port.trim()).map_err(|_| format!("{name} takes ports like 30005, not {port}"))).collect()
}

/// A server: `HOST,PORT,PROTOCOL` and perhaps `uuid=ID`.
fn target(text: &str) -> Result<Target, String> {
    let wrong = || format!("--net-connector takes HOST,PORT,PROTOCOL, not {text}");
    let mut parts = text.split(',').map(str::trim);
    let (Some(host), Some(port), Some(protocol)) = (parts.next().filter(|host| !host.is_empty()), parts.next().and_then(|port| port.parse().ok()), parts.next()) else {
        return Err(wrong());
    };
    let (protocol, introduces) = match protocol {
        "beast_out" => (Protocol::BeastOut, false),
        "beast_reduce_out" => (Protocol::BeastReducedOut, false),
        "beast_reduce_plus_out" => (Protocol::BeastReducedOut, true),
        "raw_out" => (Protocol::AvrOut, false),
        "sbs_out" => (Protocol::BaseStationOut, false),
        "json_out" => (Protocol::JsonOut, false),
        "vrs_out" => (Protocol::VirtualRadarOut, false),
        "beast_in" => (Protocol::BeastIn, false),
        "raw_in" => (Protocol::AvrIn, false),
        "sbs_in" => (Protocol::BaseStationIn, false),
        other => return Err(format!("--net-connector does not know the protocol {other}")),
    };
    let mut identity = None;
    for more in parts {
        match more.split_once('=') {
            Some(("uuid", id)) if (1..=36).contains(&id.len()) && id.bytes().all(|byte| byte.is_ascii_hexdigit() || byte == b'-') => identity = Some(id.to_owned()),
            _ => return Err(wrong()),
        }
    }
    Ok(Target { host: host.to_owned(), port, protocol, identity: identity.filter(|_| introduces) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(line: &str) -> Result<Config, String> {
        Config::parse(line.split_whitespace().map(str::to_owned))
    }

    #[test]
    fn a_recording() {
        let config = parse("--iq-file a.iq --time --stats --fix 1 --threshold 2.5").unwrap();
        assert_eq!(config.input, Input::Recording { name: "a.iq".to_owned(), throttled: false });
        assert_eq!((config.raw, config.time, config.stats, config.demodulator.repair, config.demodulator.threshold), (true, true, true, 1, 2.5));
        let config = parse("--fix=0 --iq-file=name=with=signs.iq --throttle --net-ro-port 30002").unwrap();
        assert_eq!(config.input, Input::Recording { name: "name=with=signs.iq".to_owned(), throttled: true });
        assert_eq!((config.raw, config.demodulator.repair, config.ports), (false, 0, vec![(Access::Everywhere, 30002, Protocol::AvrOut)]));
        assert_eq!((parse("--iq-file - --fix --raw --net").unwrap().demodulator.repair, parse("--iq-file - --no-fix").unwrap().demodulator.repair), (3, 0));
        assert!(!parse("--iq-file - --quiet").unwrap().raw);
    }

    /// Settings as they are in use with other decoders.
    #[test]
    fn a_station() {
        let config = parse(
            "--write-json /run/glint --quiet --device 0 --device-type rtlsdr --gain auto --ppm 0 --lat 51.5 --lon -0.1 --max-range 300 --write-json-every 1 --net \
             --net-ri-port 30001 --net-ro-port 30002 --net-sbs-port 30003 --net-bi-port 30004,30104 --net-bo-port 30005 \
             --net-connector=feed.example.com,30004,beast_reduce_plus_out,uuid=00000000-1111-2222-3333-444444444444 --json-location-accuracy 1 --range-outline-hours 24",
        )
        .unwrap();
        let radio = Settings { device: Device::Stick("0".to_owned()), gain: None, off: 0, bias_tee: false };
        assert_eq!((&config.input, config.raw, config.interval), (&Input::Radio(radio), false, 1.0));
        let out = [(30005, Protocol::BeastOut), (30002, Protocol::AvrOut), (30003, Protocol::BaseStationOut)].map(|(port, protocol)| (Access::Everywhere, port, protocol));
        let input = [(30004, Protocol::BeastIn), (30104, Protocol::BeastIn), (30001, Protocol::AvrIn)].map(|(port, protocol)| (Access::Here, port, protocol));
        assert_eq!(config.ports, [out, input].concat());
        let identity = Some("00000000-1111-2222-3333-444444444444".to_owned());
        assert_eq!(config.targets, [Target { host: "feed.example.com".to_owned(), port: 30004, protocol: Protocol::BeastReducedOut, identity }]);
        assert_eq!((config.station.place.unwrap().longitude, config.station.range), (-0.1, 300.0 * 1852.0));
        assert_eq!(config.shown_place(), Some(Place { latitude: 51.5, longitude: -0.1 }));
        assert_eq!((config.ignored.len(), config.outline_hours), (0, 24));
    }

    #[test]
    fn more_ways_in_and_out() {
        let config = parse("--net-only --net-json-port 30047 --net-vrs-port 30010 --net-vrs-interval 2 --net-sbs-in-port 30008 --net-http-port 30080 --net-connector a,1,json_out --net-connector b,2,sbs_in").unwrap();
        let more = [(Access::Everywhere, 30047, Protocol::JsonOut), (Access::Everywhere, 30010, Protocol::VirtualRadarOut), (Access::Here, 30008, Protocol::BaseStationIn), (Access::Here, 30080, Protocol::Http)];
        assert_eq!((&config.ports[5..], config.list_interval), (&more[..], 2.0));
        assert_eq!(config.targets.iter().map(|target| target.protocol).collect::<Vec<_>>(), [Protocol::JsonOut, Protocol::BaseStationIn]);
        let config = parse("--device 0 --write-prom /run/glint.prom --stats-every 3600 --range-outline-hours 12.5 --forward-mlat").unwrap();
        assert_eq!((config.metrics, config.stats_interval, config.outline_hours, config.forward, config.raw), (Some(PathBuf::from("/run/glint.prom")), Some(3600), 13, [true, false], false));
        let config = parse("--iq-file a.iq --interactive").unwrap();
        assert_eq!((config.interactive, config.raw, config.input), (true, false, Input::Recording { name: "a.iq".to_owned(), throttled: true }));
    }

    #[test]
    fn other_radios() {
        let radio = |line: &str| match parse(line).unwrap().input {
            Input::Radio(settings) => settings,
            other => panic!("{other:?}"),
        };
        assert_eq!(radio("--device-type rtltcp --device 192.168.1.5:1235 --gain 40.2").device, Device::Server("192.168.1.5".to_owned(), 1235));
        assert_eq!(radio("--device-type rtltcp --device [::1]:1235").device, Device::Server("::1".to_owned(), 1235));
        assert_eq!(radio("--device-type rtltcp --device attic").device, Device::Server("attic".to_owned(), 1234));
        let settings = radio("--device 00001090 --gain 40.2 --ppm -3 --enable-biastee");
        assert_eq!(settings, Settings { device: Device::Stick("00001090".to_owned()), gain: Some(40.2), off: -3, bias_tee: true });
        assert_eq!(radio("--device 0 --gain -10").gain, None);
        let config = parse("--net-only").unwrap();
        assert_eq!((config.input, config.ports.len()), (Input::Network, 5));
        assert!(parse("--net --net-bo-port 0 --device 0").unwrap().ports.iter().all(|(_, _, protocol)| *protocol != Protocol::BeastOut));
    }

    #[test]
    fn ports_have_addresses() {
        let at = |address: &str| Access::At(address.parse().unwrap());
        let ports = |line: &str| parse(&format!("--device 0 {line}")).unwrap().ports;
        assert_eq!(
            ports("--net-bi-port 30004,0.0.0.0:30104 --net-bo-port [::1]:30005,30015 --net-beast-reduce-out-port 192.168.1.5:30006"),
            [
                (at("::1"), 30005, Protocol::BeastOut),
                (Access::Everywhere, 30015, Protocol::BeastOut),
                (Access::Here, 30004, Protocol::BeastIn),
                (at("0.0.0.0"), 30104, Protocol::BeastIn),
                (at("192.168.1.5"), 30006, Protocol::BeastReducedOut),
            ]
        );
        // One address for all that have none of their own, wherever it stands in the line.
        assert_eq!(
            ports("--net-bi-port 30004 --net-bo-port 127.0.0.1:30005 --net-bind-address 192.168.1.5 --net-sbs-port 30003"),
            [(at("127.0.0.1"), 30005, Protocol::BeastOut), (at("192.168.1.5"), 30003, Protocol::BaseStationOut), (at("192.168.1.5"), 30004, Protocol::BeastIn)]
        );
    }

    #[test]
    fn wrong_options_are_refused() {
        for (line, explanation) in [
            ("--iq-file a --fix 4", "--fix takes 0, 1, 2 or 3, not 4"),
            ("--iq-file a --fix -1", "--fix takes 0, 1, 2 or 3, not -1"),
            ("--iq-file", "--iq-file needs a value"),
            ("--threshold 0.5", "--threshold takes a number from 1 to 10, not 0.5"),
            ("--threshold NaN", "--threshold takes a number from 1 to 10, not NaN"),
            ("--time=yes", "--time takes no value"),
            ("--iq-file a --raw --interactive", "--raw and --interactive both need the terminal"),
            ("--device 0 --range-outline-hours 0", "--range-outline-hours takes hours from 1 to 168, not 0"),
            ("--loud", "unknown option --loud"),
            ("a.iq", "unknown option a.iq"),
            ("", "nothing to do: name a stick with --device or a recording with --iq-file"),
            ("--device 0 --lat 91 --lon 0", "--lat takes degrees from -90 to 90, not 91"),
            ("--device 0 --lat 51", "--lat and --lon belong together"),
            ("--device 0 --gain loud", "--gain takes auto or a number of decibels from 0 to 49.6, not loud"),
            ("--device-type modesbeast", "--device-type takes rtlsdr, rtltcp or none, not modesbeast"),
            ("--device-type rtltcp", "--device-type rtltcp needs --device HOST:PORT"),
            ("--net-bo-port 30005,x", "--net-bo-port takes ports like 30005, not x"),
            ("--net-bi-port attic:30004", "--net-bi-port takes ports like 30005, not attic:30004"),
            ("--net-bind-address everywhere", "--net-bind-address takes an address like 127.0.0.1, not everywhere"),
            ("--net-connector example.com,30004", "--net-connector takes HOST,PORT,PROTOCOL, not example.com,30004"),
            ("--net-connector example.com,30004,smoke", "--net-connector does not know the protocol smoke"),
            ("--net-connector example.com,30004,beast_out,uuid=<b>", "--net-connector takes HOST,PORT,PROTOCOL, not example.com,30004,beast_out,uuid=<b>"),
        ] {
            assert_eq!(parse(line).unwrap_err(), explanation, "{line}");
        }
    }

    #[test]
    fn the_place_can_be_kept_private() {
        let shown = |accuracy: &str| parse(&format!("--device 0 --lat 51.50853 --lon -0.12574 {accuracy}")).unwrap().shown_place();
        assert_eq!(shown("").unwrap().latitude, 51.50853);
        assert_eq!(shown("--json-location-accuracy 1"), Some(Place { latitude: 51.51, longitude: -0.13 }));
        assert_eq!(shown("--json-location-accuracy 0"), None);
        assert_eq!(parse("--device 0 --lat 0 --lon 0").unwrap().station.place, None);
    }

    /// Every option in the help exists, and the lines fit into a usual terminal.
    #[test]
    fn the_help_is_right() {
        for word in HELP.split(|letter: char| !(letter.is_ascii_alphanumeric() || letter == '-')).filter(|word| word.starts_with("--")) {
            let known = matches!(word, "--help" | "--version") || !matches!(parse(word), Err(error) if error.starts_with("unknown"));
            assert!(known, "{word}");
        }
        assert!(HELP.lines().all(|line| line.len() <= 100));
    }
}
