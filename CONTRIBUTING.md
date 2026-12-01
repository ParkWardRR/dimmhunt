# Contributing

Patches, bug reports and hardware reports are all welcome.

## Ground rules for the code

- **Zero dependencies, one file.** This program runs as root and writes to
  `/dev/mem`. Anyone should be able to audit all of it in one sitting, so it
  stays `std`-only with the two `mmap`/`munmap` externs, and it stays
  `src/main.rs`. A patch that adds a crate needs to make a strong case.
- **It must still compile with bare `rustc`**, not just Cargo:
  `rustc -O -C target-feature=+crt-static --edition 2024 -o dimmhunt src/main.rs`
- `cargo fmt` and `cargo clippy --all-targets -- -D warnings` must be clean.
- `cargo build --release && ./target/release/dimmhunt --self-test --movinv --threads 4`
  must pass before you open a PR. CI runs this and more.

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
