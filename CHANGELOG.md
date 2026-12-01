# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), versioning follows
[Semantic Versioning](https://semver.org/spec/v2.0.0.html), and commit messages
follow [Conventional Commits](https://www.conventionalcommits.org/en/v1.0.0/).

## 0.2.0 — 2026-11-30

### Added

- **`--tui`** — a full-screen live display: progress across the whole run, a
  fault map of the window, and an attribution panel that updates as faults are
  found, so a channel split that will be obvious at the end is obvious ten
  seconds in. Raw ANSI with `ioctl(TIOCGWINSZ)` for sizing; no curses and no
  crate, in keeping with the rest of the program. The plain summary is still
  printed on exit, so `--tui` stays pipeable, and it falls back to the scrolling
  log when stdout and stderr are both redirected.
- **`--inject-faults N`** (self-test only) — synthesize about N weak cells that
  behave exactly like the fault this tool was written to find: bit 3 of byte
  lane 0, losing ones and never gaining them, every one on an address with bit 6
  set. The self-test then passes only if dimmhunt finds them *and* attributes
  them correctly, which makes it a check on the detector rather than on the
  machine's RAM. A tester that silently finds nothing looks exactly like healthy
  RAM, and that is a bad property for a tool whose central lesson is that a
  clean run usually means the run was wrong. Refused outside `--self-test`.
- Ctrl-C (and `SIGTERM`) now stop a run and still print the summary, instead of
  throwing away everything found so far. Exit code 130, and the traffic line
  says the counts are a lower bound. With `--tui` the terminal is restored.
- `docs/screenshot-tui.svg`, a real capture of the display against an injected
  fault, in the README.

### Fixed

- The fault map covered only the leading part of the window. The per-character
  cell stride was rounded up, so with most terminal sizes the stride overshot
  and the tail of the map was permanently blank however bad the RAM was. Cells
  are now tiled proportionally across whatever characters are available, so the
  map always covers the window exactly once.

### Performance

- Progress is published between blocks of 64Ki words rather than per word. The
  first cut tested the counter inside the inner loop and cost about 6% of
  sweep bandwidth — which matters here more than in most programs, since
  bandwidth is precisely what makes marginal cells fail. Measured back at
  parity with 0.1.0 (26.1–28.0 GB/s against 26.5–27.9, six threads, interleaved
  runs on the same machine).

## 0.1.0 — 2026-11-30

First public release. Already used in anger: see
[the worked example](docs/worked-example.md), where it named a failing module by
slot and serial on a machine that stayed in service throughout.

### Added

- Test a window of **physical** memory through `/dev/mem` on a running machine,
  using a region fenced off at boot with `memmap=<size>$<base>`.
- `--cached` write-back mapping, which is what actually finds marginal cells —
  ~23 GB/s with six threads against ~105 MB/s uncached. The uncached default
  found nothing at all on a known-bad module.
- `--movinv` moving inversions (ascending fill, ascending verify-and-invert,
  descending verify-and-invert, ascending verify).
- `--threads N` parallel stress over disjoint, page-aligned chunks.
- `--phase-bit N` / `--phase-val V` to confine all traffic to addresses whose
  bit N has a given value. With N=6 on a dual-channel Intel client IMC this
  stresses one channel — one DIMM — at a time, which turns a correlation into a
  controlled experiment.
- `--walk` address-in-address pass for aliasing and decode faults.
- `--peek` / `--peek-count` to dump 32-bit MMIO registers, so the IMC's
  `MAD_DIMM_CH0`/`MAD_DIMM_CH1`/`CHANNEL_HASH` decode registers can be read
  rather than assumed. Read-only.
- Attribution summary: failing data bits and byte lanes, lost-ones versus
  stuck-ones, pinned address bits, raw and XOR-hashed channel-select candidate
  tables, cache-line offset distribution, and run/gap histograms.
- `--self-test`, which runs the whole pipeline against heap memory with no root
  and no fenced window, and exits non-zero on any miscompare. This is what CI
  runs.
