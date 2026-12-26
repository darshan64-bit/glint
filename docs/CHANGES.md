# Changes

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
