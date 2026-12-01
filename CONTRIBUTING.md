# Contributing

Patches, bug reports and hardware reports are all welcome.

## Ground rules for the code

- **Zero dependencies, one file.** This program runs as root and writes to
  `/dev/mem`. Anyone should be able to audit all of it in one sitting, so it
  stays `std`-only with the two `mmap`/`munmap` externs, and it stays
  `src/main.rs`. A patch that adds a crate needs to make a strong case.
- **It must still compile with bare `rustc`**, not just Cargo:
  `rustc -O -C target-feature=+crt-static --edition 2024 -o dimmhunt src/main.rs`
- `cargo fmt` and `cargo clippy --all-targets -- -D warnings` must be clean, on
  stable **and** on the declared MSRV — clippy's lints differ between them, and
  CI checks both.
- Both of these must pass before you open a PR; CI runs them and more:
  ```sh
  cargo build --release
  ./target/release/dimmhunt --self-test --movinv --threads 4
  ./target/release/dimmhunt --self-test --len 64M --movinv --threads 4 --inject-faults 91
  ```
  The second one is the one that matters: it synthesizes a fault with a known
  shape and fails unless dimmhunt finds it *and* attributes it to the right
  bit, lane and channel.

## If you touch the inner loops

Sweep bandwidth is not a nice-to-have in this program — it is the mechanism.
Marginal cells fail because a cached, multi-threaded sweep is fast enough to
heat them, so a change that costs 5% of bandwidth costs sensitivity. Anything
added inside `test_solid`, `test_walk` or `test_movinv` needs a before-and-after
measurement, interleaved on the same machine:

```sh
for r in 1 2 3 4; do
  ./old --self-test --len 256M --movinv --threads 6 --passes 2 --quiet 2>&1 | grep aggregate
  ./new --self-test --len 256M --movinv --threads 6 --passes 2 --quiet 2>&1 | grep aggregate
done
```

This is not hypothetical: the first cut of the progress counter checked itself
once per word and cost about 6%. Publishing progress between blocks instead put
it back to parity.

## Reporting a fault dimmhunt got wrong

This is the most useful kind of issue. Please include:

- The full `dimmhunt summary` block, and the exact command line.
- CPU model, board model, and how many modules in which slots.
- `sudo dmidecode -t memory | grep -E 'Locator|Serial|Size'`
- `grep -E 'Unusable|System RAM' /proc/iomem`
- For Intel client platforms: `sudo setpci -s 00:00.0 0x48.L` and
  `sudo ./dimmhunt --peek <MCHBAR+0x5000> --peek-count 16`
- Independent confirmation if you have it — memtest86+, EDAC counters, or the
  result of pulling the suspect stick.

## Known gaps, if you are looking for something to do

- **AMD and Xeon channel decode.** The bit-level analysis is platform
  independent, but the channel-select interpretation is written around the Intel
  client IMC. AMD's DF address maps and Xeon's SAD/TAD decode are different and
  currently unsupported.
- **More than two channels / more than one DIMM per channel.** Attribution
  currently reasons about a 2-channel, 1-DPC layout. Four channels, or two
  modules per channel with rank interleaving, need rank and chip-select bits
  reasoned about too.
- **Automatic hash-mask application** when `CHANNEL_HASH` is enabled. Right now
  dimmhunt reports the `bit6 XOR bitN` candidates and leaves the reader to
  conclude.
- **A `--verify-fence` check** that reads `/proc/iomem` and refuses to touch a
  window the kernel still considers System RAM, rather than relying on
  `CONFIG_STRICT_DEVMEM` to refuse the `mmap`.

## License

By contributing you agree your contribution is licensed under the
[Blue Oak Model License 1.0.0](LICENSE.md), the same as the rest of the project.
