# Glint

Glint turns a Raspberry Pi and a cheap RTL-SDR stick into a receiver for aircraft. It reads the ADS-B and Mode S
signals that aircraft send on 1090 MHz, and passes them on to maps, to feeders and to your own programs.

It is made for small computers and for weak signals:

* **It hears more.** From the same ten minutes of the same antenna, Glint read 6,619 messages and readsb 4,830.
  [How this was measured](docs/MEASUREMENTS.md)
* **It does not make things up.** Glint repairs damaged messages, but a repaired message can never bring an
  aircraft onto your map. Only messages that arrived without a single wrong bit prove that an address exists.
* **It is small.** It needs 1 MB of memory, or 5 MB together with the driver of the stick. The program is one file
  of about 1 MB.
* **It fits in.** The ports and files are the ones that maps, feeders and MLAT clients expect. It can take the
  place of readsb or dump1090-fa, and you can go back at any time.
* **It is easy to check.** It is written in Rust, without `unsafe` code and without any other library.

![Artificial aircraft over London, received by Glint and shown by My Sky](docs/map.webp)

## Install

You need an RTL-SDR stick with an antenna for 1090 MHz, and a Raspberry Pi 2 or newer (also a Zero 2 W, but not the
first Pi and the first Zero) or a PC, with Raspberry Pi OS, Debian or Ubuntu.

```
wget https://github.com/darshan64-bit/glint/releases/latest/download/glint-$(dpkg --print-architecture).deb
sudo apt install ./glint-$(dpkg --print-architecture).deb
```

If no other decoder is installed, Glint starts at once, and again whenever the computer starts. This shows how it
is doing:

```
systemctl status glint
```

**Tell it where your antenna stands.** Without that it knows no distances, cannot show aircraft on the ground, and
cannot recognise impossible positions. Open the file `/etc/default/glint`, enter the place, and start Glint again:

```
sudo nano /etc/default/glint
sudo systemctl restart glint
```

Glint has no map of its own. [My Sky](https://github.com/darshan64-bit/my-sky) and tar1090 are two that work with
it.

### If you already have readsb or dump1090-fa

If you are happy with it, there is no need to change. If you want to try Glint: both can be installed, but only one
of them can use the stick at a time. Glint takes over the settings of readsb when it is installed, and waits until
you start it:

```
sudo systemctl enable --now glint
```

This stops the other one. Maps and feeders connect again by themselves within a minute. And this is the way back:

```
sudo systemctl disable --now glint
sudo systemctl start readsb
```

If the other one is dump1090-fa, enter the place of your antenna as described above, and write `dump1090-fa` instead
of `readsb` in the last line.

## What works with it

| Program | How | Tested |
|---|---|---|
| tar1090 | reads the files in `/run/readsb` | current version, with a browser |
| graphs1090 | reads the files in `/run/readsb` | current version |
| ultrafeeder, readsb | take messages from port 30005 | current version |
| My Sky | reads the files in `/run/readsb` | current version, with a browser, and at a station |
| mlat-client of ADSBexchange and RadarBox | port 30005, results back to port 30104 | at a station |
| Flightradar24, AirNav RadarBox, Plane Finder, ADSBexchange | take messages from port 30005 | at a station |
| feed.map.flights | Glint connects to it | at a station |

Not tested yet: FlightAware's piaware, Virtual Radar Server and others. If you try one, please tell us how it went.

| Port | Contents |
|---|---|
| 30005 | every message with its time and strength, in the Beast format |
| 30002 | every message as text (AVR) |
| 30003 | decoded values as text (BaseStation, SBS) |
| 30004, 30104 | takes messages of other receivers and results of MLAT, in the Beast format |

The folder for maps contains `aircraft.json` (new every second), `receiver.json`, `stats.json` and `status.json`,
with the same names of fields as in readsb. The programs above work without its other files (`.binCraft`, `.pb`,
`outline.json`), so Glint does not write them.

## How good is it?

**Ten minutes at one antenna** in a city, with ten aircraft in the air. Both programs got the same recording:

| | Glint | readsb |
|---|---:|---:|
| Messages | 6,619 | 4,830 |
| Aircraft that were there | 10 | 10 |
| Aircraft that do not exist | 0 | 21 |
| Computing time for one minute of it | 4.4 s | 5.8 s |

**In daily use** at the same station, with the stick:

| | Glint | readsb |
|---|---:|---:|
| Memory | 4.6 MB | 7.6 MB |
| Computing time at night, share of one core of a Raspberry Pi 3 | 12 % | 11 to 13 % |
| The same in the morning, with more aircraft and noise | 11 to 16 % | not measured |

**With artificial signals**, of which it is known what was sent, Glint reads messages that are 2.5 dB weaker:

![Share of DF 17 messages received at different strengths. Glint reaches 50 % at 7.8 dB, readsb at 10.4 dB.](docs/weak-signals.svg)

This is one antenna and one kind of stick. Your result will be different. [All measurements](docs/MEASUREMENTS.md)
tells the details, the checks behind the numbers, and what they do not show.

## Without a radio

Glint reads recordings with 2.4 million samples per second, as `rtl_sdr -s 2400000` writes them:

```
glint --iq-file recording.iq --stats
```

A recording tells which aircraft can be heard where you are, and so roughly where you are. Think of that before you
give one away.

If you have none, Glint can listen to artificial aircraft over London. For this you need [Rust](https://rustup.rs)
and the source code:

```
cargo build --release --bin glint --example traffic
target/release/examples/traffic seconds=600 | target/release/glint --iq-file - --throttle --net --write-json /tmp/glint
```

`glint --help` explains all options.

## Limits

* Only RTL-SDR sticks, and only 2.4 million samples per second. Other radios can take part if their program sends
  Beast to port 30004.
* No Mode A and C, and no UAT on 978 MHz.
* After the start Glint looks for the best amplification. Every step takes a second and a half without reception.
  With a fixed number, for example `--gain 40`, there is no search.
* It is brand new. So far it was tested with recordings, with artificial signals and for some hours at one station,
  and never yet with hundreds of aircraft at a time.
* It is made for enthusiasts. Never use it to navigate or to keep aircraft apart.

## More

* [How it works](docs/ARCHITECTURE.md)
* [All measurements](docs/MEASUREMENTS.md)
* [Changes](docs/CHANGES.md), [security](SECURITY.md), and [how to help](CONTRIBUTING.md)

## Licence

Copyright (c) 2026 darshan64-bit. Glint is free software under the [MIT licence](LICENSE): you may use, change and
pass it on, also in products of your own, as long as the copyright notice stays with it.

The values in `src/magnetic.rs` are from the World Magnetic Model 2025 of NOAA NCEI and the British Geological
Survey, which is in the public domain.
