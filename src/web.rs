// SPDX-FileCopyrightText: 2026 darshan64-bit
// SPDX-License-Identifier: MIT

//! What other programs can ask for over HTTP: the same files as in the folder for maps, always new, and only the aircraft
//! that somebody wants to know about.

use crate::aircraft::{Aircraft, Tracker};
use crate::cpr::{Place, NAUTICAL_MILE};
use crate::dsp::CLOCK_RATE;

/// What can be asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    /// A list of the others.
    Index,
    /// `aircraft.json`.
    Aircraft,
    /// `receiver.json`.
    Receiver,
    /// `stats.json`.
    Statistics,
    /// `status.json`.
    Status,
    /// `outline.json`.
    Outline,
    /// Numbers for Prometheus.
    Metrics,
}

/// What [`Page::Index`] says.
pub const INDEX: &str = "\
Glint

/aircraft.json   the aircraft at the moment
                 ?address=40621D,3C4DD2   only these
                 ?callsign=BAW            only those that begin with this
                 ?squawk=7700             only this code
                 ?above=10000&below=20000 only between these altitudes in feet
                 ?within=50               only so many nautical miles around the station, or around
                                          another place with &lat=51.5&lon=-0.12
/receiver.json   the receiver
/stats.json      statistics
/status.json     how long it is running
/outline.json    the farthest places in each direction
/metrics         numbers for Prometheus
";

/// Which aircraft somebody wants to know about. All conditions must be met.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Filter {
    addresses: Vec<u32>,
    callsign: Option<String>,
    squawk: Option<u16>,
    /// Altitudes in feet.
    above: Option<i32>,
    below: Option<i32>,
    /// A distance in metres, and around what.
    within: Option<(f64, Place)>,
}

impl Filter {
    /// Whether this aircraft is wanted.
    pub fn wants(&self, aircraft: &Aircraft, now: u64) -> bool {
        // On the ground there is no altitude, but it is lower than all others.
        let altitude = || if aircraft.ground.get(now) == Some(true) { Some(i32::MIN) } else { aircraft.altitude.get(now) };
        let fix = || aircraft.fix().filter(|fix| now.saturating_sub(fix.tick) <= 60 * u64::from(CLOCK_RATE));
        (self.addresses.is_empty() || self.addresses.contains(&aircraft.address))
            && self.callsign.as_ref().is_none_or(|wanted| aircraft.callsign.last().is_some_and(|callsign| callsign.as_str().starts_with(wanted)))
            && self.squawk.is_none_or(|wanted| aircraft.squawk.last() == Some(wanted))
            && self.above.is_none_or(|least| altitude().is_some_and(|feet| feet >= least))
            && self.below.is_none_or(|most| altitude().is_some_and(|feet| feet <= most))
            && self.within.is_none_or(|(distance, middle)| fix().is_some_and(|fix| middle.distance(fix.place) <= distance))
    }
}

/// Reads what somebody asks for, for example `/aircraft.json?within=50`. `None` if there is no such page, and the text of
/// an error explains what is wrong with a condition.
pub fn read(target: &str, tracker: &Tracker) -> Result<Option<(Page, Filter)>, String> {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let page = match path {
        "/" => Page::Index,
        "/aircraft.json" => Page::Aircraft,
        "/receiver.json" => Page::Receiver,
        "/stats.json" => Page::Statistics,
        "/status.json" => Page::Status,
        "/outline.json" => Page::Outline,
        "/metrics" => Page::Metrics,
        _ => return Ok(None),
    };
    let mut filter = Filter::default();
    // Browsers and maps like to add a number, so that they get something new. Only the aircraft can be chosen.
    if page != Page::Aircraft {
        return Ok(Some((page, filter)));
    }
    let (mut within, mut latitude, mut longitude) = (None, None, None);
    for (name, value) in query.split('&').filter(|part| !part.is_empty()).filter_map(|part| part.split_once('=')) {
        let wrong = || format!("{name} does not take this value");
        let number = |least: f64, most: f64| value.parse().ok().filter(|number| (least..=most).contains(number)).ok_or_else(wrong);
        match name {
            "address" | "hex" => {
                let one = |text: &str| u32::from_str_radix(text, 16).ok().filter(|address| *address < 1 << 24 && !text.starts_with('+'));
                filter.addresses = value.split(',').map(one).collect::<Option<_>>().ok_or_else(wrong)?;
            }
            "callsign" | "flight" => {
                let letters = (1..=8).contains(&value.len()) && value.bytes().all(|letter| letter.is_ascii_alphanumeric());
                filter.callsign = Some(letters.then(|| value.to_ascii_uppercase()).ok_or_else(wrong)?);
            }
            "squawk" => {
                let digits = value.len() == 4 && value.bytes().all(|digit| (b'0'..=b'7').contains(&digit));
                filter.squawk = Some(u16::from_str_radix(value, 16).ok().filter(|_| digits).ok_or_else(wrong)?);
            }
            "above" => filter.above = Some(number(-2000.0, 200_000.0)? as i32),
            "below" => filter.below = Some(number(-2000.0, 200_000.0)? as i32),
            "within" => within = Some(number(0.0, 11_000.0)? * NAUTICAL_MILE),
            "lat" => latitude = Some(number(-90.0, 90.0)?),
            "lon" => longitude = Some(number(-180.0, 180.0)?),
            _ => return Err(format!("there is no condition called {}", name.chars().filter(char::is_ascii_alphanumeric).take(20).collect::<String>())),
        }
    }
    filter.within = match (within, latitude, longitude) {
        (None, None, None) => None,
        (Some(distance), Some(latitude), Some(longitude)) => Some((distance, Place { latitude, longitude })),
        (Some(distance), None, None) => Some((distance, tracker.station().place.ok_or("within needs lat and lon, because Glint does not know where its antenna stands")?)),
        _ => return Err("lat and lon belong together, and to within".to_owned()),
    };
    Ok(Some((page, filter)))
}

/// A complete answer, ready to be sent. `body` is left out if only its description was asked for.
pub fn answer(status: u16, kind: &str, body: &str, only_description: bool) -> Vec<u8> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        _ => "Error",
    };
    let allow = if status == 405 { "Allow: GET, HEAD\r\n" } else { "" };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n{allow}Cache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
        body.len()
    );
    [head.as_bytes(), if only_description { b"" } else { body.as_bytes() }].concat()
}

/// A request that has come in completely.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// For this page.
    Get {
        /// The path and what follows it.
        target: String,
        /// Whether only the description of the page is wanted.
        only_description: bool,
    },
    /// To change something, which is not possible here.
    Other,
    /// Not in the language of HTTP.
    Broken,
}

/// Collects a request. However long it is, only a few kilobytes are kept.
#[derive(Debug, Default)]
pub struct RequestReader {
    head: Vec<u8>,
    done: bool,
}

impl RequestReader {
    const MOST: usize = 8192;

    /// Takes in some bytes. Returns the request once it is complete, and nothing after that.
    pub fn read(&mut self, bytes: &[u8]) -> Option<Request> {
        if self.done {
            return None;
        }
        // The end may have been cut in two.
        let before = self.head.len().saturating_sub(3);
        self.head.extend_from_slice(&bytes[..bytes.len().min(Self::MOST + 1 - self.head.len())]);
        let ends = |end: &[u8]| self.head[before..].windows(end.len()).any(|part| part == end);
        let complete = ends(b"\r\n\r\n") || ends(b"\n\n");
        if !complete && self.head.len() <= Self::MOST {
            return None;
        }
        self.done = true;
        let head = std::mem::take(&mut self.head);
        let first = head.split(|byte| *byte == b'\n').next().unwrap_or_default();
        let words: Vec<&str> = std::str::from_utf8(first).unwrap_or_default().split_ascii_whitespace().collect();
        Some(match words[..] {
            _ if !complete => Request::Broken,
            [method, target, version] if version.starts_with("HTTP/1.") && target.starts_with('/') => match method {
                "GET" | "HEAD" => Request::Get { target: target.to_owned(), only_description: method == "HEAD" },
                _ => Request::Other,
            },
            _ => Request::Broken,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::{Evidence, Frame};
    use crate::position::Station;
    use crate::synth::frames;

    const SECOND: u64 = CLOCK_RATE as u64;

    #[test]
    fn requests_are_read_however_they_are_cut() {
        let get = |target: &str| Request::Get { target: target.to_owned(), only_description: false };
        for (text, expected) in [
            ("GET /aircraft.json?within=50 HTTP/1.1\r\nHost: glint\r\n\r\n", get("/aircraft.json?within=50")),
            ("GET / HTTP/1.0\n\n", get("/")),
            ("HEAD /metrics HTTP/1.1\r\n\r\n", Request::Get { target: "/metrics".to_owned(), only_description: true }),
            ("POST /aircraft.json HTTP/1.1\r\n\r\n", Request::Other),
            ("GET http://example.com/ HTTP/1.1\r\n\r\n", Request::Broken),
            ("hello\r\n\r\n", Request::Broken),
            ("\r\n\r\n", Request::Broken),
        ] {
            for size in [1, 2, 5, 1000] {
                let mut reader = RequestReader::default();
                let found: Vec<Request> = text.as_bytes().chunks(size).filter_map(|piece| reader.read(piece)).collect();
                assert_eq!(found.as_slice(), std::slice::from_ref(&expected), "{text:?}");
                assert_eq!(reader.read(text.as_bytes()), None);
            }
        }
        // Something without an end costs little.
        let mut reader = RequestReader::default();
        let found: Vec<Request> = (0..100).filter_map(|_| reader.read(&[b'x'; 1000])).collect();
        assert_eq!((found, reader.head.capacity()), (vec![Request::Broken], 0));
    }

    #[test]
    fn only_the_aircraft_that_are_wanted() {
        let london = Place { latitude: 51.5, longitude: 0.0 };
        let mut tracker = Tracker::new(Station { place: Some(london), ..Station::default() });
        for (address, callsign, latitude, feet, squawk) in [(0x40_621D, "GLT42", 52.0, 38_000, 0x7700), (0x3C_4DD2, "SKY7", 53.0, 5000, 0x1000)] {
            let place = Place { latitude, longitude: 0.0 };
            for content in [frames::airborne(place, feet, false), frames::airborne(place, feet, true), frames::callsign(callsign)] {
                tracker.receive(&Frame::invented(&frames::squitter(17, 5, address, content), SECOND, Evidence::Clean)).unwrap();
            }
            for _ in 0..2 {
                tracker.receive(&Frame::invented(&frames::squawk_reply(address, squawk), SECOND, Evidence::AddressOnly)).unwrap();
            }
        }
        let wanted = |target: &str| {
            let (page, filter) = read(target, &tracker).unwrap().unwrap();
            assert_eq!(page, Page::Aircraft);
            let mut found: Vec<u32> = tracker.aircraft(2 * SECOND).filter(|aircraft| filter.wants(aircraft, 2 * SECOND)).map(|aircraft| aircraft.address).collect();
            found.sort_unstable();
            found
        };
        let (near, far) = (0x40_621D, 0x3C_4DD2);
        for (target, expected) in [
            ("/aircraft.json", &[far, near][..]),
            ("/aircraft.json?address=40621d,AAAAAA", &[near]),
            ("/aircraft.json?callsign=sky", &[far]),
            ("/aircraft.json?squawk=7700", &[near]),
            ("/aircraft.json?above=10000", &[near]),
            ("/aircraft.json?below=10000&above=0", &[far]),
            ("/aircraft.json?within=40", &[near]),
            ("/aircraft.json?within=40&lat=53&lon=0", &[far]),
            ("/aircraft.json?within=40&below=10000", &[]),
        ] {
            assert_eq!(wanted(target), expected, "{target}");
        }
        for (target, explanation) in [
            ("/aircraft.json?address=xyz", "address does not take this value"),
            ("/aircraft.json?address=1234567", "address does not take this value"),
            ("/aircraft.json?squawk=778", "squawk does not take this value"),
            ("/aircraft.json?callsign=%20", "callsign does not take this value"),
            ("/aircraft.json?within=NaN", "within does not take this value"),
            ("/aircraft.json?lat=5", "lat and lon belong together, and to within"),
            ("/aircraft.json?<b>=1", "there is no condition called b"),
        ] {
            assert_eq!(read(target, &tracker).unwrap_err(), explanation, "{target}");
        }
        assert!(read("/aircraft.json?within=5", &Tracker::default()).unwrap_err().contains("where its antenna stands"));
        assert_eq!(read("/../etc/passwd", &tracker), Ok(None));
        assert_eq!(read("/stats.json?_=123", &tracker), Ok(Some((Page::Statistics, Filter::default()))));
    }

    #[test]
    fn answers_are_complete() {
        let text = |only| String::from_utf8(answer(200, "text/plain", "hello", only)).unwrap();
        assert!(text(false).starts_with("HTTP/1.1 200 OK\r\n") && text(false).ends_with("\r\n\r\nhello"));
        assert!(text(true).contains("Content-Length: 5\r\n") && text(true).ends_with("\r\n\r\n"));
        assert!(String::from_utf8(answer(405, "text/plain", "", false)).unwrap().contains("Allow: GET, HEAD"));
    }
}
