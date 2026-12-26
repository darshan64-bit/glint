# Measurements

What Glint can do, how that was measured, and what the numbers do not show. The comparisons are with readsb 3.16.17
in its usual settings, because it is the decoder that most stations use. All were made with Glint 0.1.0 on a
Raspberry Pi 3A+.

## Ten minutes at one antenna

An RTL-SDR stick at an antenna in a city recorded for ten minutes with `rtl_sdr`, at 43.4 dB, close to the
amplification that the station normally uses. Mobile phone towers stand nearby, so the noise comes in gusts. Ten
aircraft were in the air. Then both programs got the same file. The recording stays private, because it would show
where the antenna stands.

| Messages | Glint | readsb | Both | Only Glint | Only readsb |
|---|---:|---:|---:|---:|---:|
| DF 0 | 284 | 209 | 206 | 78 | 3 |
| DF 4 | 252 | 178 | 173 | 79 | 5 |
| DF 5 | 271 | 201 | 195 | 76 | 6 |
| DF 11 | 1,497 | 1,074 | 996 | 501 | 78 |
| DF 16 | 32 | 32 | 29 | 3 | 3 |
| DF 17 (ADS-B) | 3,014 | 2,198 | 2,163 | 851 | 35 |
| DF 18 | 0 | 12 | 0 | 0 | 12 |
| DF 20 | 927 | 671 | 660 | 267 | 11 |
| DF 21 | 342 | 255 | 253 | 89 | 2 |
| **Together** | **6,619** | **4,830** | **4,675** | **1,944** | **155** |

Weak aircraft gain the most: for the four with the most messages, Glint had 1.2 to 1.5 times as many as readsb, for
the other six 1.9 to 2.7 times as many. What you notice on a map:

| In windows of 10 seconds | Glint | readsb |
|---|---:|---:|
| Aircraft with at least one message | 279 | 238 |
| Aircraft with a new position | 200 | 151 |

### Are the additional messages genuine?

Every one of the 1,944 was compared with what both programs had heard from the same aircraft around that time:
height, speed, squawk, callsign, and position along the track.

* 1,839 fit. Among them is one that a simple comparison takes for wrong, a speed: the aircraft was in a turn, and
  the value lies exactly between the one before and the one after.
* 105 contain nothing that could be compared.
* **None is wrong**, and all belong to the ten aircraft that both programs know.

Would the comparison notice wrong ones? We damaged 1,500 messages on purpose, in six random bits each. 566 of them
contained something to compare, and 524 of these were found.

### What does Glint miss?

155 messages come from readsb only:

* 21 name an aircraft that nobody heard a second time in the ten minutes, neither readsb nor Glint. Such aircraft
  do not exist: they are damaged messages or noise. Glint shows none of them.
* 70 are answers to a radar (DF 11). Both programs heard them, but do not agree on which radar had asked. The
  aircraft is the same.
* **64 are genuine, and Glint missed them.**

### Computing time

For one minute of this recording, median of three runs:

| | Glint | readsb |
|---|---:|---:|
| Computing time | 4.4 s (7 % of one core) | 5.8 s (10 %) |
| Messages | 618 | 376 |

## In daily use

The same station, with its feeders, maps and MLAT clients, and with the stick at 49.6 dB. One program after the
other, because only one can use the stick:

| | Glint | readsb |
|---|---:|---:|
| Computing time at night, share of one core | 11.9 % (20 minutes) | 11.3 to 12.6 % |
| The same in the morning, with up to nine aircraft and stronger noise | 11 to 16 % | not measured |
| Memory | 1.0 MB, and 3.6 MB for `rtl_sdr` | 7.1 MB, and 0.5 MB swapped out |

Glint gets its samples from the program `rtl_sdr`, which takes about 3 of the 11.9 %. During the 20 minutes no
samples were lost, except while Glint was looking for the best amplification: 1.5 seconds for each of five steps.

The MLAT clients of ADSBexchange and RadarBox synchronise with Glint's times as they do with readsb's:
ADSBexchange's client reported 3 peers, 0.1 % outliers and no penalty for bad synchronisation. At this time of
night only two to four aircraft were in range.

## Do both say the same?

Glint sent its messages to a second readsb over port 30005 for ten minutes. Both calculated what the messages mean,
and wrote it down.

* **BaseStation (port 30003):** 5,812 lines came from both. Every value in them was the same.
* **`aircraft.json`:** 3,558 comparisons of an aircraft at the same second. All positions were at the same place,
  up to the distance an aircraft flies between two messages. The other fields have the same values too, but not
  always at the same moment, because the rules are different:
  * Glint shows a position only when it is proven. That takes a second or two longer after an aircraft appears.
  * Glint takes the newest height, from whatever message it comes.
  * Glint shows a squawk after the first message. Only a change and the emergency codes need a second one.

## Artificial signals

With a real antenna nobody knows what was sent. So the example `versus` creates signals, gives the same samples to
both programs, and counts. Such signals are always a little too kind: the pulses are clean, and there are no
replies of Mode A and C among them.

### Weak signals

![Share of DF 17 messages received at different strengths. Glint reaches 50 % at 7.8 dB, readsb at 10.4 dB.](weak-signals.svg)

Percent of the messages that arrive, out of 2,000 per line. The strength is that of the pulses above the noise in
the full 2.4 MHz. "Parity" means DF 0, 4, 5, 16, 20 and 21, which carry the address of the aircraft only in their
parity.

| Strength | Glint DF 17 | DF 11 | Parity | readsb DF 17 | DF 11 | Parity |
|---:|---:|---:|---:|---:|---:|---:|
| 7 dB | 23.0 | 19.0 | 7.9 | 0.2 | 1.0 | 0.4 |
| 8 dB | 58.5 | 40.0 | 22.1 | 1.0 | 3.5 | 1.2 |
| 9 dB | 85.3 | 52.5 | 42.0 | 11.0 | 12.0 | 7.6 |
| 10 dB | 97.5 | 79.5 | 70.2 | 38.4 | 35.0 | 22.2 |
| 11 dB | 99.6 | 96.5 | 86.2 | 71.1 | 58.0 | 44.5 |
| 12 dB | 99.8 | 99.0 | 95.9 | 89.9 | 82.5 | 73.4 |
| 14 dB | 100 | 100 | 99.6 | 99.7 | 99.0 | 94.2 |
| 16 dB | 100 | 100 | 100 | 100 | 99.5 | 99.1 |

`cargo run --release --example versus -- levels=7,8,9,10,11,12,14,16 frames=2000`

A part of the difference for DF 17 comes from repairing two wrong bits where readsb repairs one. With one bit for
both (`fix=1`), 1.9 dB remain of the 2.6 dB. With its most sensitive settings
(`options=--preamble-threshold=40,--aggressive`) readsb comes 0.5 dB closer, but invents 13 messages where it
otherwise invents none.

One of Glint's messages was never sent: a damaged DF 0 whose parity happened to lead to an aircraft in the air.
This can happen with every decoder, because these formats have no other protection.

### Dense traffic

Messages at random moments, so that many overlap. Their strengths lie anywhere from 8 to 33 dB.

| Messages per second | Glint DF 17 | DF 11 | Parity | readsb DF 17 | DF 11 | Parity |
|---:|---:|---:|---:|---:|---:|---:|
| 300 | 93.9 | 92.3 | 91.7 | 86.5 | 85.3 | 84.3 |
| 1,000 | 86.2 | 87.7 | 85.6 | 78.8 | 81.2 | 78.1 |
| 3,000 | 67.4 | 69.7 | 66.6 | 59.8 | 64.3 | 60.3 |

`cargo run --release --example versus -- levels=8 busy=1000 frames=6000`

### Computing time under a busy sky

Artificial aircraft, each of which sends about nine messages per second. Share of one core of a Raspberry Pi 3A+,
without the stick:

| Aircraft | Messages per second | Glint | readsb |
|---:|---:|---:|---:|
| 50 | 460 | 7.6 % | 10.8 % |
| 300 | 2,760 | 24 % | 15 % |

So Glint needs less when little is going on, and more under a very busy sky. In both cases it read more messages
than readsb (1 % and 3 % more; these signals were strong).

### Noise in gusts

As near a mobile phone tower: half of the time the noise is stronger, for 70 to 500 µs each. The strength of the
messages is counted above the quiet noise.

| Gusts | Strength | Glint DF 17 | DF 11 | Parity | readsb DF 17 | DF 11 | Parity |
|---:|---:|---:|---:|---:|---:|---:|---:|
| 6 dB | 10 dB | 34.4 | 32.5 | 24.1 | 10.7 | 12.5 | 8.6 |
| 6 dB | 14 dB | 80.9 | 64.5 | 59.2 | 43.4 | 48.5 | 39.8 |
| 6 dB | 18 dB | 100 | 99.0 | 98.1 | 97.1 | 93.5 | 85.4 |
| 6 dB | 22 dB | 100 | 100 | 100 | 100 | 99.5 | 99.8 |
| 10 dB | 10 dB | 31.3 | 30.5 | 23.1 | 10.4 | 12.5 | 8.6 |
| 10 dB | 14 dB | 37.3 | 41.5 | 38.0 | 34.0 | 40.0 | 35.4 |
| 10 dB | 18 dB | 71.9 | 66.0 | 53.8 | 43.5 | 50.5 | 40.2 |
| 10 dB | 22 dB | 99.8 | 98.5 | 97.8 | 95.4 | 89.5 | 85.8 |

`cargo run --release --example versus -- levels=10,14,18,22 frames=2000 gusts=6`, and `gusts=10`

## What this does not show

* It is one antenna, one stick and one city, at night. With another antenna, a filter, an amplifier or hundreds of
  aircraft the result may be different.
* 3.6 of the 600 seconds are missing in the recording, for both programs alike, because the memory card could not
  keep up.
* The checks above find wrong contents. They do not find a genuine message with a time that is off. That is what
  the MLAT clients are for.
* `--enable-biastee`, sticks with other tuners than the R820T, and other stations than this one have not been
  tried.

## Your own antenna

With readsb installed, one line compares both on your own recording. It may have any length, and nothing leaves
your computer:

```
rtl_sdr -f 1090000000 -s 2400000 -n 144000000 recording.iq
cargo run --release --example versus -- file=recording.iq
```

The first line records one minute, 288 MB. The stick must be free for it, so stop your decoder while you do it.
