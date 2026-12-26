# How Glint works

## The ideas

1. **What was heard and what follows from it are two things.** A message, with its time, its strength and the way
   it was read, is never changed by what Glint concludes from it. So a wrong conclusion can be taken back.
2. **Every doubt has a name.** A message says why it can be believed, an address how well it is known, and a
   position whether another one speaks against it. Glint counts what it holds back, in `stats.json` and with
   `--stats`.
3. **Memory has limits.** Everything that grows with the traffic has an upper limit, and so has every queue. The
   way of the samples needs no new memory while it runs.
4. **Few threads.** One does nearly everything. A receiver serves a handful of programs, not thousands.
5. **No other libraries.** There is less to go wrong, less to update, and everything can be read in this
   repository.

## From the antenna to the map

```
 stick ─▶ rtl_sdr ─pipe─▶ radio thread ─blocks─▶ main thread
                          receiver.rs            dsp.rs       find and read messages
                          counts samples,        crc.rs       parity
                          watches the clock      aircraft.rs  whom is it from, can it be believed?
                                                 identity.rs    known addresses
                                                 modes.rs       what does it say?
                                                 cpr.rs, position.rs   where is that?
                                                 json.rs, stats.rs     files for maps, once a second
                                                 output.rs, net.rs     feeders, MLAT and other programs
```

`config.rs` reads the options, `main.rs` connects everything, `magnetic.rs` turns magnetic into true headings, and
`synth.rs` creates signals for tests.

The radio thread also looks after the driver. If `rtl_sdr` ends, because the stick was unplugged for a moment, or
if it sends nothing for ten seconds, it is started again, up to a minute long. The main thread goes on meanwhile:
the other programs stay connected, and the aircraft stay known. The time that has passed is counted as lost
samples, so that the clock is right again with the first new sample.

## Reading a message (`dsp.rs`)

A message is a row of pulses, half a microsecond long each: four for the start, then one for each of 56 or 112
bits, in the first half of the bit for a 1 and in the second half for a 0. The stick takes 2.4 samples in a
microsecond, so that no pulse falls on whole samples. Glint therefore counts in ticks of 1/12 microsecond, in which
everything is a whole number: 5 for a sample, 6 for a pulse, 12 for a bit.

1. **Strength.** I and Q become the length of the vector.
2. **Noise.** Mobile phone towers and other transmitters make noise in gusts. So the noise is not the mean of
   everything, but of the quietest eighth of short pieces.
3. **First look.** Where do four pulses stand out, from the noise, from the pauses between them, and from what was
   before? This is calculated for every sample, with whole numbers of 8 bits, 16 places at a time. It leaves about
   one of 100 samples.
4. **Second look.** Pulses of a real message follow a strict pattern. For eight possible starting times, in steps
   of a tick, Glint measures how much of the received energy the pattern of the first 40 bits explains. It needs no
   limit for the strength, so weak messages have the same chance. About one of 100 places passes.
5. **Reading.** Where one pulse ends and the next one begins, they share a sample. So the bits are not read one by
   one: Glint looks for the row of bits that explains all samples best.
6. **Parity.** If it is right, the message is finished. If not, Glint follows the phase of the carrier, which tells
   pulses from noise better than their strength alone, and reads again.
7. **Repair.** Still wrong? Then Glint turns over one or two bits, the most doubtful ones first. It does so only if
   the result is much more likely than chance.

Times come from the number of the sample, never from the clock of the computer. MLAT needs that: it compares when a
message arrived at several receivers, to fractions of a microsecond. If samples get lost, Glint notices from the
clock, and moves the count on.

## Believing a message (`identity.rs`, `aircraft.rs`)

Only the formats DF 11 and DF 17 carry their address in the open and 24 bits of parity on top. Most others carry
the address in the parity itself, so that every damaged message and every piece of noise leads to *some* address.

* **Verified:** the address arrived in a DF 11 or DF 17 without a single wrong bit.
* **Provisional:** it arrived in another way, for example repaired. Such messages are counted and held back,
  however many there are. If a clean one comes, the aircraft appears.
* Replies with the address in the parity are only believed from verified aircraft.

Airlines get their addresses in a row. So a message with two damaged bits can look as if it came from the
neighbour. If both are on the air, Glint compares what the message says with what it knows of either.

## Believing a position (`cpr.rs`, `position.rs`)

A position message fits many places on Earth. An even and an odd one together, not more than 10 seconds apart, name
a single one (on the ground 25 to 50 seconds). Later messages only need the last place. Every place has to pass two
tests: could this antenna hear the aircraft there, and could it have flown there? If not, the last place stays, and
the new one becomes a rival. When three messages agree with the rival, it takes over.

## Outputs (`json.rs`, `output.rs`, `net.rs`)

Files are written completely under another name and then renamed, so that no program ever reads half a file. Every
client has a queue of its own. If a program does not read what it gets, Glint disconnects it, instead of filling
the memory.

Results of MLAT come back in the Beast format with a special mark in place of the time. Glint shows them if it
knows no better place, and never passes them on as its own reception.

## Limits

| | At most |
|---|---:|
| Waiting samples | 48 blocks of 128 kB, 1.3 s |
| Aircraft | 4,096 |
| Known addresses | 8,192 |
| Clients | 64, each with 256 kB waiting |

An aircraft is forgotten five minutes after its last message.

## Tests

`cargo test` runs about 120 tests in half a minute. Among them: published messages for the formats; every possible
error of one, two and three bits; messages at every position between two samples, with a carrier off frequency,
overdriven, in gusts of noise and at the edge of the noise; pure noise, in which nothing may be found; positions
around the poles and the date line; and a whole station, with an artificial radio on one side and clients on the
other.

On GitHub the tests run on 64-bit ARM, 32-bit ARM and a PC. There the package is also installed, updated and
removed on a whole computer, and once in a while Glint is connected to the current versions of tar1090, graphs1090,
ultrafeeder and My Sky. No recording from a real antenna is part of this repository, because it would show where
the antenna stands.
