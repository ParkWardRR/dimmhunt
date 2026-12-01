<div align="center">

# dimmhunt

**Find bad DRAM cells on a *running* machine — and work out which physical DIMM they live on, without opening the case.**

<!-- status -->
[![CI](https://github.com/ParkWardRR/dimmhunt/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/ParkWardRR/dimmhunt/actions/workflows/ci.yml)
[![Build](https://img.shields.io/github/actions/workflow/status/ParkWardRR/dimmhunt/ci.yml?branch=main&label=build&logo=githubactions&logoColor=white)](https://github.com/ParkWardRR/dimmhunt/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/ParkWardRR/dimmhunt?display_name=tag&sort=semver&logo=github)](https://github.com/ParkWardRR/dimmhunt/releases/latest)
[![Release date](https://img.shields.io/github/release-date/ParkWardRR/dimmhunt)](https://github.com/ParkWardRR/dimmhunt/releases)
[![License](https://img.shields.io/github/license/ParkWardRR/dimmhunt)](LICENSE.md)
[![Maintained](https://img.shields.io/badge/maintained-yes-brightgreen)](https://github.com/ParkWardRR/dimmhunt/commits/main)

<!-- language and toolchain -->
[![Rust](https://img.shields.io/badge/rust-1.85%2B-dea584?logo=rust&logoColor=white)](https://www.rust-lang.org)
[![MSRV](https://img.shields.io/badge/MSRV-1.85.0-dea584?logo=rust&logoColor=white)](Cargo.toml)
[![Edition 2024](https://img.shields.io/badge/edition-2024-dea584)](https://doc.rust-lang.org/edition-guide/)
[![Top language](https://img.shields.io/github/languages/top/ParkWardRR/dimmhunt?logo=rust&logoColor=white)](src/main.rs)
[![Crates](https://img.shields.io/badge/crates-0-success?logo=rust&logoColor=white)](Cargo.toml)
[![Build script: none](https://img.shields.io/badge/build%20script-none-success)](Cargo.toml)
[![Source: 1 file](https://img.shields.io/badge/source-1%20file%2C%201.6k%20lines-success)](src/main.rs)
[![Unsafe](https://img.shields.io/badge/unsafe-required%20by%20design-yellow)](#safety)
[![TUI](https://img.shields.io/badge/TUI-no%20curses%2C%20no%20crate-success)](#watch-it-live)
[![Self-verifying](https://img.shields.io/badge/detector-self--verifying-success)](#proving-the-detector-works)

<!-- the binary -->
[![Platform](https://img.shields.io/badge/platform-linux%20x86__64-informational?logo=linux&logoColor=white)](#requirements)
[![Static binary](https://img.shields.io/badge/binary-static--pie-success)](#build)
[![libc](https://img.shields.io/badge/libc-version%20agnostic-success)](#install)
[![Binary size](https://img.shields.io/badge/binary-525%20KiB-success)](https://github.com/ParkWardRR/dimmhunt/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/ParkWardRR/dimmhunt/total?logo=github)](https://github.com/ParkWardRR/dimmhunt/releases)

<!-- what it asks of the machine -->
[![Needs root](https://img.shields.io/badge/privileges-root%20%2F%20dev%2Fmem-critical)](#safety)
[![Downtime: none](https://img.shields.io/badge/downtime-none-brightgreen)](#how-it-can-test-ram-on-a-live-box)
[![Reboot: not required](https://img.shields.io/badge/reboot-not%20required-brightgreen)](#how-it-can-test-ram-on-a-live-box)
[![ECC: not required](https://img.shields.io/badge/ECC-not%20required-blue)](#caveats)
[![Tested on](https://img.shields.io/badge/proven%20on-Coffee%20Lake%20Z390-informational)](docs/worked-example.md)

<!-- repository -->
[![Code size](https://img.shields.io/github/languages/code-size/ParkWardRR/dimmhunt)](https://github.com/ParkWardRR/dimmhunt)
[![Last commit](https://img.shields.io/github/last-commit/ParkWardRR/dimmhunt)](https://github.com/ParkWardRR/dimmhunt/commits/main)
[![Commits since](https://img.shields.io/github/commits-since/ParkWardRR/dimmhunt/v0.2.0)](https://github.com/ParkWardRR/dimmhunt/compare/v0.2.0...main)
[![Commit activity](https://img.shields.io/github/commit-activity/m/ParkWardRR/dimmhunt)](https://github.com/ParkWardRR/dimmhunt/commits/main)
[![Issues](https://img.shields.io/github/issues/ParkWardRR/dimmhunt)](https://github.com/ParkWardRR/dimmhunt/issues)
[![Pull requests](https://img.shields.io/github/issues-pr/ParkWardRR/dimmhunt)](https://github.com/ParkWardRR/dimmhunt/pulls)
[![Stars](https://img.shields.io/github/stars/ParkWardRR/dimmhunt?style=flat&logo=github)](https://github.com/ParkWardRR/dimmhunt/stargazers)
[![Forks](https://img.shields.io/github/forks/ParkWardRR/dimmhunt?style=flat&logo=github)](https://github.com/ParkWardRR/dimmhunt/forks)

<!-- conventions -->
[![Blue Oak 1.0.0](https://img.shields.io/badge/license-Blue%20Oak%201.0.0-blue)](https://blueoakcouncil.org/license/1.0.0)
[![SemVer](https://img.shields.io/badge/SemVer-2.0.0-blue)](https://semver.org/spec/v2.0.0.html)
[![Conventional Commits](https://img.shields.io/badge/Conventional%20Commits-1.0.0-fe5196?logo=conventionalcommits&logoColor=white)](https://www.conventionalcommits.org/en/v1.0.0/)
[![Keep a Changelog](https://img.shields.io/badge/changelog-Keep%20a%20Changelog-E05735)](CHANGELOG.md)
[![PRs welcome](https://img.shields.io/badge/PRs-welcome-brightgreen)](CONTRIBUTING.md)

</div>

---

Conventional memory testing makes you choose between a useful answer and an
available machine: memtest86+ needs the box down, and when it does find a fault
it hands you a physical address, not a slot. The usual next step is to open the
case and bisect by hand — pull a stick, boot, retest, repeat.

dimmhunt skips that. It hammers a window of **physical** memory on a live,
in-service Linux box, then reports enough *structure* about the failing
addresses — which data bits, which byte lane, which address bits are constant —
to name the channel, and so the slot, that the bad chip sits in.

[**A full worked example**](docs/worked-example.md) walks through a real
single-DQ fault: 91 bad cells, identified down to the slot and the module serial
number, start to finish, on a machine that stayed up the whole time.

<div align="center">

<img src="docs/screenshot-tui.svg" alt="dimmhunt --tui: a progress panel, a fault map of the window with scattered red cells, and an attribution panel reading bit3, byte lane 0, address bit 6 = 1 on 100% of failures, with the verdict 'one DQ line on a single channel'" width="100%">

<sub><code>dimmhunt --tui</code> mid-run. <b>Simulated:</b> this is a real capture of the
real display, but the fault is a synthetic one from <code>--inject-faults</code>, not a
failing machine — see <a href="#proving-the-detector-works">Proving the detector works</a>.</sub>

</div>

The display is the argument in one picture: the faults are scattered all over
the window, so this is not a dead row or a dead rank — and yet **100% of them
have address bit 6 set**, which on this platform means every last one is on a
single memory channel. One bit, one byte lane, one channel: one DRAM device, on
one stick.

## How it can test RAM on a live box

A region fenced off at boot with `memmap=<size>$<base>` shows up in
`/proc/iomem` as `Unusable memory` rather than `System RAM`.
`CONFIG_STRICT_DEVMEM` only blocks `/dev/mem` access to *System RAM*, so as long
as `CONFIG_IO_STRICT_DEVMEM` is off, a fenced region can be mapped and hammered
freely. The kernel can never allocate from it, so no other process can own those
pages and nothing else can be corrupted by the test.

That is the whole trick: the suspect RAM is simultaneously off-limits to the
kernel and reachable by you.

## The thing that matters most: cached vs uncached

| Mode | Flag | Measured throughput | Good for |
|---|---|---|---|
| Uncached (UC-) | default (`O_SYNC`) | ~105 MB/s | MMIO, hard stuck bits |
| Write-back | `--cached` | ~6.9 GB/s (1 thread), ~23 GB/s (6 threads) | **finding marginal cells** |

This is not a performance footnote. On the machine in the worked example, the
known-bad window produced **zero** miscompares across all 512 MiB under uncached
access with the full default pattern set — and failed immediately once the
mapping was write-back and multi-threaded. Marginal DRAM cells need the
bandwidth and the self-heating that a cached, parallel test generates.

> [!IMPORTANT]
> If a run comes back clean, suspect the run before the RAM. Always start with
> `--cached --movinv --threads <cores>` and a high pass count.

## Requirements

- Linux, x86_64, root.
- A kernel without `CONFIG_IO_STRICT_DEVMEM`, or booted with
  `iomem=relaxed`. Check: `grep Unusable /proc/iomem` should show your fenced
  range after you add `memmap=`.
- Rust 1.85+ to build (edition 2024). No crates, no build script.
- For the DIMM-attribution step: `pciutils` (`setpci`), and an Intel client
  memory controller if you want the MCHBAR register decode. The bit-level
  analysis is platform-independent; only the channel-select interpretation is
  Intel-specific.

## Install

Grab the static binary from the
[latest release](https://github.com/ParkWardRR/dimmhunt/releases/latest) — it is
static-pie with no libc dependency, so it runs on any x86_64 Linux:

```sh
curl -fsSLO https://github.com/ParkWardRR/dimmhunt/releases/download/v0.2.0/dimmhunt-0.2.0-x86_64-unknown-linux-musl
curl -fsSLO https://github.com/ParkWardRR/dimmhunt/releases/download/v0.2.0/SHA256SUMS
sha256sum -c SHA256SUMS
chmod +x dimmhunt-0.2.0-x86_64-unknown-linux-musl
```

## Build

```sh
cargo build --release          # -> target/release/dimmhunt
```

Or with no Cargo at all, since it is one file:

```sh
rustc -O -C target-feature=+crt-static --edition 2024 -o dimmhunt src/main.rs
```

That gives a static-pie binary with no libc version dependency, so it runs on
any x86_64 Linux — build it in a container, scp it to the sick machine, done.

## Fence a window first

Pick a range inside the suspect area, 4 KiB-aligned, and add to the kernel
command line:

```
memmap=512M$0x110000000
```

> [!WARNING]
> On GRUB BLS entries the `$` must be escaped (`memmap=512M\$0x110000000`) —
> GRUB expands `$` in options lines, and an unescaped one silently fences
> nothing. Verify after reboot with `grep Unusable /proc/iomem`; if the range is
> not listed, dimmhunt's `mmap` will fail and it will tell you so.

## Use

Hunt for bad cells — this is the configuration that actually finds them:

```sh
sudo ./dimmhunt --base 0x110000000 --len 512M --cached --movinv \
                --threads 6 --passes 60 --quiet
```

Confine all traffic to a single memory channel. On a dual-channel Intel client
IMC without channel hashing, address bit 6 is the channel select, so this
stresses one DIMM at a time — run it for each value and compare the counts:

```sh
sudo ./dimmhunt --base 0x110000000 --len 512M --cached --movinv --threads 6 \
                --passes 40 --quiet --phase-bit 6 --phase-val 0   # channel 0
sudo ./dimmhunt --base 0x110000000 --len 512M --cached --movinv --threads 6 \
                --passes 40 --quiet --phase-bit 6 --phase-val 1   # channel 1
```

Equal stress, one channel each, is the controlled experiment: *0 versus many* is
an answer, where *fewer versus more* is not.

### Watch it live

Add `--tui` to any run for the full-screen display in the screenshot above:

```sh
sudo ./dimmhunt --base 0x110000000 --len 512M --cached --movinv \
                --threads 6 --passes 60 --tui
```

It shows progress across the whole run, a fault map of the window, and the
attribution panel updating as faults come in — so a channel split that is going
to be obvious at the end is obvious ten seconds in. The plain summary is still
printed when the run ends, so `--tui` stays pipeable, and Ctrl-C stops the run
and keeps the summary rather than throwing it away.

It needs nothing but a terminal: no curses, no crate, and it falls back to the
scrolling log when stdout and stderr are both redirected.

### Proving the detector works

A memory tester that silently finds nothing is indistinguishable from healthy
RAM, which is an uncomfortable property for a tool whose central lesson is that
*a clean run usually means the run was wrong*. So dimmhunt can manufacture the
fault it hunts:

```sh
./dimmhunt --self-test --len 512M --movinv --threads 6 --inject-faults 91
```

No root, no fenced window, no `/dev/mem` — it runs over heap memory and
synthesizes about 91 weak cells that behave exactly like the real fault: bit 3
of byte lane 0, losing ones and never gaining them, every one of them on an
address with bit 6 set. The run then **passes only if dimmhunt finds them and
attributes them correctly**, so it is a check on the detector rather than on
the machine's RAM. CI runs it on every push.

`--inject-faults` is refused outside `--self-test`. Faking a fault is the last
thing you want while diagnosing a real one.

### Read the memory controller

Confirm the channel geometry instead of assuming it:

```sh
sudo setpci -s 00:00.0 0x48.L            # MCHBAR base, bit 0 is the enable
sudo ./dimmhunt --peek 0xfed15000 --peek-count 16
```

`MAD_DIMM_CH0` (MCHBAR+0x500c) and `MAD_DIMM_CH1` (+0x5010) give the GB
populated per channel; `CHANNEL_HASH` (+0x5024) bit 0 says whether the channel
select is XOR-hashed across higher address bits. If hashing is on, a single raw
address bit will **not** split the failures cleanly, and the per-channel
reasoning needs the hash mask applied first.

### Options

| Flag | Meaning |
|---|---|
| `--base <phys>` | physical base address, 4 KiB-aligned |
| `--len <bytes>` | window length, accepts `K`/`M`/`G` |
| `--cached` | map write-back instead of uncached — **use this** |
| `--movinv` | moving inversions instead of solid patterns — **use this** |
| `--threads N` | parallel stress over N disjoint chunks |
| `--passes N` | repeat the whole pattern set N times |
| `--pattern HEX` | 64-bit test pattern, repeatable, replaces the default set |
| `--walk` | add an address-in-address pass (catches aliasing/decode faults) |
| `--phase-bit N` `--phase-val V` | confine traffic to addresses whose bit N equals V |
| `--max-record N` | cap on distinct failing addresses kept (default 400000) |
| `--quiet` | summary only, no per-failure log |
| `--tui` | full-screen live display; summary still printed on exit |
| `--peek <phys>` `--peek-count N` | dump 32-bit MMIO registers (always uncached) |
| `--self-test` | run the whole pipeline over heap memory — no root, no fenced window |
| `--inject-faults N` | self-test only: synthesize a known single-DQ fault and check it is found |
| `--version` | print the version and exit |

## Reading the summary

- **`union of xor` / `bit histogram` / `byte lane (DQ)`** — which data bits fail.
  A single bit in a single byte lane means one DRAM device, one DQ line; not a
  module-wide or controller-wide problem.
- **`wrote 1 read 0` vs `wrote 0 read 1`** — a cell that only ever loses ones is
  a weak/leaky cell. Both directions points elsewhere: addressing, a solder
  joint, the controller.
- **`pinned addr bits`** — address bits identical across *every* failure. This is
  the attribution signal: a pinned bit 6 means every fault is on one channel.
- **candidate / hashed channel-select tables** — looks for a 100/0 split on a raw
  address bit, then on `bit6 XOR bitN`, so an enabled channel hash is still
  detectable.
- **offset within 64-byte cache line** — a channel interleave at cache-line
  granularity makes only some 8-byte offsets eligible to fail.
- **contiguity, run and gap histograms** — tells a scattered set of weak cells
  apart from a whole failed row, bank or rank. A 64-byte gap stride is the
  interleave showing through.

[`examples/bad-cells-single-dq-fault.txt`](examples/bad-cells-single-dq-fault.txt)
is the real address list from the worked example: 91 cells, every one of them
with address bit 6 set.

## Safety

dimmhunt writes to `/dev/mem` as root. Two things keep that from being reckless,
and both are on you to check:

1. **The window must be fenced.** `memmap=` makes the kernel treat it as
   unusable, so nothing else can be holding data there. dimmhunt does not verify
   this for you beyond the fact that `/dev/mem` will refuse to map System RAM
   under `CONFIG_STRICT_DEVMEM` — if you have disabled that protection *and*
   point `--base` at live memory, you will corrupt a running system.
2. **`--peek` is read-only.** It never writes, which is why reading MCHBAR is
   safe even though MCHBAR is not fenced.

## Caveats

- `--cached` leaves dirty cache lines over the window. The test rewrites and
  re-verifies constantly so that is fine, but do not interleave it with anything
  else touching the same physical range.
- Failure counts **grow with pass count** for marginal cells — in the worked
  example, 21 cells after one pass, 79 at 40, 91 at 60. A single pass is a lower
  bound, never a verdict.
- Testing a fenced window tells you about *that window*. A stick with marginal
  cells in one 512 MiB region should be treated as suspect throughout, not
  assumed fine everywhere the fence does not cover.
- Mapping a channel *index* to a slot *label* ("ChannelB-DIMM0") rests on the
  platform convention that IMC channel 0 is the BIOS's ChannelA. SPD SMBus
  addressing corroborates it, since the SA pins are strapped per slot, but the
  conclusive check is still to pull the suspect stick and retest.
- Non-ECC consumer boards have no EDAC to cross-check against, and many DDR4
  modules carry no thermal sensor (`jc42` finds nothing at 0x18–0x1b), so the
  heat-one-channel-and-watch trick is often unavailable. Hence the phase
  experiment.

## License

[Blue Oak Model License 1.0.0](LICENSE.md) — permissive, plain-language, and
[rated by the Blue Oak Council](https://blueoakcouncil.org/list) alongside MIT
and BSD.
