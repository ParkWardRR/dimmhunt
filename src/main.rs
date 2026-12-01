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

const VERSION: &str = "0.1.0";

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;

const O_SYNC: i32 = 0o4010000;
const PROT_READ: i32 = 1;
const PROT_WRITE: i32 = 2;
const MAP_SHARED: i32 = 1;
const MAP_FAILED: isize = -1;

unsafe extern "C" {
    fn mmap(addr: *mut u8, len: usize, prot: i32, flags: i32, fd: i32, off: i64) -> *mut u8;
    fn munmap(addr: *mut u8, len: usize) -> i32;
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
                [--cached] [--movinv] [--threads N] [--walk]
                [--phase-bit N --phase-val V] [--max-record N] [--quiet]
       dimmhunt --peek <phys> [--peek-count N]
       dimmhunt --self-test [--len <bytes>] [--threads N] [--passes N]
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
  --self-test   run the full test and summary pipeline against ordinary heap
                memory (default 16 MiB): no root, no /dev/mem, no fenced
                window. Exits non-zero if anything miscompares.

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
}

/// Solid-pattern test: fill the whole chunk, then verify in a second sweep so
/// the data has to survive the entire write phase.
fn test_solid(c: Chunk, pat: u64, out: &mut Vec<Raw>) {
    for i in 0..c.words {
        if c.skip(i) {
            continue;
        }
        unsafe { std::ptr::write_volatile(c.w(i), pat) };
    }
    for i in 0..c.words {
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
}

/// Address-in-address: catches aliasing and decode faults that a uniform
/// pattern cannot see.
fn test_walk(c: Chunk, out: &mut Vec<Raw>) {
    for i in 0..c.words {
        if c.skip(i) {
            continue;
        }
        unsafe { std::ptr::write_volatile(c.w(i), c.addr(i)) };
    }
    for i in 0..c.words {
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
}

/// Moving inversions, the workhorse of memtest-style testing. Ascending fill,
/// ascending verify-and-invert, descending verify-and-invert, ascending verify.
/// The direction changes are what expose cells that are disturbed by activity
/// on neighbouring rows.
fn test_movinv(c: Chunk, pat: u64, out: &mut Vec<Raw>) {
    let inv = !pat;
    for i in 0..c.words {
        if c.skip(i) {
            continue;
        }
        unsafe { std::ptr::write_volatile(c.w(i), pat) };
    }
    for i in 0..c.words {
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
        unsafe { std::ptr::write_volatile(c.w(i), inv) };
    }
    for i in (0..c.words).rev() {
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
        unsafe { std::ptr::write_volatile(c.w(i), pat) };
    }
    for i in 0..c.words {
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

    let o = parse_args();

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
    if o.self_test {
        eprintln!(
            "dimmhunt: SELF TEST on {} MiB of heap at va {:p} [{} thread(s)] -- \
             addresses below are synthetic, not physical",
            o.len >> 20,
            p,
            nthreads
        );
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
            });
            start += w;
        }
    }
    if o.phase_bit >= 0 {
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

    for pass in 0..o.passes {
        for (name, pat, kind) in &jobs {
            let t0 = std::time::Instant::now();
            let results: Vec<Vec<Raw>> = std::thread::scope(|s| {
                let mut hs = Vec::new();
                for c in &chunks {
                    let c = *c;
                    let kind = *kind;
                    let pat = *pat;
                    hs.push(s.spawn(move || {
                        let mut out = Vec::new();
                        match kind {
                            0 => test_solid(c, pat, &mut out),
                            1 => test_walk(c, &mut out),
                            _ => test_movinv(c, pat, &mut out),
                        }
                        out
                    }));
                }
                hs.into_iter().map(|h| h.join().unwrap()).collect()
            });

            // Bytes of DRAM traffic: solid/walk do 1 write + 1 read sweep,
            // moving inversions do 3 write + 3 read sweeps.
            let sweeps: u64 = if *kind == 2 { 6 } else { 2 };
            // Phase filtering touches only half the words, so only half the
            // bytes move. Account for that or the MB/s figure lies.
            let eff_len = if o.phase_bit >= 0 { o.len / 2 } else { o.len };
            bytes_moved += eff_len * sweeps;

            let mut bad_this = 0u64;
            for r in results.iter().flatten() {
                total_miscompares += 1;
                bad_this += 1;
                if !o.quiet && bad_this <= 64 {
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
            eprintln!(
                "  pass {} {}: {} miscompares  [{:.0} MB/s]",
                pass,
                name,
                bad_this,
                (eff_len * sweeps) as f64 / secs / 1e6
            );
        }
    }

    let elapsed = t_start.elapsed().as_secs_f64();
    eprintln!(
        "dimmhunt: {:.1} GiB of DRAM traffic in {:.1}s ({:.0} MB/s aggregate)",
        bytes_moved as f64 / (1u64 << 30) as f64,
        elapsed,
        bytes_moved as f64 / elapsed / 1e6
    );

    if !o.self_test {
        unsafe { munmap(p, len) };
    }
    drop(memfile);
    drop(backing);

    summarize(&o, &fails, total_miscompares, truncated);

    // Self-test is a pass/fail check, so give it an exit code: healthy heap RAM
    // must produce no miscompares at all.
    if o.self_test {
        if total_miscompares == 0 {
            eprintln!("dimmhunt: self test PASSED (0 miscompares)");
        } else {
            eprintln!(
                "dimmhunt: self test FAILED -- {total_miscompares} miscompares in heap memory. \
                 Either this machine's RAM is bad, or dimmhunt is."
            );
            std::process::exit(1);
        }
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
