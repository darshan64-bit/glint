# Glint

Glint turns a Raspberry Pi and a cheap RTL-SDR stick into a receiver for aircraft. It reads the ADS-B and Mode S
signals that aircraft send on 1090 MHz, and passes them on to maps, to feeders and to your own programs.

It is made for small computers and for weak signals:

* **It hears more.** From the same antenna, in the same ten minutes, Glint read 4,126 messages and readsb 2,386.
  [How this was measured](docs/MEASUREMENTS.md)
* **It does not make things up.** Glint repairs damaged messages, but a repaired message can never bring an
  aircraft onto your map. Only messages that arrived without a single wrong bit prove that an address exists.
* **It is small.** It needs 1 MB of memory, or 5 MB together with the driver of the stick. With 1,000 aircraft and
  12 connected programs it was 6 MB. The program is one file of about 1 MB.
* **It keeps going.** If the stick is unplugged for a moment or its driver crashes, Glint starts it again. Your maps
  and feeders stay connected.
* **It fits in.** The ports and files are the ones that maps, feeders and MLAT clients expect. It can take the
  place of readsb or dump1090-fa, and you can go back at any time.
* **It is easy to check.** It is written in Rust, without `unsafe` code and without any other library.

![Artificial aircraft over London, received by Glint and shown by My Sky](docs/map.webp)

## Install

You need an RTL-SDR stick with an antenna for 1090 MHz, and a Raspberry Pi 2 or newer (also a Zero 2 W, but not the
first Pi and the first Zero) or a PC, with Raspberry Pi OS, Debian or Ubuntu.

```
wget -O glint.deb https://github.com/darshan64-bit/glint/releases/latest/download/glint-$(dpkg --print-architecture).deb
sudo apt install ./glint.deb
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

### Upgrade

Run the two commands of the installation again. Your settings stay as they are, and reception stops for about three
seconds. `glint --version` tells which version you have. [What is new](docs/CHANGES.md)

## What works with it

| Program | How | Tested |
|---|---|---|
| tar1090 | reads the files in `/run/readsb` | current version, with a browser |
| graphs1090 | reads the files in `/run/readsb` | current version |
| ultrafeeder, readsb | take messages from port 30005 | current version |
| piaware of FlightAware | takes messages from port 30005 | its receiving part, `faup1090`, current version |
| My Sky | reads the files in `/run/readsb` | current version, with a browser, and at a station |
| mlat-client of ADSBexchange and RadarBox | port 30005, results back to port 30104 | at a station |
| Flightradar24, AirNav RadarBox, Plane Finder, ADSBexchange | take messages from port 30005 | at a station |
| feed.map.flights | Glint connects to it | at a station |

Not tested yet: Virtual Radar Server itself, and others. What Glint sends to it was only compared with the description. If you try one, please tell us how it went.

| Port | Contents |
|---|---|
| 30005 | every message with its time and strength, in the Beast format |
| 30002 | every message as text (AVR) |
| 30003 | decoded values as text (BaseStation, SBS) |
| 30004, 30104 | takes messages of other receivers and results of MLAT, in the Beast format, only from programs on the same computer |

These are options in `NET_OPTIONS`, in the file `/etc/default/glint`:

* **Messages from another computer:** `--net-bi-port 0.0.0.0:30004,30104` opens port 30004 to your network. Then every
  device there can put aircraft on your map.
* **Fewer messages, for a slow connection:** `--net-beast-reduce-out-port 30006` opens one more port in the Beast
  format. It sends similar messages of an aircraft at most twice a second.
* **More ways in and out:** each of these opens one more port.

  | Option | Contents |
  |---|---|
  | `--net-json-port 30047` | one line of JSON for every new place of an aircraft |
  | `--net-vrs-port 33005` | lists of all aircraft for Virtual Radar Server |
  | `--net-http-port 30080` | answers over HTTP, for example `http://localhost:30080/aircraft.json?within=50` |
  | `--net-ri-port 30001` | takes messages as text (AVR) |
  | `--net-sbs-in-port 30008` | takes decoded values as text (BaseStation, SBS) |

  The last three are open only to programs on the same computer. An address in front, as in
  `--net-http-port 0.0.0.0:30080`, opens them to your network. The page `/` lists everything that can be asked for.
* **Results of MLAT for other programs:** `--forward-mlat` sends them out again on port 30005, marked as results.
* **A port at one address only:** put the address in front, as in `--net-bo-port 127.0.0.1:30005`.

The folder for maps contains `aircraft.json` (new every second), `receiver.json`, `stats.json`, `status.json` and
`outline.json`, with the same names of fields as in readsb. The programs above work without its other files
(`.binCraft`, `.pb`), so Glint does not write them.

**The outline of your range:** `outline.json` has the farthest place in each direction where your antenna has heard an
aircraft in the last 24 hours. tar1090 draws it on the map. It begins anew when Glint starts.

**Prometheus:** `--write-prom /run/readsb/glint.prom` writes a file with numbers every ten seconds, for the
`node_exporter`. Or let Prometheus ask for `/metrics` at the port for HTTP.

**Why is the folder called `/run/readsb`?** For compatibility: this is where tar1090 and other maps look for their
files. So they work with Glint at once, and you can change to Glint and back without touching them. Only the name is
the same. There is no code of readsb in Glint.

## Without the package

Every [release](https://github.com/darshan64-bit/glint/releases/latest) also has the plain program for each kind of
processor: `glint-linux-arm64`, `glint-linux-armhf` and `glint-linux-amd64`. It needs nothing else to run, so it also
works on systems that are not Debian, such as Alpine.

```
wget https://github.com/darshan64-bit/glint/releases/latest/download/{glint-linux-arm64,SHA256SUMS}
sha256sum --check --ignore-missing SHA256SUMS
chmod +x glint-linux-arm64
./glint-linux-arm64 --device 0 --gain auto --net --write-json /tmp/glint
```

To use a stick, it needs the programs `rtl_sdr` and `rtl_tcp`, which most systems have in a package called `rtl-sdr`,
and your user needs the right to use the stick. On Debian that is the group `plugdev`.

## Which radios

| Radio | How | Tried |
|---|---|---|
| RTL-SDR stick at this computer | `--device 0` | yes, with the tuner R820T |
| RTL-SDR stick at another computer | `rtl_tcp` runs there, and Glint here with `--device-type rtltcp --device HOST:1234` | yes |
| SDRplay | its program `rsp_tcp` speaks the same language as `rtl_tcp` | not yet |
| Airspy | its own decoder `airspy_adsb` on the same computer can send Beast to port 30004. Glint then serves the maps, feeders and other programs | port 30004 yes, but not with an Airspy |
| Others | a program that writes 2.4 million samples per second, I and Q in turns, 8 bits without sign: `program \| glint --iq-file -` | with recordings |

Sticks with another tuner should work too: Glint asks the stick which steps of amplification it has. If you have one
of the radios that nobody has tried yet, please [tell us](CONTRIBUTING.md) how it went.

`--enable-biastee` supplies an amplifier at the antenna with power. Glint switches it on whenever it starts the
stick, also after it was unplugged. This is tested, but only without a real amplifier. Use it only if there is one:
the power could damage something else.

## How good is it?

**One antenna** in a city, on a Raspberry Pi 3. Both programs got the same samples:

| | Glint | readsb |
|---|---:|---:|
| Messages in ten minutes, in the evening | 4,126 | 2,386 |
| Messages in four minutes, in the morning | 4,329 | 2,729 |
| Addresses that nobody heard a second time, so probably noise | 1 | 35 |
| Computing time for one minute | 5.5 s | 7.1 s |
| Memory, with the driver of the stick | 5.4 MB | 7.6 MB |

Every additional message was compared with what is known of its aircraft. None of the 3,484 contradicts it.

**With artificial signals**, of which it is known what was sent, Glint reads messages that are 2.9 dB weaker:

![Share of DF 17 messages received at different strengths. Glint reaches 50 % at 7.5 dB, readsb at 10.4 dB.](docs/weak-signals.svg)

This is one antenna and one kind of stick. Your result will be different. [All measurements](docs/MEASUREMENTS.md)
tells the details, the checks behind the numbers, and what they do not show.

## In the terminal

`--interactive` shows a table of the aircraft, the nearest one first. If Glint runs as a service already, a second one can
listen to it, without a stick:

```
glint --device-type none --net-connector localhost,30005,beast_in --lat 51.5 --lon -0.12 --interactive
```

`Ctrl` and `C` end it.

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

* Only 2.4 million samples per second with 8 bits, as RTL-SDR sticks deliver them.
* From about 300 aircraft at a time, Glint needs more computing time than readsb: with 1,000 it is 41 % of one core
  of a Raspberry Pi 3 instead of 22 %. It reads a fifth more messages then.
* It is new. It was tested with recordings, with up to 1,000 artificial aircraft, and at one single station, where
  about a dozen aircraft are in range at a time.
* It is made for enthusiasts. Never use it to navigate or to keep aircraft apart.

**Not yet.** readsb can do these things, and Glint cannot so far:

* Mode A and C, and UAT on 978 MHz
* receivers that decode by themselves, like the Mode-S Beast, on USB
* SDRplay, BladeRF and other radios without a program in between
* traces of past flights, and heatmaps
* names, types and owners of aircraft in its files
* input in the formats ASTERIX, JAERO and Plane Finder

If you need one of them, readsb is the better choice today.

## More

* [How it works](docs/ARCHITECTURE.md)
* [All measurements](docs/MEASUREMENTS.md)
* [Changes](docs/CHANGES.md), [security](SECURITY.md), and [how to help](CONTRIBUTING.md)

## Licence

Copyright (c) 2026 darshan64-bit. Glint is free software under the [MIT licence](LICENSE): you may use, change and
pass it on, also in products of your own, as long as the copyright notice stays with it.

The values in `src/magnetic.rs` are from the World Magnetic Model 2025 of NOAA NCEI and the British Geological
Survey, which is in the public domain.
