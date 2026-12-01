// dimmhunt -- probe a window of physical memory for stuck/weak DRAM bits and
// report enough structure about the failing addresses to attribute them to a
// physical DIMM.
//
// It maps a physical address range through /dev/mem, so the range must NOT be
// System RAM as far as the kernel is concerned -- fence it off first with
// `memmap=<size>$<base>` so the kernel never allocates from it. That makes this
// safe to run on a live box: nothing else can own those pages.
//
// By default the mapping of a non-RAM region is uncached (UC-), so every access
// is its own DRAM transaction: no cache can hide a fault and no prefetch can
// repair one. That is thorough in principle but roughly 50x slower, and in
// practice it is far *worse* at finding marginal cells, which need the bandwidth
// and the self-heating that a cached, multi-threaded test produces. See --cached.
//
// Attribution: on a dual-channel Intel client IMC the channel is selected by a
// low address bit (bit 6 on Skylake/Coffee Lake, optionally hashed with higher
// bits). So the *pattern* of failing addresses, not just their count, tells you
// which channel -- hence which slot -- the bad chip lives on. dimmhunt therefore
// reports constant address bits, cache-line offsets, byte lanes and run lengths.
//
// No external crates and no build script: this file compiles on its own with a
// bare rustc invocation. Linux x86_64 only; root is required for /dev/mem.

const VERSION: &str = "0.2.0";

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Write as _;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};

const O_SYNC: i32 = 0o4010000;
const PROT_READ: i32 = 1;
const PROT_WRITE: i32 = 2;
const MAP_SHARED: i32 = 1;
const MAP_FAILED: isize = -1;
/// x86_64 Linux. Only used to size the TUI; a failure just falls back to 80x24.
const TIOCGWINSZ: u64 = 0x5413;
const SIGINT: i32 = 2;
const SIGTERM: i32 = 15;

#[repr(C)]
#[derive(Default)]
struct Winsize {
    row: u16,
    col: u16,
    xpixel: u16,
    ypixel: u16,
}

unsafe extern "C" {
    fn mmap(addr: *mut u8, len: usize, prot: i32, flags: i32, fd: i32, off: i64) -> *mut u8;
    fn munmap(addr: *mut u8, len: usize) -> i32;
    fn ioctl(fd: i32, request: u64, argp: *mut Winsize) -> i32;
    fn signal(sig: i32, handler: extern "C" fn(i32)) -> usize;
    fn isatty(fd: i32) -> i32;
}

/// Set by SIGINT/SIGTERM so a run can be stopped without losing the summary and
/// without leaving the terminal in the alternate screen. The worker loops check
/// it at the same point they report progress, so a Ctrl-C lands within a few
/// milliseconds even mid-sweep.
static ABORT: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_sig: i32) {
    ABORT.store(true, Relaxed);
}

/// One observed miscompare.
#[derive(Clone, Copy)]
struct Fail {
    /// Bits that differed, OR-accumulated across every pattern that failed here.
    xor: u64,
    /// Bits we wrote as 1 but read back as 0 (cell stuck low / cannot hold 1).
    lost_ones: u64,
    /// Bits we wrote as 0 but read back as 1 (cell stuck high).
    stuck_ones: u64,
    hits: u32,
}

struct Opts {
    base: u64,
    len: u64,
    passes: u32,
    max_record: usize,
    patterns: Vec<u64>,
    walk: bool,
    quiet: bool,
    cached: bool,
    threads: usize,
    movinv: bool,
    phase_bit: i32,
    phase_val: u64,
    /// Run the whole test and summary pipeline against ordinary heap memory
    /// instead of /dev/mem. Needs no root and no fenced window; exercises every
    /// code path and should always report zero faults on healthy RAM.
    self_test: bool,
    /// Full-screen live display instead of a scrolling log.
    tui: bool,
    /// Self-test only: synthesize roughly this many weak cells so the detector
    /// and the display can be exercised against a known answer.
    inject: u64,
}

fn parse_u64(s: &str) -> Option<u64> {
    let s = s.trim();
    let (s, mult) = match s.chars().last() {
        Some('G') | Some('g') => (&s[..s.len() - 1], 1u64 << 30),
        Some('M') | Some('m') => (&s[..s.len() - 1], 1u64 << 20),
        Some('K') | Some('k') => (&s[..s.len() - 1], 1u64 << 10),
        _ => (s, 1u64),
    };
    let v = if let Some(h) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u64::from_str_radix(h, 16).ok()?
    } else {
        s.parse::<u64>().ok()?
    };
    Some(v * mult)
}

fn usage() -> ! {
    eprintln!(
        "dimmhunt {VERSION} -- find bad DRAM cells in a fenced window of physical
memory on a running machine, and attribute them to a DIMM.

usage: dimmhunt --base <phys> --len <bytes> [--passes N] [--pattern HEX]...
                [--cached] [--movinv] [--threads N] [--walk] [--tui]
                [--phase-bit N --phase-val V] [--max-record N] [--quiet]
       dimmhunt --peek <phys> [--peek-count N]
       dimmhunt --self-test [--len <bytes>] [--threads N] [--passes N]
                            [--inject-faults N] [--tui]
       dimmhunt --version

The window MUST be fenced off from the kernel first, with memmap=<size>$<base>
on the kernel command line. /dev/mem will refuse a range the kernel considers
System RAM, and a range the kernel can allocate from is not safe to overwrite.

  --base        physical base address, must be page aligned (e.g. 0x110000000)
  --len         length in bytes, accepts K/M/G suffix (e.g. 512M)
  --passes      repeat the whole pattern set N times (default 1)
  --pattern     64-bit test pattern, repeatable. Default set probes solid 0/1,
                checkerboards, and bit 3 specifically.
  --walk        also run an address-in-address pass (catches aliasing)
  --movinv      run moving inversions (asc write, asc verify+invert, desc
                verify+invert, asc verify) -- far better at marginal cells
  --cached      map write-back instead of uncached. Much higher bandwidth and
                DRAM self-heating, which is what makes marginal cells fail.
  --threads N   parallel stress over N disjoint chunks (default 1)
  --phase-bit N confine all traffic to addresses whose bit N equals --phase-val.
  --phase-val V With N=6 on a dual-channel Intel client IMC this pins traffic to
                a single memory channel, which both halves the achievable
                bandwidth (proving bit N is the channel select) and lets each
                channel be stressed independently.
  --max-record  cap distinct failing addresses kept in memory (default 400000)
  --quiet       suppress the per-failure log, print only the summary
  --peek        dump 32-bit MMIO registers at a physical address (always
                uncached) -- used to read the IMC's address-decode registers
                out of MCHBAR instead of assuming the channel interleave
  --peek-count  how many 32-bit words --peek should dump (default 1)
  --version     print the version and exit
  --tui         full-screen live display: progress, a fault map of the window,
                and the attribution panel updating as faults are found. The
                plain summary is still printed on exit, so it stays pipeable.
                Ctrl-C stops the run and keeps the summary.
  --self-test   run the full test and summary pipeline against ordinary heap
                memory (default 16 MiB): no root, no /dev/mem, no fenced
                window. Exits non-zero if anything miscompares.
  --inject-faults N
                self-test only: synthesize about N weak cells -- one DQ line
                (bit 3, byte lane 0) losing ones, all on addresses with bit 6
                set, which is what a single bad DRAM device on one channel
                looks like. The self-test then passes only if dimmhunt finds
                them AND attributes them correctly, so it is a check on the
                detector rather than on the machine's RAM.

Start with: --cached --movinv --threads <cores> --passes 60 --quiet
A short or uncached run that comes back clean proves very little."
    );
    std::process::exit(2);
}

fn parse_args() -> Opts {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut o = Opts {
        base: 0,
        len: 0,
        passes: 1,
        max_record: 400_000,
        patterns: Vec::new(),
        walk: false,
        quiet: false,
        cached: false,
        threads: 1,
        movinv: false,
        phase_bit: -1,
        phase_val: 0,
        self_test: false,
        tui: false,
        inject: 0,
    };
    let mut i = 0;
    while i < argv.len() {
        let need = |i: usize| -> &str {
            if i + 1 >= argv.len() {
                usage()
            }
            &argv[i + 1]
        };
        match argv[i].as_str() {
            "--base" => {
                o.base = parse_u64(need(i)).unwrap_or_else(|| usage());
                i += 2;
            }
            "--len" => {
                o.len = parse_u64(need(i)).unwrap_or_else(|| usage());
                i += 2;
            }
            "--passes" => {
                o.passes = parse_u64(need(i)).unwrap_or_else(|| usage()) as u32;
                i += 2;
            }
            "--max-record" => {
                o.max_record = parse_u64(need(i)).unwrap_or_else(|| usage()) as usize;
                i += 2;
            }
            "--pattern" => {
                o.patterns
                    .push(parse_u64(need(i)).unwrap_or_else(|| usage()));
                i += 2;
            }
            "--threads" => {
                o.threads = parse_u64(need(i)).unwrap_or_else(|| usage()) as usize;
                i += 2;
            }
            "--phase-bit" => {
                o.phase_bit = parse_u64(need(i)).unwrap_or_else(|| usage()) as i32;
                i += 2;
            }
            "--phase-val" => {
                o.phase_val = parse_u64(need(i)).unwrap_or_else(|| usage()) & 1;
                i += 2;
            }
            "--walk" => {
                o.walk = true;
                i += 1;
            }
            "--movinv" => {
                o.movinv = true;
                i += 1;
            }
            "--cached" => {
                o.cached = true;
                i += 1;
            }
            "--self-test" => {
                o.self_test = true;
                i += 1;
            }
            "--tui" => {
                o.tui = true;
                i += 1;
            }
            "--inject-faults" => {
                o.inject = parse_u64(need(i)).unwrap_or_else(|| usage());
                i += 2;
            }
            "--quiet" => {
                o.quiet = true;
                i += 1;
            }
            "-h" | "--help" => usage(),
            _ => usage(),
        }
    }
    if o.self_test {
        // Heap memory, so there is no physical base to give; the reported
        // addresses are synthetic offsets from this label.
        if o.len == 0 {
            o.len = 16 << 20;
        }
        if o.base == 0 {
            o.base = 0x1000;
        }
    }
    if o.inject > 0 && !o.self_test {
        eprintln!(
            "dimmhunt: --inject-faults only applies to --self-test. It fakes a fault, \
             which is the last thing you want while diagnosing a real one."
        );
        std::process::exit(2);
    }
    if o.base == 0 || o.len == 0 {
        usage();
    }
    if o.base % 4096 != 0 {
        eprintln!("dimmhunt: --base must be 4096-aligned");
        std::process::exit(2);
    }
    if o.len % 8 != 0 {
        eprintln!("dimmhunt: --len must be a multiple of 8");
        std::process::exit(2);
    }
    if o.patterns.is_empty() {
        o.patterns = vec![
            0x0000_0000_0000_0000,
            0xFFFF_FFFF_FFFF_FFFF,
            0xAAAA_AAAA_AAAA_AAAA,
            0x5555_5555_5555_5555,
            // One bit set per byte, and its complement. A single failing DQ
            // line shows up here even when the checkerboards are marginal,
            // and it keeps the whole byte lane quiet around the bit under
            // test. Override with --pattern if a prior report names a bit.
            0x0808_0808_0808_0808,
            0xF7F7_F7F7_F7F7_F7F7,
        ];
    }
    o
}

/// A raw miscompare handed back from a worker thread.
struct Raw {
    addr: u64,
    expect: u64,
    got: u64,
}

/// How many cells the fault map divides the window into. Each cell lights up in
/// proportion to the faults found inside it, which is what tells a scattered
/// set of weak cells apart from a whole dead row or rank at a glance. Kept well
/// above any plausible character count on screen so the display always
/// aggregates cells down rather than stretching them out.
const MAP_CELLS: usize = 4096;

/// Live state the workers publish and the display reads. Nothing here feeds the
/// final summary -- that still comes from the recorded miscompares -- so a torn
/// read costs at most a slightly stale frame.
struct Shared {
    /// Words visited in the current job, bumped in blocks, so it is approximate.
    words: AtomicU64,
    /// Total words the current job will visit across all chunks and sweeps.
    words_total: AtomicU64,
    miscompares: AtomicU64,
    distinct: AtomicU64,
    cells: Vec<AtomicU32>,
    bits: [AtomicU32; 64],
    lanes: [AtomicU32; 8],
    /// Failures with address bit 6 clear / set: the channel split, live.
    phase: [AtomicU32; 2],
    lost_ones: AtomicU64,
    stuck_ones: AtomicU64,
    pass: AtomicU32,
    job: AtomicU32,
    /// Last completed job's throughput in MB/s, so the figure stops jittering.
    mbps: AtomicU64,
    /// Bytes of DRAM traffic completed, for the running total on screen.
    bytes: AtomicU64,
    done: AtomicBool,
}

impl Shared {
    fn new() -> Self {
        Shared {
            words: AtomicU64::new(0),
            words_total: AtomicU64::new(1),
            miscompares: AtomicU64::new(0),
            distinct: AtomicU64::new(0),
            cells: (0..MAP_CELLS).map(|_| AtomicU32::new(0)).collect(),
            bits: [const { AtomicU32::new(0) }; 64],
            lanes: [const { AtomicU32::new(0) }; 8],
            phase: [const { AtomicU32::new(0) }; 2],
            lost_ones: AtomicU64::new(0),
            stuck_ones: AtomicU64::new(0),
            pass: AtomicU32::new(0),
            job: AtomicU32::new(0),
            mbps: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            done: AtomicBool::new(false),
        }
    }

    /// Record a miscompare for the live display. Called from worker threads, so
    /// it must stay cheap -- but it only runs on failures, which are rare even
    /// on bad RAM relative to the number of words tested.
    fn note(&self, base: u64, len: u64, r: &Raw) {
        self.miscompares.fetch_add(1, Relaxed);
        let xor = r.expect ^ r.got;
        self.lost_ones.fetch_or(r.expect & !r.got, Relaxed);
        self.stuck_ones.fetch_or(!r.expect & r.got, Relaxed);
        for (b, slot) in self.bits.iter().enumerate() {
            if (xor >> b) & 1 == 1 {
                slot.fetch_add(1, Relaxed);
                self.lanes[b / 8].fetch_add(1, Relaxed);
            }
        }
        self.phase[((r.addr >> 6) & 1) as usize].fetch_add(1, Relaxed);
        if len > 0 && r.addr >= base {
            let off = r.addr - base;
            let cell = ((off as u128 * MAP_CELLS as u128) / len as u128) as usize;
            if cell < MAP_CELLS {
                self.cells[cell].fetch_add(1, Relaxed);
            }
        }
    }
}

/// Words per progress block. Big enough that publishing progress and checking
/// for an abort cost nothing measurable, small enough that a Ctrl-C lands
/// within a few milliseconds.
const PROG_STEP: usize = 1 << 16;

/// Sweep `0..words` in blocks, publishing progress and checking for an abort
/// *between* blocks. The inner loop the caller writes therefore stays exactly
/// as tight as it was before any of this existed -- which matters more here
/// than in most programs, because the bandwidth a cached multi-threaded sweep
/// reaches is the thing that makes marginal cells fail in the first place.
/// Returns false if the run was aborted.
#[inline(always)]
fn blocks(words: usize, prog: &Shared, mut body: impl FnMut(usize, usize)) -> bool {
    let mut i = 0;
    while i < words {
        let end = (i + PROG_STEP).min(words);
        body(i, end);
        prog.words.fetch_add((end - i) as u64, Relaxed);
        if ABORT.load(Relaxed) {
            return false;
        }
        i = end;
    }
    true
}

/// As `blocks`, but handing out blocks from the top down, for the descending
/// half of a moving inversion.
#[inline(always)]
fn blocks_rev(words: usize, prog: &Shared, mut body: impl FnMut(usize, usize)) -> bool {
    let mut end = words;
    while end > 0 {
        let start = end.saturating_sub(PROG_STEP);
        body(start, end);
        prog.words.fetch_add((end - start) as u64, Relaxed);
        if ABORT.load(Relaxed) {
            return false;
        }
        end = start;
    }
    true
}

/// splitmix64, used only to scatter the synthetic weak cells of
/// --inject-faults so they do not land in a regular stride that the run and gap
/// histograms would read as an interleave artifact.
#[inline(always)]
fn mix(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// Pointer wrapper so a worker thread can be handed its own slice of the
/// mapping. Each thread touches a disjoint chunk, so this is sound.
#[derive(Clone, Copy)]
struct Chunk {
    va: usize,
    /// physical address of va
    phys: u64,
    words: usize,
    /// If >= 0, only touch words whose physical address has this bit equal to
    /// `filter_val`. Used to confine traffic to a single memory channel.
    filter_bit: i32,
    filter_val: u64,
    /// Non-zero only under --inject-faults: one weak cell per this many words
    /// on the bit-6-set half of the window. Zero everywhere else, and the
    /// branch on it is perfectly predicted either way.
    inject_every: u64,
}
unsafe impl Send for Chunk {}

impl Chunk {
    #[inline(always)]
    fn w(&self, i: usize) -> *mut u64 {
        (self.va as *mut u64).wrapping_add(i)
    }
    #[inline(always)]
    fn addr(&self, i: usize) -> u64 {
        self.phys + (i as u64) * 8
    }
    #[inline(always)]
    fn skip(&self, i: usize) -> bool {
        if self.filter_bit < 0 {
            return false;
        }
        (self.addr(i) >> self.filter_bit) & 1 != self.filter_val
    }

    /// Every write goes through here. With injection off this is the identity,
    /// which is the only thing that matters for a real run. With it on, the
    /// selected words cannot hold a 1 in bit 3 of byte lane 0 -- a single DRAM
    /// device's DQ3 leaking, on one channel, which is the fault this tool was
    /// written to find.
    #[inline(always)]
    fn fake(&self, i: usize, v: u64) -> u64 {
        if self.inject_every == 0 {
            return v;
        }
        let a = self.addr(i);
        if (a >> 6) & 1 == 1 && mix(a >> 3) % self.inject_every == 0 {
            v & !0x08
        } else {
            v
        }
    }
}

/// Index sweeps each test kind makes over its chunk. Used only to scale the
/// progress bar; the byte figures are counted separately because a write sweep
/// and a read sweep move the same bytes but a moving inversion does six of them
/// across four index sweeps.
fn sweeps_visited(kind: u8) -> u64 {
    match kind {
        2 => 4,
        _ => 2,
    }
}

/// Solid-pattern test: fill the whole chunk, then verify in a second sweep so
/// the data has to survive the entire write phase.
fn test_solid(c: Chunk, pat: u64, out: &mut Vec<Raw>, prog: &Shared) {
    if !blocks(c.words, prog, |s, e| {
        for i in s..e {
            if c.skip(i) {
                continue;
            }
            unsafe { std::ptr::write_volatile(c.w(i), c.fake(i, pat)) };
        }
    }) {
        return;
    }
    blocks(c.words, prog, |s, e| {
        for i in s..e {
            if c.skip(i) {
                continue;
            }
            let got = unsafe { std::ptr::read_volatile(c.w(i)) };
            if got != pat {
                out.push(Raw {
                    addr: c.addr(i),
                    expect: pat,
                    got,
                });
            }
        }
    });
}

/// Address-in-address: catches aliasing and decode faults that a uniform
/// pattern cannot see.
fn test_walk(c: Chunk, out: &mut Vec<Raw>, prog: &Shared) {
    if !blocks(c.words, prog, |s, e| {
        for i in s..e {
            if c.skip(i) {
                continue;
            }
            let v = c.addr(i);
            unsafe { std::ptr::write_volatile(c.w(i), c.fake(i, v)) };
        }
    }) {
        return;
    }
    blocks(c.words, prog, |s, e| {
        for i in s..e {
            if c.skip(i) {
                continue;
            }
            let want = c.addr(i);
            let got = unsafe { std::ptr::read_volatile(c.w(i)) };
            if got != want {
                out.push(Raw {
                    addr: want,
                    expect: want,
                    got,
                });
            }
        }
    });
}

/// Moving inversions, the workhorse of memtest-style testing. Ascending fill,
/// ascending verify-and-invert, descending verify-and-invert, ascending verify.
/// The direction changes are what expose cells that are disturbed by activity
/// on neighbouring rows.
fn test_movinv(c: Chunk, pat: u64, out: &mut Vec<Raw>, prog: &Shared) {
    let inv = !pat;
    if !blocks(c.words, prog, |s, e| {
        for i in s..e {
            if c.skip(i) {
                continue;
            }
            unsafe { std::ptr::write_volatile(c.w(i), c.fake(i, pat)) };
        }
    }) {
        return;
    }
    if !blocks(c.words, prog, |s, e| {
        for i in s..e {
            if c.skip(i) {
                continue;
            }
            let got = unsafe { std::ptr::read_volatile(c.w(i)) };
            if got != pat {
                out.push(Raw {
                    addr: c.addr(i),
                    expect: pat,
                    got,
                });
            }
            unsafe { std::ptr::write_volatile(c.w(i), c.fake(i, inv)) };
        }
    }) {
        return;
    }
    if !blocks_rev(c.words, prog, |s, e| {
        for i in (s..e).rev() {
            if c.skip(i) {
                continue;
            }
            let got = unsafe { std::ptr::read_volatile(c.w(i)) };
            if got != inv {
                out.push(Raw {
                    addr: c.addr(i),
                    expect: inv,
                    got,
                });
            }
            unsafe { std::ptr::write_volatile(c.w(i), c.fake(i, pat)) };
        }
    }) {
        return;
    }
    blocks(c.words, prog, |s, e| {
        for i in s..e {
            if c.skip(i) {
                continue;
            }
            let got = unsafe { std::ptr::read_volatile(c.w(i)) };
            if got != pat {
                out.push(Raw {
                    addr: c.addr(i),
                    expect: pat,
                    got,
                });
            }
        }
    });
}

// ---- the display --------------------------------------------------------
//
// Raw ANSI, no curses and no crate. The whole frame is built into one String
// and written in a single syscall from the cursor home position, which is what
// keeps it from flickering. Every row is drawn left-border-only and ends with
// erase-to-end-of-line, so nothing has to track the visible width of coloured
// text -- the single most common way a hand-rolled TUI goes wrong.

const ALT_ON: &str = "\x1b[?1049h\x1b[?25l";
const ALT_OFF: &str = "\x1b[?25h\x1b[?1049l";
const HOME: &str = "\x1b[H";
const EOL: &str = "\x1b[K";
const DIM: &str = "\x1b[2m";
const BOLD: &str = "\x1b[1m";
const RED: &str = "\x1b[31m";
const GREEN: &str = "\x1b[32m";
const YELLOW: &str = "\x1b[33m";
const CYAN: &str = "\x1b[36m";
const OFF: &str = "\x1b[0m";

fn term_size() -> (usize, usize) {
    let mut ws = Winsize::default();
    let ok = unsafe { ioctl(2, TIOCGWINSZ, &mut ws) } == 0;
    if ok && ws.col >= 48 && ws.row >= 16 {
        ((ws.col as usize).min(120), ws.row as usize)
    } else {
        (80, 24)
    }
}

fn hms(secs: f64) -> String {
    let s = secs as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
    } else {
        format!("{:02}:{:02}", s / 60, s % 60)
    }
}

fn gib(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= (1u64 << 40) as f64 {
        format!("{:.2} TiB", b / (1u64 << 40) as f64)
    } else if b >= (1u64 << 30) as f64 {
        format!("{:.1} GiB", b / (1u64 << 30) as f64)
    } else {
        format!("{:.0} MiB", b / (1u64 << 20) as f64)
    }
}

fn bytes_short(b: u64) -> String {
    if b >= 1 << 30 {
        format!("{} GiB", b >> 30)
    } else if b >= 1 << 20 {
        format!("{} MiB", b >> 20)
    } else {
        format!("{} KiB", b >> 10)
    }
}

/// A horizontal rule with an optional inline label.
fn hr(label: &str, w: usize) -> String {
    let mut s = String::new();
    s.push_str(DIM);
    if label.is_empty() {
        for _ in 0..w {
            s.push('\u{2500}');
        }
    } else {
        s.push_str("\u{2500}\u{2500}\u{2500}\u{2500} ");
        s.push_str(label);
        s.push(' ');
        let used = 6 + label.chars().count();
        for _ in used..w {
            s.push('\u{2500}');
        }
    }
    s.push_str(OFF);
    s.push_str(EOL);
    s.push('\n');
    s
}

/// `label` dim on the left, then the value. Two of these fit per row.
fn kv(label: &str, value: &str) -> String {
    format!("{DIM}{label:<13}{OFF}{value}")
}

fn render(o: &Opts, sh: &Shared, njobs: u32, jobname: &str, t0: std::time::Instant) -> String {
    let (w, h) = term_size();
    let mut f = String::with_capacity(8192);
    f.push_str(HOME);

    // ---- header
    let mode = if o.self_test {
        if o.inject > 0 {
            "self test, faults injected"
        } else {
            "self test"
        }
    } else if o.cached {
        "write-back"
    } else {
        "uncached"
    };
    f.push_str(&format!(
        "{BOLD}{CYAN}dimmhunt {VERSION}{OFF}{DIM} \u{2500} live DRAM fault hunt{OFF}  \
         {mode} \u{b7} {} thread(s){EOL}\n",
        o.threads.max(1)
    ));
    f.push_str(&hr("", w));

    // ---- what is being tested
    let (lo, hi) = (o.base, o.base + o.len);
    f.push_str(&format!(
        " {}{EOL}\n",
        kv(
            "window",
            &format!(
                "0x{lo:x} .. 0x{hi:x}   {}   {}",
                bytes_short(o.len),
                if o.self_test {
                    "heap (synthetic addresses)"
                } else {
                    "fenced, E820 Unusable"
                }
            )
        )
    ));
    let pass = sh.pass.load(Relaxed);
    let job = sh.job.load(Relaxed);
    f.push_str(&format!(
        " {}{EOL}\n",
        kv(
            "test",
            &format!(
                "{jobname}   {DIM}pass{OFF} {}/{}   {DIM}job{OFF} {}/{}",
                pass + 1,
                o.passes,
                job + 1,
                njobs
            )
        )
    ));
    let mbps = sh.mbps.load(Relaxed);
    let rate = if mbps >= 1000 {
        format!("{:.1} GB/s", mbps as f64 / 1000.0)
    } else if mbps > 0 {
        format!("{mbps} MB/s")
    } else {
        "measuring".to_string()
    };
    f.push_str(&format!(
        " {}{EOL}\n",
        kv(
            "rate",
            &format!(
                "{rate:<12} {DIM}elapsed{OFF} {}   {DIM}traffic{OFF} {}",
                hms(t0.elapsed().as_secs_f64()),
                gib(sh.bytes.load(Relaxed))
            )
        )
    ));

    // ---- progress over the whole run, not just this job
    let total_jobs = (o.passes as u64) * (njobs as u64);
    let done_jobs = (pass as u64) * (njobs as u64) + job as u64;
    let wt = sh.words_total.load(Relaxed).max(1);
    let frac_job = (sh.words.load(Relaxed) as f64 / wt as f64).min(1.0);
    let frac = ((done_jobs as f64 + frac_job) / total_jobs as f64).clamp(0.0, 1.0);
    let barw = w.saturating_sub(22).max(10);
    let filled = (frac * barw as f64).round() as usize;
    let mut bar = String::new();
    bar.push_str(GREEN);
    for _ in 0..filled {
        bar.push('\u{2588}');
    }
    bar.push_str(DIM);
    for _ in filled..barw {
        bar.push('\u{2591}');
    }
    bar.push_str(OFF);
    f.push_str(&format!(
        " {DIM}progress     {OFF}{bar} {:>4.0}%{EOL}\n",
        frac * 100.0
    ));

    // ---- fault map
    // Rows are whatever is left after the fixed panels, so the map grows into a
    // tall terminal instead of the attribution scrolling off.
    let map_w = w.saturating_sub(2).max(20);
    let fixed = 7 + 9; // header+progress block, attribution block
    let map_rows = h.saturating_sub(fixed).clamp(2, 16);
    let chars = map_w * map_rows;
    f.push_str(&hr(
        &format!(
            "fault map \u{b7} 1 char = {} \u{b7} \u{2591}1 \u{2592}2-4 \u{2593}5-9 \u{2588}10+",
            bytes_short((o.len / chars as u64).max(1))
        ),
        w,
    ));
    for row in 0..map_rows {
        f.push(' ');
        for col in 0..map_w {
            // Tile the cells proportionally across the characters available, so
            // the map always covers the whole window exactly once however the
            // terminal is sized. A fixed stride either overshoots -- leaving a
            // permanently blank tail -- or undershoots and hides faults.
            let j = row * map_w + col;
            let lo = j * MAP_CELLS / chars;
            let hi = (((j + 1) * MAP_CELLS) / chars).max(lo + 1).min(MAP_CELLS);
            let mut n = 0u32;
            for c in &sh.cells[lo..hi] {
                n += c.load(Relaxed);
            }
            let (ch, col) = match n {
                0 => ('\u{b7}', DIM),
                1 => ('\u{2591}', YELLOW),
                2..=4 => ('\u{2592}', YELLOW),
                5..=9 => ('\u{2593}', RED),
                _ => ('\u{2588}', RED),
            };
            f.push_str(col);
            f.push(ch);
            f.push_str(OFF);
        }
        f.push_str(EOL);
        f.push('\n');
    }

    // ---- attribution
    f.push_str(&hr("attribution", w));
    let mis = sh.miscompares.load(Relaxed);
    let dist = sh.distinct.load(Relaxed);
    let col = if mis > 0 { RED } else { GREEN };
    f.push_str(&format!(
        " {}{EOL}\n",
        kv(
            "miscompares",
            &format!("{col}{BOLD}{mis}{OFF}   {DIM}distinct cells{OFF} {dist}")
        )
    ));

    // Which data bits, and which byte lane. One bit in one lane is one DQ line.
    let mut bitlist = String::new();
    let mut nbits = 0;
    for (b, slot) in sh.bits.iter().enumerate() {
        let n = slot.load(Relaxed);
        if n > 0 {
            nbits += 1;
            if nbits <= 4 {
                if !bitlist.is_empty() {
                    bitlist.push(' ');
                }
                let _ = write!(bitlist, "bit{b}({n})");
            }
        }
    }
    if nbits > 4 {
        let _ = write!(bitlist, " +{} more", nbits - 4);
    }
    let mut lanelist = String::new();
    for (l, slot) in sh.lanes.iter().enumerate() {
        let n = slot.load(Relaxed);
        if n > 0 {
            if !lanelist.is_empty() {
                lanelist.push(' ');
            }
            let _ = write!(lanelist, "{l}({n})");
        }
    }
    if bitlist.is_empty() {
        bitlist.push_str("none");
    }
    if lanelist.is_empty() {
        lanelist.push_str("none");
    }
    f.push_str(&format!(
        " {}{EOL}\n",
        kv(
            "data bits",
            &format!("{bitlist:<24} {DIM}byte lane{OFF} {lanelist}")
        )
    ));
    f.push_str(&format!(
        " {}{EOL}\n",
        kv(
            "direction",
            &format!(
                "{DIM}wrote 1 read 0{OFF} 0x{:016x}  {DIM}wrote 0 read 1{OFF} 0x{:016x}",
                sh.lost_ones.load(Relaxed),
                sh.stuck_ones.load(Relaxed)
            )
        )
    ));

    // The channel split: the whole point of the exercise.
    let p0 = sh.phase[0].load(Relaxed) as u64;
    let p1 = sh.phase[1].load(Relaxed) as u64;
    let tot = (p0 + p1).max(1);
    f.push_str(&format!(
        " {}{EOL}\n",
        kv(
            "addr bit 6",
            &format!(
                "0: {p0} ({:.1}%)      1: {p1} ({:.1}%)",
                100.0 * p0 as f64 / tot as f64,
                100.0 * p1 as f64 / tot as f64
            )
        )
    ));

    // A verdict, but only one the numbers on screen actually support.
    let verdict = if mis == 0 {
        format!("{GREEN}nothing found yet \u{2014} a clean short run proves little{OFF}")
    } else if nbits == 1 && (p0 == 0 || p1 == 0) {
        format!(
            "{RED}{BOLD}one DQ line on a single channel{OFF} \u{2014} bit 6 = {}, \
             so one DIMM. --phase-bit 6 to confirm",
            if p0 == 0 { 1 } else { 0 }
        )
    } else if p0 == 0 || p1 == 0 {
        format!("{YELLOW}all faults on one channel{OFF} \u{2014} but {nbits} data bits, not one")
    } else {
        format!(
            "{YELLOW}faults on both channels{OFF} \u{2014} suspect the controller, \
             the board, or both sticks"
        )
    };
    f.push_str(&format!(" {}{EOL}\n", kv("verdict", &verdict)));
    f.push_str(&hr("", w));
    f.push_str(&format!(
        "{DIM} Ctrl-C stops the run and still prints the summary{OFF}{EOL}\n"
    ));
    f.push_str("\x1b[J");
    f
}

/// Dump 32-bit MMIO registers. Used to read the IMC's address-decode registers
/// out of MCHBAR so the channel interleave is read from the hardware rather
/// than assumed. Always uncached: these are device registers, not memory.
fn peek(base: u64, count: usize) {
    let memfile = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(O_SYNC)
        .open("/dev/mem")
    {
        Ok(f) => f,
        Err(e) => {
            eprintln!("dimmhunt: open /dev/mem failed: {e} (need root)");
            std::process::exit(1);
        }
    };
    let page = base & !0xFFF;
    let off = (base - page) as usize;
    let maplen = (off + count * 4 + 0xFFF) & !0xFFF;
    let p = unsafe {
        mmap(
            std::ptr::null_mut(),
            maplen,
            PROT_READ,
            MAP_SHARED,
            memfile.as_raw_fd(),
            page as i64,
        )
    };
    if p as isize == MAP_FAILED {
        eprintln!(
            "dimmhunt: mmap of 0x{:x} failed: {}",
            page,
            std::io::Error::last_os_error()
        );
        std::process::exit(1);
    }
    for i in 0..count {
        let a = base + (i as u64) * 4;
        let v = unsafe { std::ptr::read_volatile((p as usize + off + i * 4) as *const u32) };
        println!("  0x{:x} : 0x{:08x}", a, v);
    }
    unsafe { munmap(p, maplen) };
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "--version" || a == "-V") {
        println!("dimmhunt {VERSION}");
        return;
    }
    if args.len() >= 2 && args[0] == "--peek" {
        let base = parse_u64(&args[1]).unwrap_or_else(|| usage());
        let count = if args.len() >= 4 && args[2] == "--peek-count" {
            parse_u64(&args[3]).unwrap_or(1) as usize
        } else {
            1
        };
        peek(base, count);
        return;
    }

    let mut o = parse_args();

    // Catch Ctrl-C ourselves so a long run can be stopped without losing the
    // summary and, with --tui, without stranding the terminal in the alternate
    // screen with the cursor hidden.
    unsafe {
        signal(SIGINT, on_signal);
        signal(SIGTERM, on_signal);
    }

    if o.tui && unsafe { isatty(1) } == 0 && unsafe { isatty(2) } == 0 {
        eprintln!("dimmhunt: --tui needs a terminal; falling back to the scrolling log");
        o.tui = false;
    }

    let len = o.len as usize;

    // Self-test uses ordinary heap memory: no root, no /dev/mem, no fenced
    // window. `backing` keeps the allocation alive for as long as `p` is used.
    let mut backing: Vec<u64> = Vec::new();
    let mut memfile: Option<std::fs::File> = None;

    let p: *mut u8 = if o.self_test {
        backing = vec![0u64; len / 8];
        backing.as_mut_ptr() as *mut u8
    } else {
        // Without O_SYNC the kernel leaves the mapping write-back cacheable,
        // which gets us full DRAM bandwidth and real self-heating. With O_SYNC
        // it is uncached: every access is its own DRAM transaction, which is
        // thorough but roughly 50x slower and barely warms the chips.
        let mut oo = std::fs::OpenOptions::new();
        oo.read(true).write(true);
        if !o.cached {
            oo.custom_flags(O_SYNC);
        }
        let f = match oo.open("/dev/mem") {
            Ok(f) => f,
            Err(e) => {
                eprintln!("dimmhunt: open /dev/mem failed: {e} (need root)");
                std::process::exit(1);
            }
        };
        let fd = f.as_raw_fd();
        let p = unsafe {
            mmap(
                std::ptr::null_mut(),
                len,
                PROT_READ | PROT_WRITE,
                MAP_SHARED,
                fd,
                o.base as i64,
            )
        };
        if p as isize == MAP_FAILED {
            eprintln!(
                "dimmhunt: mmap of 0x{:x}+0x{:x} failed: {} \
                 (region is probably still System RAM -- fence it with memmap=..$..)",
                o.base,
                o.len,
                std::io::Error::last_os_error()
            );
            std::process::exit(1);
        }
        memfile = Some(f);
        p
    };

    let nthreads = o.threads.max(1);

    // One weak cell per this many words, over the bit-6-set half of the window.
    let inject_every = match o.inject {
        0 => 0,
        n => ((len as u64 / 8 / 2) / n).max(1),
    };

    if o.tui {
        // Nothing may scroll past the display, so the preamble is skipped: the
        // frame itself shows the window, the mode and the thread count.
        let mut out = std::io::stderr();
        let _ = out.write_all(ALT_ON.as_bytes());
        let _ = out.flush();
    } else if o.self_test {
        eprintln!(
            "dimmhunt: SELF TEST on {} MiB of heap at va {:p} [{} thread(s)] -- \
             addresses below are synthetic, not physical",
            o.len >> 20,
            p,
            nthreads
        );
        if o.inject > 0 {
            eprintln!(
                "dimmhunt: injecting ~{} weak cells (bit 3, lane 0, addr bit 6 = 1), \
                 1 per {} words of that half",
                o.inject, inject_every
            );
        }
    } else {
        eprintln!(
            "dimmhunt: mapped phys 0x{:x}-0x{:x} ({} MiB) at va {:p}  [{}, {} thread(s)]",
            o.base,
            o.base + o.len,
            o.len >> 20,
            p,
            if o.cached { "write-back" } else { "uncached" },
            nthreads
        );
    }

    // Split into disjoint, 4 KiB-aligned chunks, one per thread.
    let total_words = len / 8;
    let per = ((total_words / nthreads) / 512) * 512;
    let mut chunks: Vec<Chunk> = Vec::new();
    if per == 0 {
        chunks.push(Chunk {
            va: p as usize,
            phys: o.base,
            words: total_words,
            filter_bit: o.phase_bit,
            filter_val: o.phase_val,
            inject_every,
        });
    } else {
        let mut start = 0usize;
        for t in 0..nthreads {
            let w = if t == nthreads - 1 {
                total_words - start
            } else {
                per
            };
            chunks.push(Chunk {
                va: p as usize + start * 8,
                phys: o.base + (start as u64) * 8,
                words: w,
                filter_bit: o.phase_bit,
                filter_val: o.phase_val,
                inject_every,
            });
            start += w;
        }
    }
    if o.phase_bit >= 0 && !o.tui {
        eprintln!(
            "dimmhunt: traffic confined to addresses with bit {} == {}",
            o.phase_bit, o.phase_val
        );
    }

    let mut fails: BTreeMap<u64, Fail> = BTreeMap::new();
    let mut total_miscompares: u64 = 0;
    let mut truncated = false;
    let mut bytes_moved: u64 = 0;
    let t_start = std::time::Instant::now();

    // One "job" is a named test applied to every chunk in parallel.
    let mut jobs: Vec<(String, u64, u8)> = Vec::new();
    for &pat in &o.patterns {
        if o.movinv {
            jobs.push((format!("movinv 0x{pat:016x}"), pat, 2));
        } else {
            jobs.push((format!("solid  0x{pat:016x}"), pat, 0));
        }
    }
    if o.walk {
        jobs.push(("addr-in-addr".to_string(), 0, 1));
    }

    let sh = Shared::new();
    let njobs = jobs.len() as u32;

    'run: for pass in 0..o.passes {
        for (ji, (name, pat, kind)) in jobs.iter().enumerate() {
            let t0 = std::time::Instant::now();
            let sweeps: u64 = if *kind == 2 { 6 } else { 2 };
            sh.pass.store(pass, Relaxed);
            sh.job.store(ji as u32, Relaxed);
            sh.words.store(0, Relaxed);
            sh.words_total
                .store((total_words as u64) * sweeps_visited(*kind), Relaxed);

            let results: Vec<Vec<Raw>> = std::thread::scope(|s| {
                let mut hs = Vec::new();
                for c in &chunks {
                    let c = *c;
                    let kind = *kind;
                    let pat = *pat;
                    let sh = &sh;
                    hs.push(s.spawn(move || {
                        let mut out = Vec::new();
                        match kind {
                            0 => test_solid(c, pat, &mut out, sh),
                            1 => test_walk(c, &mut out, sh),
                            _ => test_movinv(c, pat, &mut out, sh),
                        }
                        out
                    }));
                }
                // The display runs in the same scope as the workers, so it can
                // borrow the shared state and stops the moment they are done.
                if o.tui {
                    let sh = &sh;
                    let o = &o;
                    let name = name.clone();
                    s.spawn(move || {
                        let mut err = std::io::stderr();
                        while !sh.done.load(Relaxed) {
                            let frame = render(o, sh, njobs, &name, t_start);
                            let _ = err.write_all(frame.as_bytes());
                            let _ = err.flush();
                            std::thread::sleep(std::time::Duration::from_millis(120));
                        }
                    });
                }
                let got: Vec<Vec<Raw>> = hs.into_iter().map(|h| h.join().unwrap()).collect();
                sh.done.store(true, Relaxed);
                got
            });
            sh.done.store(false, Relaxed);

            // Bytes of DRAM traffic: solid/walk do 1 write + 1 read sweep,
            // moving inversions do 3 write + 3 read sweeps.
            // Phase filtering touches only half the words, so only half the
            // bytes move. Account for that or the MB/s figure lies.
            let eff_len = if o.phase_bit >= 0 { o.len / 2 } else { o.len };
            bytes_moved += eff_len * sweeps;

            let mut bad_this = 0u64;
            for r in results.iter().flatten() {
                total_miscompares += 1;
                bad_this += 1;
                sh.note(o.base, o.len, r);
                if !o.quiet && !o.tui && bad_this <= 64 {
                    println!(
                        "FAIL pass={} test={} phys=0x{:x} expect=0x{:016x} got=0x{:016x} xor=0x{:016x}",
                        pass,
                        name,
                        r.addr,
                        r.expect,
                        r.got,
                        r.expect ^ r.got
                    );
                }
                let xor = r.expect ^ r.got;
                if fails.len() >= o.max_record && !fails.contains_key(&r.addr) {
                    truncated = true;
                    continue;
                }
                let e = fails.entry(r.addr).or_insert(Fail {
                    xor: 0,
                    lost_ones: 0,
                    stuck_ones: 0,
                    hits: 0,
                });
                e.xor |= xor;
                e.lost_ones |= r.expect & !r.got;
                e.stuck_ones |= !r.expect & r.got;
                e.hits += 1;
            }
            let secs = t0.elapsed().as_secs_f64();
            let mbps = (eff_len * sweeps) as f64 / secs / 1e6;
            sh.mbps.store(mbps as u64, Relaxed);
            sh.bytes.store(bytes_moved, Relaxed);
            sh.distinct.store(fails.len() as u64, Relaxed);
            if !o.tui {
                eprintln!(
                    "  pass {} {}: {} miscompares  [{:.0} MB/s]",
                    pass, name, bad_this, mbps
                );
            }
            if ABORT.load(Relaxed) {
                break 'run;
            }
        }
    }

    // One last frame, so the screen the run ends on reflects the final state
    // rather than whatever the display happened to catch 120 ms earlier.
    if o.tui {
        let mut err = std::io::stderr();
        let last = jobs.last().map(|j| j.0.clone()).unwrap_or_default();
        let _ = err.write_all(render(&o, &sh, njobs, &last, t_start).as_bytes());
        let _ = err.write_all(ALT_OFF.as_bytes());
        let _ = err.flush();
    }

    let elapsed = t_start.elapsed().as_secs_f64();
    let stopped = ABORT.load(Relaxed);
    eprintln!(
        "dimmhunt: {:.1} GiB of DRAM traffic in {:.1}s ({:.0} MB/s aggregate){}",
        bytes_moved as f64 / (1u64 << 30) as f64,
        elapsed,
        bytes_moved as f64 / elapsed / 1e6,
        if stopped {
            " -- STOPPED EARLY on signal, counts are a lower bound"
        } else {
            ""
        }
    );

    if !o.self_test {
        unsafe { munmap(p, len) };
    }
    drop(memfile);
    drop(backing);

    summarize(&o, &fails, total_miscompares, truncated);

    // Self-test is a pass/fail check, so give it an exit code.
    if o.self_test && o.inject == 0 {
        // Healthy heap RAM must produce no miscompares at all.
        if total_miscompares == 0 {
            eprintln!("dimmhunt: self test PASSED (0 miscompares)");
        } else {
            eprintln!(
                "dimmhunt: self test FAILED -- {total_miscompares} miscompares in heap memory. \
                 Either this machine's RAM is bad, or dimmhunt is."
            );
            std::process::exit(1);
        }
    } else if o.self_test {
        // With a synthesized fault the question is the opposite one: did the
        // detector find it, and did it describe it correctly? The injected
        // fault is bit 3 only, byte lane 0 only, lost ones only, and every
        // address has bit 6 set -- so anything else is a real defect here.
        let mut why: Vec<String> = Vec::new();
        if fails.is_empty() {
            why.push("found nothing".into());
        }
        let mut xor_union = 0u64;
        let mut stuck_union = 0u64;
        let mut off_phase = 0usize;
        for (a, f) in fails.iter() {
            xor_union |= f.xor;
            stuck_union |= f.stuck_ones;
            if (a >> 6) & 1 != 1 {
                off_phase += 1;
            }
        }
        if !fails.is_empty() && xor_union != 0x08 {
            why.push(format!(
                "failing bits were 0x{xor_union:016x}, expected 0x08"
            ));
        }
        if stuck_union != 0 {
            why.push(format!(
                "reported stuck-high bits 0x{stuck_union:016x}, expected none"
            ));
        }
        if off_phase > 0 {
            why.push(format!(
                "{off_phase} of {} failing addresses had bit 6 clear",
                fails.len()
            ));
        }
        if why.is_empty() {
            eprintln!(
                "dimmhunt: injected-fault self test PASSED -- found {} of ~{} synthesized \
                 cells, all bit 3 / lane 0 / addr bit 6 = 1, all losing ones",
                fails.len(),
                o.inject
            );
        } else {
            eprintln!(
                "dimmhunt: injected-fault self test FAILED -- {}",
                why.join("; ")
            );
            std::process::exit(1);
        }
    }
    if stopped {
        std::process::exit(130);
    }
}

fn summarize(o: &Opts, fails: &BTreeMap<u64, Fail>, total: u64, truncated: bool) {
    println!("\n======== dimmhunt summary ========");
    println!(
        "window            : 0x{:x}-0x{:x} ({} MiB)",
        o.base,
        o.base + o.len,
        o.len >> 20
    );
    println!("passes            : {}", o.passes);
    println!("total miscompares : {}", total);
    println!(
        "distinct addresses: {}{}",
        fails.len(),
        if truncated { " (TRUNCATED)" } else { "" }
    );

    if fails.is_empty() {
        println!("\nNo faults observed in this window.");
        return;
    }

    // ---- data-bit analysis -------------------------------------------------
    let mut bit_hist = [0u64; 64];
    let mut lane_hist = [0u64; 8];
    let mut all_xor = 0u64;
    let mut common_xor = u64::MAX;
    let mut any_lost = 0u64;
    let mut any_stuck = 0u64;
    for f in fails.values() {
        all_xor |= f.xor;
        common_xor &= f.xor;
        any_lost |= f.lost_ones;
        any_stuck |= f.stuck_ones;
        for b in 0..64 {
            if (f.xor >> b) & 1 == 1 {
                bit_hist[b] += 1;
                lane_hist[b / 8] += 1;
            }
        }
    }
    println!("\n-- failing data bits --");
    println!("union of xor      : 0x{:016x}", all_xor);
    println!("common to all     : 0x{:016x}", common_xor);
    println!("wrote 1 read 0    : 0x{:016x}", any_lost);
    println!("wrote 0 read 1    : 0x{:016x}", any_stuck);
    let mut s = String::new();
    for (b, n) in bit_hist.iter().enumerate() {
        if *n > 0 {
            let _ = write!(s, " bit{}={}", b, n);
        }
    }
    println!("bit histogram     :{}", s);
    let mut s = String::new();
    for (l, n) in lane_hist.iter().enumerate() {
        if *n > 0 {
            let _ = write!(s, " byte{}={}", l, n);
        }
    }
    println!("byte lane (DQ)    :{}", s);

    // ---- address-bit analysis ---------------------------------------------
    // Bits that are identical across every failing address are the strongest
    // signal available: a dual-channel interleave that puts all faults on one
    // channel will pin the channel-select bit to a single value.
    let mut and_addr = u64::MAX;
    let mut or_addr = 0u64;
    for &a in fails.keys() {
        and_addr &= a;
        or_addr |= a;
    }
    let constant_ones = and_addr;
    let constant_zeros = !or_addr;
    println!("\n-- failing address structure --");
    println!("lowest  address   : 0x{:x}", fails.keys().next().unwrap());
    println!(
        "highest address   : 0x{:x}",
        fails.keys().next_back().unwrap()
    );
    println!("always-1 addr bits: 0x{:016x}", constant_ones);
    println!("always-0 addr bits: 0x{:016x}", constant_zeros);
    let mut s = String::new();
    for b in 0..40 {
        let one = (constant_ones >> b) & 1 == 1;
        let zero = (constant_zeros >> b) & 1 == 1;
        if one {
            let _ = write!(s, " a{}=1", b);
        } else if zero {
            let _ = write!(s, " a{}=0", b);
        }
    }
    println!("pinned addr bits  :{}", s);

    // Distribution over the candidate channel-select bits. On Skylake/Coffee
    // Lake client, bit 6 selects the channel (possibly XOR-hashed with higher
    // bits); bits 7..13 are shown so a hash shows up as a skew too.
    println!("\n-- candidate channel-select bits (want a 100/0 split) --");
    for b in [6usize, 7, 8, 9, 10, 11, 12, 13, 16, 17] {
        let mut zero = 0u64;
        let mut one = 0u64;
        for &a in fails.keys() {
            if (a >> b) & 1 == 1 {
                one += 1
            } else {
                zero += 1
            }
        }
        let tot = (zero + one) as f64;
        println!(
            "  addr bit {:<2} : 0={:<8} 1={:<8}  ({:.1}% / {:.1}%)",
            b,
            zero,
            one,
            100.0 * zero as f64 / tot,
            100.0 * one as f64 / tot
        );
    }

    // Hashed variants: bit6 XOR bitN. If the IMC hashes, one of these is the
    // clean split instead of bit 6 alone.
    println!("\n-- hashed channel candidates (bit6 XOR bitN) --");
    for b in [7usize, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20] {
        let mut zero = 0u64;
        let mut one = 0u64;
        for &a in fails.keys() {
            if ((a >> 6) ^ (a >> b)) & 1 == 1 {
                one += 1
            } else {
                zero += 1
            }
        }
        let tot = (zero + one) as f64;
        let pct0 = 100.0 * zero as f64 / tot;
        if !(1.0..=99.0).contains(&pct0) {
            println!(
                "  bit6^bit{:<2} : 0={:<8} 1={:<8}  ({:.1}% / {:.1}%)  <== clean split",
                b,
                zero,
                one,
                pct0,
                100.0 - pct0
            );
        }
    }

    // ---- cache-line offset distribution -----------------------------------
    // A channel interleave at cache-line granularity makes only some 8-byte
    // offsets within each 64-byte line eligible to fail.
    println!("\n-- offset within 64-byte cache line --");
    let mut off_hist = [0u64; 8];
    for &a in fails.keys() {
        off_hist[((a & 0x3F) / 8) as usize] += 1;
    }
    for (i, c) in off_hist.iter().enumerate() {
        println!("  +{:<2} : {}", i * 8, c);
    }

    // ---- contiguity --------------------------------------------------------
    // Contiguous runs tell interleave granularity apart from a whole-rank fault.
    let keys: Vec<u64> = fails.keys().copied().collect();
    let mut runs: Vec<u64> = Vec::new();
    let mut run = 1u64;
    for w in keys.windows(2) {
        if w[1] == w[0] + 8 {
            run += 1;
        } else {
            runs.push(run);
            run = 1;
        }
    }
    runs.push(run);
    let longest = runs.iter().copied().max().unwrap_or(0);
    let mut run_hist: BTreeMap<u64, u64> = BTreeMap::new();
    for r in &runs {
        *run_hist.entry(*r).or_insert(0) += 1;
    }
    println!("\n-- contiguity of failing words (8B each) --");
    println!("runs              : {}", runs.len());
    println!(
        "longest run       : {} words ({} bytes)",
        longest,
        longest * 8
    );
    let mut s = String::new();
    for (len, n) in run_hist.iter().take(12) {
        let _ = write!(s, " {}w x{}", len, n);
    }
    println!("run histogram     :{}", s);

    // Gaps between runs: a 64-byte stride means cache-line interleave.
    let mut gap_hist: BTreeMap<u64, u64> = BTreeMap::new();
    for w in keys.windows(2) {
        let g = w[1] - w[0];
        if g > 8 {
            *gap_hist.entry(g).or_insert(0) += 1;
        }
    }
    println!("\n-- gaps between failing words --");
    let mut gaps: Vec<(u64, u64)> = gap_hist.into_iter().collect();
    gaps.sort_by_key(|g| std::cmp::Reverse(g.1));
    for (g, n) in gaps.iter().take(10) {
        println!("  gap 0x{:<6x} ({:>8} B) : {} times", g, g, n);
    }

    println!("\n-- first 32 failing addresses --");
    for (a, f) in fails.iter().take(32) {
        println!(
            "  0x{:x}  xor=0x{:016x} lost1=0x{:016x} stuck1=0x{:016x} hits={}",
            a, f.xor, f.lost_ones, f.stuck_ones, f.hits
        );
    }
}
