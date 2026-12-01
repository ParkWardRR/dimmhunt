# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), versioning follows
[Semantic Versioning](https://semver.org/spec/v2.0.0.html), and commit messages
follow [Conventional Commits](https://www.conventionalcommits.org/en/v1.0.0/).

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
