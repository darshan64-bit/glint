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
 stick ─▶  driver  ─────▶ radio thread ─blocks─▶ main thread
                          receiver.rs            dsp.rs       find and read messages
                          counts samples,        crc.rs       parity
                          watches the clock      aircraft.rs  whom is it from, can it be believed?
                                                 identity.rs    known addresses
                                                 modes.rs       what does it say?
                                                 cpr.rs, position.rs   where is that?
                                                 json.rs, stats.rs     files for maps, once a second
                                                 outline.rs            how far the antenna hears
                                                 output.rs, net.rs     feeders, MLAT and other programs
                                                 web.rs                answers over HTTP
                                                 table.rs              the table in the terminal
```

`config.rs` reads the options, `main.rs` connects everything, `magnetic.rs` turns magnetic into true headings, and
`synth.rs` creates signals for tests.

**The driver** is one of the programs of the package `rtl-sdr`. With a fixed amplification it is `rtl_sdr`,
which only sends samples. If Glint looks for the best one, it is `rtl_tcp`, because this one also takes orders while it
sends. It listens at an address that only programs on this computer can reach.

The radio thread also looks after the driver. If it ends, because the stick was unplugged for a moment, or if it
sends nothing for ten seconds, it is started again, up to a minute long. The main thread goes on meanwhile: the other
programs stay connected, and the aircraft stay known. The time that has passed is counted as lost samples, so that the
clock is right again with the first new sample.

This also helps after the start of a Raspberry Pi. It has no clock that goes on without power, so its time jumps as
soon as it hears from the internet, and `rtl_tcp` ends if that is more than five seconds. Three seconds later it is
back.

The radio thread must never be late, so it does nothing else. This is about more than computing time: when memory is
short, Linux throws out the parts of a program that were not used for some seconds, and has to read them from the card
again. What is always in use stays.

**The amplification.** Too little, and the 8 bits of the stick drown weak signals in their own noise. Too much, and
aircraft close by are cut off. Once a second Glint knows how strong the noise was in its quiet moments, and how many
messages were too loud. In the first ten seconds it uses that for quick steps, and later for one step in five minutes
at most: down if more than a tenth of the messages is cut off or the noise takes too much room, up if the noise is
much too weak and next to nothing is cut off.

## Reading a message (`dsp.rs`)

A message is a row of pulses, half a microsecond long each: four for the start, then one for each of 56 or 112
bits, in the first half of the bit for a 1 and in the second half for a 0. The stick takes 2.4 samples in a
microsecond, so that no pulse falls on whole samples. Glint therefore counts in ticks of 1/12 microsecond, in which
everything is a whole number: 5 for a sample, 6 for a pulse, 12 for a bit.

1. **Strength.** I and Q become the length of the vector.
2. **Noise.** Mobile phone towers and other transmitters make noise in gusts. So the noise is not the mean of
   everything, but that of the quietest short pieces in the last second. In the pauses between two gusts, weak messages
   have the same chance as without them.
3. **First look.** Where do four pulses stand out, from the noise, from the pauses between them, and from what was
   before? This is calculated for every sample, with whole numbers of 8 bits, 16 places at a time. It leaves about
   one of 100 samples.
4. **Second look.** Pulses of a real message follow a strict pattern. For eight possible starting times, in steps
   of a tick, Glint measures how much of the received energy the pattern of the first 40 bits explains. It needs no
   limit for the strength, so weak messages have the same chance. And the pulses at the start must be about as strong as
   those of the bits: many wrong starts lie shortly before a real message. About one of 100 places passes.
5. **Reading.** Where one pulse ends and the next one begins, they share a sample. So the bits are not read one by
   one: Glint looks for the row of bits that explains all samples best.
6. **Parity.** If it is right, the message is finished. If not, Glint reads again, with more knowledge: how the noise
   changes along the message, and the phase of the carrier, which tells pulses from noise better than their strength
   alone.
7. **Repair.** Still wrong? Then Glint turns over up to three bits, the most doubtful ones first, or a single one
   however clear it is. The number of attempts is limited, so that noise nearly never becomes a message: at most 448 of
   the 16.8 million values of the parity count as repairable. In the formats that carry the address in the parity, only
   doubtful bits are repaired, and only if the result is an aircraft that is in the air and does not contradict what is
   known of it.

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
* DF 18 comes from ground stations and other senders that are no aircraft. Its control field tells what they are, and
  whether the address is one of ICAO. Those that are not get an entry of their own, so that they cannot be mixed up with
  an aircraft that happens to have the same number.

Airlines get their addresses in a row. So a message with two damaged bits can look as if it came from the
neighbour. If both are on the air, Glint compares what the message says with what it knows of either.

## Believing a position (`cpr.rs`, `position.rs`)

A position message fits many places on Earth. An even and an odd one together, not more than 10 seconds apart, name
a single one (on the ground 25 to 50 seconds). Later messages only need the last place. Every place has to pass two
tests: could this antenna hear the aircraft there, and could it have flown there? If not, the last place stays, and
the new one becomes a rival. When three messages agree with the rival, it takes over.

Some aircraft do not tell their place. An MLAT server works it out from the times at which several receivers heard
them. Such a result can be wrong by hundreds of kilometres, and nothing in it shows that. So Glint waits for the next
one, at least half a second later: only if both agree, the aircraft appears on the map, and only then its speed from
the same calculation counts. After a minute without a result it takes two again.

**Decoded values of other programs** (BaseStation) say nothing about how sure they are. They only count as long as
nothing better is known, prove no address, and their places wait for a second one, like the results of MLAT.

## Outputs (`json.rs`, `output.rs`, `net.rs`, `web.rs`)

Files are written completely under another name and then renamed, so that no program ever reads half a file. Every
client has a queue of its own. If a program does not read what it gets, Glint disconnects it, instead of filling
the memory.

Programs that take messages, programs that send some and programs that ask over HTTP have places of their own, so that
none can keep the others out, and servers that Glint connects to always have one. A computer can disappear without a word. Glint notices that
where it sends something. Where it only listens, silence proves nothing: at night, MLAT has no results for hours. So
Glint leaves such a connection alone, and only if all places are taken, the one that was silent for the longest time, at
least ten minutes, makes room for a new one.

Results of MLAT come back in the Beast format with a special mark in place of the time. Glint shows them if it
knows no better place, and never passes them on as its own reception. With `--forward-mlat` they go out with the same
mark, but never to servers that collect messages from many stations and have them already.

An answer over HTTP is made when somebody asks, and the connection ends with it. Who takes longer than ten seconds
without any progress is disconnected.

The outline of the range has one place for each degree and each hour, so that old hours can be forgotten. Only what
the own antenna has heard counts, and no results of MLAT. It is kept in memory, and begins anew with Glint.

## Limits

| | At most |
|---|---:|
| Waiting samples | 48 blocks of 128 kB, 1.3 s |
| Aircraft | 4,096 |
| Known addresses | 8,192 |
| Programs that take messages | 64, each with 256 kB waiting |
| Programs that send messages | 32 |
| Programs that ask over HTTP | 16, each for 10 seconds |
| Hours in the outline | 168, each with 6 kB |

An aircraft is forgotten five minutes after its last message.

## Tests

`cargo test` runs about 170 tests in a minute. Among them: published messages for the formats; every possible
error of one, two and three bits; messages at every position between two samples, with a carrier off frequency,
overdriven, in gusts of noise and at the edge of the noise; pure noise, in which nothing may be found; positions
around the poles and the date line; and a whole station, with an artificial radio on one side and clients on the
other. The radio also crashes, hangs and comes back.

**Six frozen recordings** in `tests/recordings` keep Glint from getting worse without anybody noticing. For each it is
known what was sent, and how many messages of every format were found so far. A change that finds fewer fails, and so
does one that reports a message nobody has sent, an aircraft that does not exist or a wrong position. If a change finds
more, the numbers in `tests/regression.rs` go up.

On GitHub the tests run on 64-bit ARM, 32-bit ARM and a PC. There the package is also installed, updated and
removed on a whole computer. Before a release, a benchmark compares the new version with the last one and with readsb,
and once in a while Glint is connected to the current versions of tar1090, graphs1090, ultrafeeder and My Sky. No
recording from a real antenna is part of this repository, because it would show where the antenna stands.
