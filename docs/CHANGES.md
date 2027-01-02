# Changes

## 0.3.0

Safer ports, many more ways in and out, and a little less computing time.

**Upgrade:** run the two commands of the [installation](https://github.com/darshan64-bit/glint#install) again. Your
settings stay as they are, and reception stops for about three seconds.

**Does another computer send messages to your Glint?** Then open the port for it, because this is no longer the
default: write `--net-bi-port 0.0.0.0:30004,30104` in `NET_OPTIONS` in `/etc/default/glint`, and start Glint again.
Feeders and MLAT clients on the same computer need no change.

**Ports**

- The ports 30004 and 30104 only take messages from programs on the same computer. Before this, every device in your
  network could put aircraft on your map
- Every port can have an address of its own, for example `--net-bo-port 127.0.0.1:30005`
- Programs that take messages (64) and programs that send some (32) no longer share their places. If all are taken, the
  log says so, and a sender that has been silent for at least ten minutes makes room
- `--net-beast-reduce-out-port` is now explained and tested: a port with fewer messages, for slow connections

**New outputs**

- `outline.json`: how far your antenna hears in each direction. tar1090 draws it on the map. `--range-outline-hours`
  tells for how long it remembers
- Numbers for Prometheus, in a file (`--write-prom`) or over HTTP
- `--net-http-port`: the files for maps over HTTP, and only the aircraft that you ask for, for example those within 50
  nautical miles, or with the squawk 7700
- `--net-json-port`: one line of JSON for every new place of an aircraft
- `--net-vrs-port`: lists of all aircraft for Virtual Radar Server
- `--interactive`: a table of the aircraft in the terminal
- `--stats-every`: statistics in the log, as often as you like

**New inputs**

- `--net-ri-port` takes messages as text (AVR), and `--net-sbs-in-port` takes decoded values (BaseStation), both only from
  programs on the same computer if no address is given
- `--forward-mlat` and `--forward-mlat-sbs` pass on results of MLAT to other programs

**And**

- The same messages take about 5 % less computing time
- Messages from programs that do not tell a strength no longer pull down the strength of an aircraft
- The release also has the plain program for each kind of processor, for systems that are not Debian. `SHA256SUMS` has
  the checksums of all files
- The README tells what readsb can do and Glint cannot yet

## 0.2.1

One fix, for aircraft that jump on the map.

**Upgrade:** run the two commands of the [installation](https://github.com/darshan64-bit/glint#install) again. Your
settings stay as they are, and reception stops for about three seconds.

- Some aircraft do not send their position. An MLAT server works it out from the times at which several receivers heard
  them, and now and then it is wrong. Such an aircraft now only appears on the map when two results in a row agree. Up
  to now one was enough, and at a station this put an aircraft 213 km away from where it was, for a minute and a half
- Speed and altitude from such a result wait for the confirmation too
- Nothing changes for aircraft that send their position themselves

## 0.2.0

Hears more, needs less, and keeps going when something breaks.

**Upgrade:** run the two commands of the [installation](https://github.com/darshan64-bit/glint#install) again. Your
settings stay as they are, and reception stops for about three seconds. The way back is the package of the version
before.

**It hears more**

- ADS-B messages may be 0.3 dB weaker than before, and those that carry their address only in the parity a whole dB.
  Compared with readsb that is 2.9 and 3.0 dB. At a station in a city, Glint read 4,126 messages in ten minutes, and
  readsb 2,386 from the same signals
- It reads weak messages in the pauses between two gusts of noise, and follows the noise along a message
- It repairs up to three doubtful bits, or a single wrong one. A repaired message still cannot bring an aircraft onto
  the map, and one that contradicts what is known of the aircraft is refused. `--fix` takes 0 to 3, and 3 is the default
- DF 18: aircraft and vehicles that a ground station reports are marked the way maps expect it. All kinds are tested

**It needs less**

- A quarter less computing time with 50 aircraft, a third less with 300. Up to about 300 aircraft that is less than
  readsb needs

**It keeps going**

- `--gain auto` no longer interrupts the reception. The search is done after ten seconds, and later Glint
  adapts if the noise changes or aircraft close by are too loud. For this it now starts `rtl_tcp` instead of `rtl_sdr`,
  from the same package and only for this computer
- When the computer is short of memory, the reception does not have to wait for the memory card any more
- The log tells when samples are missing
- `--enable-biastee`: an amplifier at the antenna gets its power again after the stick was unplugged. Before this it
  stayed off until Glint was started again. It now also works with a stick at another computer

**For other programs**

- `stats.json`: `accepted` has a fourth number, for messages with three repaired bits

**How it is tested**

- Six frozen recordings: every new version has to find at least as much in them as the one before
- A benchmark against the last version and readsb before every release, with up to 1,000 aircraft and 12 connected
  programs
- Installing, upgrading and removing on 64-bit ARM, 32-bit ARM and PCs, and beside the real readsb and dump1090-fa

## 0.1.1

- The stick may be unplugged for a moment, and its driver may hang: Glint starts the driver again and stays up
  itself. Other programs stay connected, and no aircraft is forgotten. Before this, all of Glint ended and was
  started again
- A computer that is very busy for some seconds is no reason to give up any more
- `stats.json`: the computing time for the stick was wrong, sometimes even negative, after a change of the gain

## 0.1.0

The first version.

- Reads DF 0, 4, 5, 11, 16, 17, 18, 20 and 21 from an RTL-SDR stick, from `rtl_tcp` on another computer, or from a
  recording
- Beast, AVR and BaseStation over the network, and the files that maps read
- Works with MLAT clients: exact times, and their results on the map
- Packages for the Raspberry Pi (64 and 32 bit) and for PCs
