# Contributing to Glint

Thank you for helping. The most useful thing is to tell how Glint does at your station.

## Reporting a problem or a result

[Open an issue](https://github.com/darshan64-bit/glint/issues). Please tell:

- what you did, what you expected and what happened instead
- your computer, your stick, and the version (`glint --version`)
- what `systemctl status glint` says

Please do not include the place of your antenna. Recordings, and lists of aircraft with their positions, tell it
too.

**Security problems** go through the private form, as described in [SECURITY.md](SECURITY.md).

## Suggesting a change in the code

Please open an issue first if it is more than a small correction. A change can be taken in when:

- **It is your own work.** Never copy code, tables or constants from another decoder: most of them have licences
  that do not fit to the MIT licence of Glint. With your pull request you agree that your change is under the MIT
  licence too.
- **It is measured.** Whoever changes how messages are read shows with `examples/versus.rs` that weak ones do not
  get lost, that nothing is invented, and what it costs. The recordings in `tests/recordings` never change. If your
  change finds more in them, raise the numbers in `tests/regression.rs`, so that nobody can lose it again.
- **It is tested.** `cargo test` and `cargo clippy --all-targets` have to pass.
- **It stays small.** No other libraries, no `unsafe` code, and everything that grows with the traffic has a limit.
