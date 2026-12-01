# Worked example: naming a bad DIMM without opening the case

A real case, start to finish. The machine kept running throughout.

## The situation

A dual-channel desktop — Intel Coffee Lake i7-8700T on a Z390 board, 2× 8 GB
Crucial Ballistix DDR4-2666, non-ECC — had been corrupting data. memtest86+ found
a stuck bit between 4.40 and 4.57 GB. The region was fenced off at boot:

```
memmap=512M\$0x110000000        # 4.25 GB .. 4.75 GB
```

That stopped the corruption, at the cost of 512 MB, and the machine went back
into service. But **which of the two identical sticks owned the fault was still
unknown**, and the documented next step was the usual one: pull a stick, boot,
retest, repeat. Nobody wanted to take the box down for it.

## Step 1 — reproduce the fault in the running OS

First attempt, uncached (the default) across the whole fenced window with every
default pattern:

```
0 miscompares
```

Nothing. ~105 MB/s, and the fault — which memtest86+ had seen twice — was
invisible.

Second attempt, identical window, write-back mapping and six threads:

```sh
sudo ./dimmhunt --base 0x110000000 --len 512M --cached --movinv \
                --threads 6 --passes 60 --quiet
```

~23 GB/s, and it failed on the first pass. **This is the single most important
finding in this whole exercise:** marginal cells are not revealed by access
*thoroughness*, they are revealed by bandwidth and the self-heating that comes
with it. An uncached test is 50× slower and, for this class of fault, useless.

The summary after 60 passes:

| | |
|---|---|
| distinct bad cells | **91** |
| failing data bits | `xor=0x08` on every single one — **bit 3** |
| byte lane | **0**, on every single one |
| direction | **always** "wrote 1, read 0", never the reverse |
| span | `0x119a656d0`–`0x1263d57d0` (4.39–4.60 GiB) |

One bit, in one byte lane, that can hold a 0 but leaks a 1. That is one DRAM
device's DQ3 line — not the module, not the controller. And the span matched
memtest86+'s independent 4.40–4.57 GB from four weeks earlier, which is a good
sign the right thing is being measured.

The cell count also climbed with stress: **21** after one memtest pass, **79** at
40 dimmhunt passes, **91** at 60. Retention-marginal cells, not hard-dead ones.

## Step 2 — notice that every fault is on one channel

From the address-structure section of the summary:

```
pinned addr bits  : a6=1
```

All 91 failing addresses had **address bit 6 set**. No exceptions. On a
dual-channel Intel client IMC, bit 6 is the channel select — so every fault was
on one channel, which on a two-stick machine means one stick.

## Step 3 — turn the observation into a controlled experiment

A pinned bit could in principle be an artifact of how the test walks memory. So
run equal stress confined to each channel phase in turn, 360 GiB of traffic each:

```sh
# channel 0
sudo ./dimmhunt --base 0x110000000 --len 512M --cached --movinv --threads 6 \
                --passes 40 --quiet --phase-bit 6 --phase-val 0
# channel 1
sudo ./dimmhunt --base 0x110000000 --len 512M --cached --movinv --threads 6 \
                --passes 40 --quiet --phase-bit 6 --phase-val 1
```

| Phase | Miscompares |
|---|---|
| `bit6 = 0` | **0** |
| `bit6 = 1` | **121**, at the same reproducible address set |

Zero against 121 under identical load. Not a skew — a clean split.

## Step 4 — confirm bit 6 is the channel select, from the hardware

Convention is not evidence. Read it from the memory controller:

```sh
sudo setpci -s 00:00.0 0x48.L            # -> MCHBAR = 0xfed10000, enable set
sudo ./dimmhunt --peek 0xfed15000 --peek-count 16
```

| Register | Offset | Value | Meaning |
|---|---|---|---|
| `MAD_DIMM_CH0` | MCHBAR+0x500c | `0x08` | 8 GB on channel 0 |
| `MAD_DIMM_CH1` | MCHBAR+0x5010 | `0x08` | 8 GB on channel 1 |
| `CHANNEL_HASH` | MCHBAR+0x5024 | `0x120c3200` | **enable bit clear** |

Symmetric dual channel, and no XOR hashing — so the channel really is the raw
address bit, and the phase experiment above means what it looks like it means.
Had `CHANNEL_HASH`'s enable been set, bit 6 alone would not have split the
failures cleanly and dimmhunt's "hashed channel candidates" table (`bit6 XOR
bitN`) would have been the one to read instead.

## Step 5 — map channel 1 to a physical slot

The kernel auto-registers SPD EEPROMs after `modprobe i2c-i801`:

```
/sys/bus/i2c/devices/0-0050     ChannelA-DIMM0 (BANK 0)   serial E0F7D3B9
/sys/bus/i2c/devices/0-0052     ChannelB-DIMM0 (BANK 2)   serial E0F7D34E
```

Only `0x50` and `0x52` are populated, and they differ in the SA1 strap pin — so
the two sticks are physically on different channels, with the `0x52` (SA1=1)
module being the channel-1 one, in the same order as the board's own
ChannelA/ChannelB DMI labels.

## Verdict

| Slot | SMBus | Serial | Verdict |
|---|---|---|---|
| ChannelA-DIMM0 (BANK 0) | 0x50 | `E0F7D3B9` | clean |
| ChannelB-DIMM0 (BANK 2) | 0x52 | `E0F7D34E` | **FAILING — replace** |

No reboot, no downtime, no case opened.

## What is still assumed

Step 5 is the one link resting on platform convention (IMC channel 0 = BIOS
"ChannelA") rather than on a direct measurement. The SPD strapping corroborates
it but does not prove the label mapping. The 30-second physical confirmation is
to pull `E0F7D34E`, boot on the survivor alone, and re-run memtest86+ — it should
come back clean.

## Dead ends, for the next person

- **No EDAC.** Consumer non-ECC board; there is no hardware error counter to
  cross-check against. Everything here is from the test and the decode
  registers.
- **No thermal sensor on the modules.** These Ballistix Sport LT carry none —
  `jc42` probes at 0x18–0x1b all fail — so the otherwise-nice trick of heating
  one channel and watching the error rate climb was unavailable. That absence is
  what motivated `--phase-bit`.
- **No `ee1004` module** on the distro in use, so per-SMBus-address SPD serials
  could not be read that way; the kernel's auto-registered SPD devices under
  `/sys/bus/i2c/devices/` served instead.

## The raw data

[`examples/bad-cells-single-dq-fault.txt`](../examples/bad-cells-single-dq-fault.txt)
— all 91 failing physical addresses, one per line, hex. Every one has address
bit 6 set, which is bit 2 of the second-to-last hex digit:

```sh
$ wc -l < examples/bad-cells-single-dq-fault.txt          # addresses
91
$ grep -cE '[4-7cdef].$' examples/bad-cells-single-dq-fault.txt   # bit 6 set
91
$ grep -cE '[0-38-9ab].$' examples/bad-cells-single-dq-fault.txt  # bit 6 clear
0
```
