# Measurements

What Glint can do, how that was measured, and what the numbers do not show. The comparisons are with readsb 3.16.17
in its usual settings, because it is the decoder that most stations use. They were made with Glint 0.2.0 on a
Raspberry Pi 3A+, if nothing else is mentioned.

## The same samples for both

An RTL-SDR stick at an antenna in a city. Mobile phone towers stand nearby, so the noise comes in gusts. About a
dozen aircraft were in the air. Both programs got the same samples:

* **In the evening**, for ten minutes, directly from the stick, at 42.1 dB.
* **In the morning**, from a recording of 4 minutes and 21 seconds, at 44.5 dB. There was less noise.

| Messages | Evening: Glint | readsb | Morning: Glint | readsb |
|---|---:|---:|---:|---:|
| DF 0 | 154 | 84 | 321 | 213 |
| DF 4 | 129 | 66 | 129 | 67 |
| DF 5 | 182 | 95 | 196 | 122 |
| DF 11 | 941 | 529 | 956 | 599 |
| DF 16 | 14 | 10 | 49 | 32 |
| DF 17 (ADS-B) | 1,919 | 1,163 | 1,857 | 1,229 |
| DF 18 | 0 | 17 | 0 | 3 |
| DF 20 | 607 | 317 | 648 | 369 |
| DF 21 | 180 | 105 | 173 | 95 |
| **Together** | **4,126** | **2,386** | **4,329** | **2,729** |
| Both have it | 2,318 | | 2,653 | |
| Only one has it | 1,808 | 68 | 1,676 | 76 |

Weak aircraft gain the most: from the two that were heard best in the evening, Glint got 1.3 and 2.1 times as many
messages as readsb, from the next ones about 2 to 5 times as many. What you notice on a map:

| In windows of 10 seconds | Evening: Glint | readsb | Morning: Glint | readsb |
|---|---:|---:|---:|---:|
| Aircraft with at least one message | 200 | 140 | 185 | 135 |
| Aircraft with a new position | 106 | 55 | 103 | 74 |

The samples stay private, because they would show where the antenna stands.

### Are the additional messages genuine?

Every one of the 3,484 was compared with what both programs had heard from the same aircraft around that time:
height, speed, squawk, callsign, and position along the track.

* 3,171 fit.
* 313 contain nothing that could be compared.
* **None contradicts** what is known.

Would the comparison notice wrong ones? For each of the two we damaged 1,500 messages on purpose, in six random bits
each. 1,218 of them contained something to compare, and 1,118 of these were found.

### What does Glint miss?

144 messages come from readsb only:

* 35 name an aircraft that nobody heard a second time, neither readsb nor Glint, so they are probably noise. Among
  them are all 20 of DF 18. (Glint reported one such address, too.)
* 72 are answers to a radar (DF 11). Both programs heard them, but do not agree on which radar had asked. The aircraft
  is the same.
* 5 contradict what is known of the aircraft.
* **About 30 are genuine, and Glint missed them.**

### Computing time

The decoding alone, without the driver of the stick:

| | Glint | readsb |
|---|---:|---:|
| Evening, 10 minutes | 56 s (9.4 % of one core) | 72 s (12.0 %) |
| Morning, 4.3 minutes | 24 s (9.1 %) | 31 s (11.8 %) |

## In daily use

The same station, with its feeders, maps and MLAT clients:

| | Glint | readsb |
|---|---:|---:|
| Memory | 1.1 MB, and 4.4 MB for `rtl_tcp` | 7.1 MB, and 0.5 MB swapped out |
| Computing time in the evening, share of one core | 14 %, of which 6 % to get the samples from the stick | not measured |

At night, version 0.1.0 needed 12 %, and readsb between 11 and 13 %, both with the stick.

**The amplification** is found within ten seconds after the start, and later Glint changes it if the noise or the
aircraft make it necessary. The reception goes on meanwhile. In four hours there was one such change, by one step,
because an aircraft nearby was too loud. No sample was lost.

**The MLAT clients** of ADSBexchange and RadarBox synchronise with Glint's times as they do with readsb's:
ADSBexchange's client reported 0.1 to 0.2 % outliers and no penalty for bad synchronisation. At most three other
stations were in reach.

### When something breaks

We broke the station on purpose, one thing after the other:

| What happened | The radio works again after |
|---|---:|
| The driver was killed | 3 s |
| The stick was switched off for 4 seconds | 9 s |
| The driver hung | 13 s. Glint waits 10 s before it believes that |
| Glint itself was killed | 13 s. The system waits 10 s before it starts it again |

In the first three cases maps and feeders stayed connected, and no aircraft was forgotten. The clock in the messages
goes on over the gap, right to a few hundredths of a second. For MLAT that is a jump, so the servers have to compare
the clocks anew, as after every restart. The clients did so without any help.

**When the computer is short of memory,** Linux throws out parts of programs and reads them from the card again. On
this station, with much else going on, that cost 19 seconds of samples in one afternoon. Since then the thread that
takes the samples does nothing else, so that all of it is always in use and stays in memory. Before, it had to wait
for something from the card 33 times in 20 seconds, and afterwards not once in 45 seconds. Glint now also writes into
its log when samples are missing.

## Do both say the same?

Glint 0.1.0 sent its messages to a second readsb over port 30005 for ten minutes. Both calculated what the messages
mean, and wrote it down.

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
replies of Mode A and C among them. (The recordings in `tests/recordings` do contain such replies.)

### Weak signals

![Share of DF 17 messages received at different strengths. Glint reaches 50 % at 7.5 dB, readsb at 10.4 dB.](weak-signals.svg)

Percent of the messages that arrive, out of 2,000 per line. The strength is that of the pulses above the noise in
the full 2.4 MHz. "Parity" means DF 0, 4, 5, 16, 20 and 21, which carry the address of the aircraft only in their
parity.

| Strength | Glint DF 17 | DF 11 | Parity | readsb DF 17 | DF 11 | Parity |
|---:|---:|---:|---:|---:|---:|---:|
| 6 dB | 7.1 | 4.5 | 6.8 | 0.0 | 0.0 | 0.0 |
| 7 dB | 30.8 | 18.5 | 21.2 | 0.2 | 1.0 | 0.4 |
| 8 dB | 71.0 | 39.5 | 44.4 | 1.0 | 3.5 | 1.2 |
| 9 dB | 91.9 | 51.5 | 71.0 | 11.0 | 12.0 | 7.6 |
| 10 dB | 98.8 | 79.5 | 89.2 | 38.4 | 35.0 | 22.2 |
| 11 dB | 100 | 96.0 | 97.0 | 71.1 | 58.0 | 44.5 |
| 12 dB | 99.8 | 99.0 | 99.5 | 89.9 | 82.5 | 73.4 |
| 14 dB | 100 | 100 | 100 | 99.7 | 99.0 | 94.2 |
| 16 dB | 100 | 100 | 100 | 100 | 99.5 | 99.1 |

`cargo run --release --example versus -- levels=6,7,8,9,10,11,12,14,16 frames=2000`

A part of the difference for DF 17 comes from repairing up to three wrong bits where readsb repairs one. With one bit
for both (`fix=1`), 1.9 dB remain of the 2.9 dB. With its most sensitive settings
(`options=--preamble-threshold=40,--aggressive`) readsb comes 0.5 dB closer, but invents 13 messages where it
otherwise invents none.

Glint invented none. But this can happen with every decoder: DF 0, 4, 5, 16, 20 and 21 have no protection other than
that the address in their parity must belong to an aircraft that is in the air.

### Noise alone

Five minutes of noise, with 200 clear messages in between: Glint found all 200 and nothing else. readsb also found all
200, and 12 messages that nobody had sent.

`cargo run --release --example versus -- levels=20 frames=200 silence=300`

### Very strong signals

An aircraft close by can be too loud for the 8 bits of the stick. Its pulses are cut off then, and all look the same.

| Strength | Glint DF 17 | DF 11 | Parity | readsb DF 17 | DF 11 | Parity |
|---:|---:|---:|---:|---:|---:|---:|
| 30 dB | 100 | 100 | 100 | 100 | 100 | 100 |
| 34 dB | 100 | 92.5 | 98.6 | 99.3 | 99.5 | 99.0 |
| 38 dB | 94.4 | 72.0 | 76.2 | 30.0 | 30.0 | 25.2 |
| 42 dB | 59.4 | 44.5 | 40.5 | 0.0 | 0.5 | 0.0 |

`cargo run --release --example versus -- levels=30,34,38,42 frames=2000`

### Dense traffic

Messages at random moments, so that many overlap. Their strengths lie anywhere from 8 to 33 dB.

| Messages per second | Glint DF 17 | DF 11 | Parity | readsb DF 17 | DF 11 | Parity |
|---:|---:|---:|---:|---:|---:|---:|
| 300 | 95.0 | 92.3 | 93.1 | 86.5 | 85.3 | 84.3 |
| 1,000 | 87.8 | 89.0 | 87.3 | 78.8 | 81.2 | 78.1 |
| 3,000 | 70.6 | 71.0 | 69.2 | 59.8 | 64.3 | 60.3 |

`cargo run --release --example versus -- levels=8 busy=1000 frames=6000`

### A busy sky

Artificial aircraft, each of which sends about nine messages per second, for 12 seconds. Messages found, and share of
one core of a Raspberry Pi 3A+, without the stick:

| Aircraft | Glint 0.2.0 | | Glint 0.1.1 | | readsb | |
|---:|---:|---:|---:|---:|---:|---:|
| 50 | 4,081 | 7 % | 4,056 | 9 % | 4,010 | 12 % |
| 100 | 7,932 | 10 % | 7,825 | 12 % | 7,692 | 13 % |
| 300 | 20,677 | 16 % | 19,957 | 24 % | 19,363 | 16 % |
| 600 | 33,488 | 27 % | 31,567 | 38 % | 29,747 | 19 % |
| 1,000 | 42,219 | 41 % | 38,446 | 54 % | 34,859 | 22 % |

So up to about 300 aircraft Glint needs less computing time than readsb, and above that more. It found more messages
every time.

**With many programs at once:** 1,000 aircraft in real time for 30 seconds, and 12 programs connected. Each of them got
all 106,537 messages. The file for maps was never older than 1.5 seconds, and Glint needed at most 5.9 MB of memory.
This was measured on a server with an ARM processor at GitHub, not on a Raspberry Pi.

### Noise in gusts

As near a mobile phone tower: half of the time the noise is stronger, for 70 to 500 µs each. The strength of the
messages is counted above the quiet noise.

| Gusts | Strength | Glint DF 17 | DF 11 | Parity | readsb DF 17 | DF 11 | Parity |
|---:|---:|---:|---:|---:|---:|---:|---:|
| 6 dB | 10 dB | 36.3 | 32.5 | 36.4 | 10.7 | 12.5 | 8.6 |
| 6 dB | 14 dB | 85.3 | 65.0 | 72.0 | 43.4 | 48.5 | 39.8 |
| 6 dB | 18 dB | 100 | 99.5 | 99.5 | 97.1 | 93.5 | 85.4 |
| 6 dB | 22 dB | 100 | 100 | 100 | 100 | 99.5 | 99.8 |
| 10 dB | 10 dB | 32.1 | 30.5 | 34.0 | 10.4 | 12.5 | 8.6 |
| 10 dB | 14 dB | 39.4 | 42.0 | 39.6 | 34.0 | 40.0 | 35.4 |
| 10 dB | 18 dB | 84.1 | 73.0 | 70.2 | 43.5 | 50.5 | 40.2 |
| 10 dB | 22 dB | 99.9 | 98.5 | 99.8 | 95.4 | 89.5 | 85.8 |

`cargo run --release --example versus -- levels=10,14,18,22 frames=2000 gusts=6`, and `gusts=10`

## The frozen recordings

`tests/recordings` contains six short artificial recordings that never change. Every version of Glint has to find at
least as many messages in them as the one before, and nothing that was not sent.

| Recording | Sent | Glint | readsb |
|---|---:|---:|---:|
| `formats`: every format once with every kind of content | 403 | 363 | 333 |
| `weak`: at the edge of the noise | 576 | 424 | 181 |
| `gusts`: noise that comes and goes | 576 | 379 | 268 |
| `crowd`: messages on top of each other | 336 | 193 | 159 |
| `damaged`: strong, but with one to six wrong bits | 516 | 56 | 68 |
| `nothing`: 36 messages, and much that only looks like some | 36 | 36 | 36 |

23 of the messages in `formats` are of formats that Glint does not know, and it must say nothing about them. In
`damaged` readsb finds more: Glint does not repair two bits that are clearly wrong, only a single one, because that is
how messages get invented. In all six, Glint reported nothing that was not sent, and readsb three such messages.

## DF 18

Ground stations and other senders that are no aircraft use DF 18. What kind of sender it is stands in its control
field. Glint understands 0, 1, 2, 5 and 6, and marks such aircraft in `aircraft.json` as the maps expect it. It
recognises 3, 4 and 7 and passes them on, but reads nothing from them: 3 has a format of its own, for which there is
nothing to test it with, 4 is not about a single aircraft, and 7 is not in use.

`tests/format18.rs` tests every control field with every kind of content, and five published messages of real ground
stations. The antenna above has not received a genuine one yet: in half an hour readsb reported 35, and every single
one named another address that was never heard again, as noise does. Glint reported none.

## For every new version

A [benchmark](../.github/workflows/benchmark.yml) runs at GitHub before a release. It compares the new version with
the last one and with readsb, on artificial signals, with up to 1,000 aircraft and with 12 connected programs. It fails
if the new version finds fewer messages, invents some, or needs too much memory.

## What this does not show

* It is one antenna, one stick and one city. With another antenna, a filter, an amplifier or hundreds of aircraft the
  result may be different.
* The checks above find wrong contents. They do not find a genuine message with a time that is off. That is what
  the MLAT clients are for.
* `--enable-biastee` with a real amplifier, sticks with other tuners than the R820T, and other radios have not been
  tried.

## Your own antenna

With readsb installed, one line compares both on your own recording. It may have any length, and nothing leaves
your computer:

```
rtl_sdr -f 1090000000 -s 2400000 -n 144000000 recording.iq
cargo run --release --example versus -- file=recording.iq
```

The first line records one minute, 288 MB. The stick must be free for it, so stop your decoder while you do it.
