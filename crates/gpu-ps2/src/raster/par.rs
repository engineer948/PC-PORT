// SPDX-License-Identifier: GPL-3.0-or-later
//! Band-parallel drawing (D120): bit-identical to drawing the primitives
//! one by one.
//!
//! While the GS consumes a batch of GIF data ([`crate::Gs::gif_qwords`]),
//! kicked primitives are set up at once ([`super::setup`], so counters and
//! register reads happen in order) and collected in a *segment*. A segment
//! is cut into 16-row stripes; the GS thread and the pool workers take
//! stripes one at a time from a shared counter and draw the rows of every
//! primitive of the segment that fall in the stripe, in primitive order.
//! That gives exactly the serial result when
//!
//! 1. every VRAM word a primitive writes (frame or Z) is only reachable
//!    from one stripe: each *surface* (a frame or Z buffer, identified by its
//!    [`Locator`]) is used inside a rectangle where its address mapping is
//!    injective per pixel group (no x beyond the row of pages, fewer than
//!    512 pages, so no wrap-around), and pixels sharing a word lie in one
//!    GS block (8 or 16 rows, aligned), i.e. one stripe;
//! 2. different surfaces of a segment occupy disjoint VRAM pages (so a word
//!    has one surface and therefore one stripe);
//! 3. no texture of the segment reads a page any surface of it writes
//!    (texels are then constant for the whole segment). Each primitive with
//!    an indexed texture keeps a snapshot of the CLUT it was kicked with; a
//!    CLUT load only ends the segment when it reads a written page, and
//!    transfers and local copies always end it.
//!
//! Then every word sees the same sequence of read-modify-writes as in the
//! serial renderer, by the same code ([`super::draw`] with a row filter).
//! A primitive that would break a rule ends the segment; one that breaks a
//! rule on its own (e.g. sampling its own frame buffer) is drawn alone,
//! serially. Pages are a conservative over-approximation, never too small.
//!
//! The workers are a small persistent pool of std threads ([`run_shared`]).
//! Stripes are handed out dynamically, so a worker the OS does not run in
//! time only delays the stripe it holds; workers that wake after the last
//! stripe was taken do not join at all.

use super::{atomic_view, ceil_px, draw, Job, Mem, Rows, Shape, Tex, STRIPE_LOG};
use crate::mem::{Locator, VRAM_WORDS};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Condvar, Mutex, MutexGuard, TryLockError};

/// GS pages (2048 words) in VRAM.
const PAGES: u32 = (VRAM_WORDS / 2048) as u32;

/// Segments with less estimated work (pixels) are drawn serially: waking
/// the workers costs more than it saves.
pub(crate) const MIN_PARALLEL_WORK: u64 = 4096;

/// Most distinct surfaces in one segment (frame + Z are 2).
const MAX_SURFACES: usize = 4;

/// A set of VRAM pages.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
struct PageSet([u64; PAGES as usize / 64]);

impl PageSet {
    const ALL: PageSet = PageSet([u64::MAX; PAGES as usize / 64]);

    /// Adds every page that holds a word of base + first·2048 ..
    /// base + (last + 1)·2048 (modulo VRAM).
    fn add_span(&mut self, base: u32, first: u32, last: u32) {
        let n = (last - first) as u64 + 1 + u64::from(base & 2047 != 0);
        if n >= PAGES as u64 {
            *self = PageSet::ALL;
            return;
        }
        let start = (base >> 11) as u64 + first as u64;
        for i in 0..n {
            let p = ((start + i) % PAGES as u64) as usize;
            self.0[p / 64] |= 1 << (p % 64);
        }
    }

    fn intersects(&self, o: &PageSet) -> bool {
        self.0.iter().zip(&o.0).any(|(a, b)| a & b != 0)
    }

    fn union(&mut self, o: &PageSet) {
        for (a, b) in self.0.iter_mut().zip(&o.0) {
            *a |= b;
        }
    }
}

/// Inclusive pixel rectangle x0, y0, x1, y1 (all in 0..2048).
type Rect = (u32, u32, u32, u32);

/// The pages a surface occupies inside `r`, `None` if its mapping is not
/// injective there (rule 1): pixels at x ≥ the row of pages alias the next
/// row, and 512 or more pages wrap around VRAM. Pages between the first
/// and the last pixel's page are all included (superset).
fn write_pages(loc: &Locator, r: Rect) -> Option<PageSet> {
    if r.2 >= loc.row_width() {
        return None;
    }
    let (p0, p1) = (loc.page_of(r.0, r.1), loc.page_of(r.2, r.3));
    if p1 - p0 >= PAGES {
        return None;
    }
    let mut s = PageSet::default();
    s.add_span(loc.base(), p0, p1);
    Some(s)
}

/// Largest wrapped texel coordinate for one axis (CLAMP mode, size,
/// region MIN/MAX): `wrap` never leaves 0..=this, see `super::wrap`.
fn max_coord(mode: u64, size: i32, lo: i32, hi: i32) -> u32 {
    (match mode {
        0 | 1 => size - 1,
        2 => hi,
        _ => lo | hi,
    }) as u32
}

/// Every page a texture can read: texel coordinates are wrapped into
/// 0..=umax × 0..=vmax (all < 2048, so the `& 0x7FF` of `texel_wrapped`
/// changes nothing), and the page number grows with x and y.
fn read_pages(tx: &Tex) -> PageSet {
    let umax = max_coord(tx.wms, tx.w, tx.minu, tx.maxu);
    let vmax = max_coord(tx.wmt, tx.h, tx.minv, tx.maxv);
    let mut s = PageSet::default();
    s.add_span(tx.loc.base(), 0, tx.loc.page_of(umax, vmax));
    s
}

/// The pixels a job can write (clipped to its scissor), `None` if none.
/// Each shape only plots inside these bounds (see the `*_job` functions).
fn bounds(job: &Job) -> Option<Rect> {
    let px = |c: i32| (c + 8) >> 4;
    let (x0, y0, x1, y1) = match job.shape {
        Shape::Point(a) => (px(a.x), px(a.y), px(a.x), px(a.y)),
        Shape::Line(a, b, _) => {
            let (ax, ay, bx, by) = (px(a.x), px(a.y), px(b.x), px(b.y));
            (ax.min(bx), ay.min(by), ax.max(bx), ay.max(by))
        }
        Shape::Sprite(a, b) => (
            ceil_px(a.x.min(b.x)),
            ceil_px(a.y.min(b.y)),
            ceil_px(a.x.max(b.x)) - 1,
            ceil_px(a.y.max(b.y)) - 1,
        ),
        Shape::Triangle(v, _) => {
            let (xs, ys) = (v.map(|p| p.x), v.map(|p| p.y));
            (
                ceil_px(*xs.iter().min().unwrap()),
                ceil_px(*ys.iter().min().unwrap()),
                ceil_px(*xs.iter().max().unwrap()) - 1,
                ceil_px(*ys.iter().max().unwrap()) - 1,
            )
        }
    };
    let sc = job.t.sc;
    let (x0, x1) = (x0.max(sc.0).max(0), x1.min(sc.1));
    let (y0, y1) = (y0.max(sc.2).max(0), y1.min(sc.3));
    (x0 <= x1 && y0 <= y1).then_some((x0 as u32, y0 as u32, x1 as u32, y1 as u32))
}

/// Estimated pixels of a job (for [`MIN_PARALLEL_WORK`] only).
fn work(job: &Job, r: Rect) -> u64 {
    let (w, h) = ((r.2 - r.0 + 1) as u64, (r.3 - r.1 + 1) as u64);
    match job.shape {
        Shape::Point(_) => 1,
        Shape::Line(..) => w.max(h),
        Shape::Sprite(..) => w * h,
        Shape::Triangle(..) => (w * h).div_ceil(2),
    }
}

#[derive(Clone, Copy)]
struct Surface {
    loc: Locator,
    rect: Rect,
    pages: PageSet,
}

/// What a segment writes and reads (rules 1-3).
#[derive(Clone, Copy, Default)]
struct Footprint {
    surf: [Option<Surface>; MAX_SURFACES],
    written: PageSet,
    read: PageSet,
}

impl Footprint {
    /// Adds a write of surface `loc` inside `r`; false if a rule breaks.
    fn add_surface(&mut self, loc: Locator, r: Rect) -> bool {
        let same = self
            .surf
            .iter()
            .position(|s| s.is_some_and(|s| s.loc.same_as(&loc)));
        if let Some(i) = same {
            let s = self.surf[i].unwrap();
            if r.0 >= s.rect.0 && r.1 >= s.rect.1 && r.2 <= s.rect.2 && r.3 <= s.rect.3 {
                return true;
            }
            let u = (
                r.0.min(s.rect.0),
                r.1.min(s.rect.1),
                r.2.max(s.rect.2),
                r.3.max(s.rect.3),
            );
            let Some(pages) = write_pages(&loc, u) else {
                return false;
            };
            let mut others = PageSet::default();
            for (k, o) in self.surf.iter().enumerate() {
                if let (true, Some(o)) = (k != i, o) {
                    others.union(&o.pages);
                }
            }
            if pages.intersects(&others) || pages.intersects(&self.read) {
                return false;
            }
            self.surf[i] = Some(Surface {
                loc,
                rect: u,
                pages,
            });
            others.union(&pages);
            self.written = others;
            return true;
        }
        let Some(slot) = self.surf.iter().position(Option::is_none) else {
            return false;
        };
        let Some(pages) = write_pages(&loc, r) else {
            return false;
        };
        if pages.intersects(&self.written) || pages.intersects(&self.read) {
            return false;
        }
        self.surf[slot] = Some(Surface {
            loc,
            rect: r,
            pages,
        });
        self.written.union(&pages);
        true
    }

    /// Adds texture reads of `pages`; false if a surface writes one.
    fn add_read(&mut self, pages: &PageSet) -> bool {
        if pages.intersects(&self.written) {
            return false;
        }
        self.read.union(pages);
        true
    }
}

/// Counters of the band renderer (tests and tuning).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BandStats {
    /// Segments drawn by several workers.
    pub parallel: u64,
    /// Segments drawn serially (too little work).
    pub serial: u64,
    /// Segments ended because the next primitive could not join them.
    pub conflicts: u64,
    /// Primitives drawn alone (breaking a rule on their own).
    pub alone: u64,
}

/// No CLUT snapshot (the primitive does not use an indexed texture).
const NO_CLUT: u32 = u32::MAX;

/// Stripes in the 2048-row coordinate space.
const STRIPES: usize = 2048 >> STRIPE_LOG;

/// A queued primitive: the job, the pixels it can write and its CLUT
/// snapshot ([`NO_CLUT`] or an index into [`Bands::cluts`]).
#[derive(Clone, Copy)]
struct Pending {
    job: Job,
    rect: Rect,
    clut: u32,
}

/// The pending segment of a [`crate::Gs`] and its drawing settings.
#[derive(Clone, Default)]
pub(crate) struct Bands {
    /// Workers per segment (1 = the serial renderer, nothing deferred).
    pub(crate) threads: u32,
    /// Least estimated work for drawing a segment in parallel.
    pub(crate) min_work: u64,
    /// Test mode: draw the stripes of a segment one after another, bottom
    /// stripe first (a deterministic worst case for any dependency between
    /// stripes).
    pub(crate) reversed: bool,
    pub(crate) stats: BandStats,
    /// Collect kicked primitives instead of drawing them at once (only
    /// inside [`crate::Gs::gif_qwords`], which flushes before returning).
    pub(crate) defer: bool,
    jobs: Vec<Pending>,
    fp: Footprint,
    work: u64,
    /// Pages of the last texture seen (texture state rarely changes).
    tex_cache: Option<(Tex, PageSet)>,
    /// CLUT snapshots of the segment, 512 entries each.
    cluts: Vec<u32>,
    /// The snapshot equal to the GS CLUT now, if one was taken.
    clut_now: Option<u32>,
    /// Indices of the jobs touching each stripe (reused buffers).
    bins: Vec<Vec<u32>>,
}

impl std::fmt::Debug for Bands {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Bands")
            .field("threads", &self.threads)
            .field("pending", &self.jobs.len())
            .finish()
    }
}

/// Drawing settings, not GS state: two `Gs` with nothing pending are equal
/// whatever their thread counts.
impl PartialEq for Bands {
    fn eq(&self, other: &Self) -> bool {
        self.jobs.is_empty() && other.jobs.is_empty()
    }
}
impl Eq for Bands {}

fn same_tex(a: &Tex, b: &Tex) -> bool {
    a.loc.same_as(&b.loc)
        && (a.w, a.h, a.wms, a.wmt, a.minu, a.maxu, a.minv, a.maxv)
            == (b.w, b.h, b.wms, b.wmt, b.minu, b.maxu, b.minv, b.maxv)
}

impl Bands {
    pub(crate) fn new(threads: u32) -> Bands {
        Bands {
            threads: threads.max(1),
            min_work: MIN_PARALLEL_WORK,
            ..Bands::default()
        }
    }

    /// Whether primitives are waiting to be drawn.
    pub(crate) fn pending(&self) -> bool {
        !self.jobs.is_empty()
    }

    /// Adds `job`'s footprint to the segment if the rules allow it:
    /// `None` if not, else the pixels it can write (`Some(None)`: none).
    fn try_add(&mut self, job: &Job) -> Option<Option<Rect>> {
        let Some(r) = bounds(job) else {
            // Draws no pixel, reads no texel.
            return Some(None);
        };
        let t = &job.t;
        let mut fp = self.fp;
        if let Some(loc) = t.loc {
            if !fp.add_surface(loc, r) {
                return None;
            }
        }
        if let Some(d) = &t.depth {
            if !fp.add_surface(d.loc, r) {
                return None;
            }
        }
        if let Some(tx) = &t.tex {
            let pages = match &self.tex_cache {
                Some((c, p)) if same_tex(c, tx) => *p,
                _ => {
                    let p = read_pages(tx);
                    self.tex_cache = Some((*tx, p));
                    p
                }
            };
            if !fp.add_read(&pages) {
                return None;
            }
        }
        self.fp = fp;
        self.work += work(job, r);
        Some(Some(r))
    }

    /// Queues an accepted job (nothing to do if it draws no pixel).
    fn queue(&mut self, job: Job, rect: Option<Rect>, clut: &[u32]) {
        let Some(rect) = rect else { return };
        let clut = if job.t.tex.is_some_and(|tx| tx.indexed) {
            *self.clut_now.get_or_insert_with(|| {
                self.cluts.extend_from_slice(clut);
                (self.cluts.len() / 512 - 1) as u32
            })
        } else {
            NO_CLUT
        };
        self.jobs.push(Pending { job, rect, clut });
    }

    /// Queues `job` (drawing earlier jobs first when it cannot join them).
    /// `clut` is the GS CLUT now.
    pub(crate) fn push(&mut self, job: Job, vram: &mut [u32], clut: &[u32]) {
        if let Some(r) = self.try_add(&job) {
            return self.queue(job, r, clut);
        }
        self.stats.conflicts += 1;
        self.flush(vram);
        if let Some(r) = self.try_add(&job) {
            self.queue(job, r, clut);
        } else {
            // Breaks a rule on its own: draw it alone, serially.
            self.stats.alone += 1;
            draw(Mem::new(vram, clut), &job, Rows::ALL);
        }
    }

    /// Whether a CLUT load from TEX0.CBP `cbp` must wait for the segment:
    /// it reads 16×16 entries of one page-sized area from block `cbp` on
    /// (`xfer::load_clut`), which must not be a page the segment writes.
    pub(crate) fn clut_load_waits(&self, cbp: u32) -> bool {
        let mut p = PageSet::default();
        p.add_span(cbp * 64, 0, 0);
        p.intersects(&self.fp.written)
    }

    /// The GS CLUT changed: later primitives need a new snapshot.
    pub(crate) fn clut_changed(&mut self) {
        self.clut_now = None;
    }

    /// Draws the pending segment.
    pub(crate) fn flush(&mut self, vram: &mut [u32]) {
        let jobs = std::mem::take(&mut self.jobs);
        let parallel = !jobs.is_empty() && self.threads > 1 && self.work >= self.min_work;
        if !jobs.is_empty() {
            if parallel {
                self.stats.parallel += 1;
            } else {
                self.stats.serial += 1;
            }
        }
        let vram = atomic_view(vram);
        let cluts = &self.cluts;
        let draw_one = |p: &Pending, rows: Rows| {
            let clut = match p.clut {
                NO_CLUT => &[][..],
                i => &cluts[i as usize * 512..][..512],
            };
            draw(Mem { vram, clut }, &p.job, rows);
        };
        if parallel || (self.reversed && !jobs.is_empty()) {
            if self.bins.len() < STRIPES {
                self.bins.resize(STRIPES, Vec::new());
            }
            let (mut s0, mut s1) = (u32::MAX, 0);
            for (i, p) in jobs.iter().enumerate() {
                let (a, b) = (p.rect.1 >> STRIPE_LOG, p.rect.3 >> STRIPE_LOG);
                for bin in &mut self.bins[a as usize..=b as usize] {
                    bin.push(i as u32);
                }
                (s0, s1) = (s0.min(a), s1.max(b));
            }
            let bins = &self.bins;
            let stripe = |s: u32| {
                for &i in &bins[s as usize] {
                    draw_one(&jobs[i as usize], Rows::stripe(s));
                }
            };
            if self.reversed {
                (s0..=s1).rev().for_each(stripe);
            } else {
                let next = AtomicU32::new(s0);
                run_shared(self.threads, &|| loop {
                    let s = next.fetch_add(1, Relaxed);
                    if s > s1 {
                        break;
                    }
                    stripe(s);
                });
            }
            for bin in &mut self.bins[s0 as usize..=s1 as usize] {
                bin.clear();
            }
        } else {
            for p in &jobs {
                draw_one(p, Rows::ALL);
            }
        }
        self.jobs = jobs;
        self.jobs.clear();
        self.cluts.clear();
        self.clut_now = None;
        self.fp = Footprint::default();
        self.work = 0;
    }
}

/// Default workers per segment: `PCPORT_GS_THREADS` (1 = serial), else
/// the machine's parallelism, at most 4.
pub(crate) fn default_threads() -> u32 {
    use std::sync::OnceLock;
    static N: OnceLock<u32> = OnceLock::new();
    *N.get_or_init(|| {
        std::env::var("PCPORT_GS_THREADS")
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .unwrap_or_else(|| {
                std::thread::available_parallelism()
                    .map_or(1, |n| n.get() as u32)
                    .min(4)
            })
            .clamp(1, 16)
    })
}

// ---- worker pool -------------------------------------------------------

/// A borrowed task with its lifetime erased; only called by workers that
/// joined while [`run_shared`] (which owns the borrow) waits for them.
#[derive(Clone, Copy)]
struct Task(*const (dyn Fn() + Sync + 'static));

// SAFETY: the pointee is `Sync`, and `run_shared` keeps it alive until every
// worker that took it has finished.
unsafe impl Send for Task {}

struct PoolState {
    /// Incremented per dispatch.
    gen: u64,
    task: Option<Task>,
    /// Workers may still join the current task.
    open: bool,
    /// Most workers that may join (threads − 1).
    joiners: u32,
    /// Workers running the current task.
    active: u32,
    spawned: u32,
    panic: Option<Box<dyn std::any::Any + Send>>,
}

struct Pool {
    st: Mutex<PoolState>,
    work: Condvar,
    done: Condvar,
}

static POOL: Pool = Pool {
    st: Mutex::new(PoolState {
        gen: 0,
        task: None,
        open: false,
        joiners: 0,
        active: 0,
        spawned: 0,
        panic: None,
    }),
    work: Condvar::new(),
    done: Condvar::new(),
};

/// Held by the one dispatcher using the pool (others draw alone).
static USER: Mutex<()> = Mutex::new(());

fn lock(m: &Mutex<PoolState>) -> MutexGuard<'_, PoolState> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn worker(mut seen: u64) {
    loop {
        let task = {
            let mut st = lock(&POOL.st);
            loop {
                while st.gen == seen {
                    st = POOL.work.wait(st).unwrap_or_else(|e| e.into_inner());
                }
                seen = st.gen;
                if st.open && st.active < st.joiners {
                    st.active += 1;
                    break st.task.expect("open task");
                }
            }
        };
        // SAFETY: see `Task`; this worker is counted in `active`.
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe { (*task.0)() }));
        let mut st = lock(&POOL.st);
        if let Err(e) = r {
            st.panic.get_or_insert(e);
        }
        st.active -= 1;
        if st.active == 0 {
            POOL.done.notify_all();
        }
    }
}

/// Runs `f` on this thread and on up to `threads − 1` pool workers at the
/// same time (each call must take its own share of the work, e.g. from a
/// shared counter, and return when none is left) and returns when all are
/// done. Workers that wake after this thread finished do not join. Only
/// this thread runs `f` while another `Gs` uses the pool. A panic in any
/// call is re-raised here.
pub(crate) fn run_shared(threads: u32, f: &(dyn Fn() + Sync)) {
    let _user = match USER.try_lock() {
        _ if threads <= 1 => return f(),
        Ok(g) => g,
        Err(TryLockError::Poisoned(e)) => e.into_inner(),
        Err(TryLockError::WouldBlock) => return f(),
    };
    {
        let mut st = lock(&POOL.st);
        while st.spawned < threads - 1 {
            st.spawned += 1;
            let (k, gen) = (st.spawned, st.gen);
            std::thread::Builder::new()
                .name(format!("pc-port-gs-band{k}"))
                .spawn(move || worker(gen))
                .expect("spawning a GS band worker");
        }
        // SAFETY: lifetime erasure only; see `Task`.
        let task: &'static (dyn Fn() + Sync) = unsafe { std::mem::transmute(f) };
        st.task = Some(Task(task));
        st.open = true;
        st.joiners = threads - 1;
        st.gen += 1;
    }
    POOL.work.notify_all();
    let r0 = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    let panic = {
        let mut st = lock(&POOL.st);
        st.open = false;
        while st.active > 0 {
            st = POOL.done.wait(st).unwrap_or_else(|e| e.into_inner());
        }
        st.task = None;
        st.panic.take()
    };
    if let Err(e) = r0 {
        std::panic::resume_unwind(e);
    }
    if let Some(p) = panic {
        std::panic::resume_unwind(p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{mem, reg, Gs, Vertex};

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }
        fn below(&mut self, n: u64) -> u64 {
            (self.next() >> 11) % n.max(1)
        }
    }

    fn page_bit(s: &PageSet, word: usize) -> bool {
        let p = word >> 11;
        s.0[p / 64] >> (p % 64) & 1 == 1
    }

    /// Rule 1: where `write_pages` accepts a rectangle, every pixel's word
    /// lies in the page set and no word is reachable from two stripes.
    #[test]
    fn accepted_surfaces_are_injective_per_stripe() {
        let mut r = Rng(0xBA4D);
        let fmts = [
            mem::PSMCT32,
            mem::PSMCT24,
            mem::PSMCT16,
            mem::PSMCT16S,
            mem::PSMT8,
            mem::PSMT4,
            mem::PSMZ32,
            mem::PSMZ24,
            mem::PSMZ16,
            mem::PSMZ16S,
        ];
        let mut accepted = 0;
        let mut owner = std::collections::HashMap::new();
        for i in 0..400 {
            let psm = fmts[i % fmts.len()];
            let base = (r.below(512) * 2048) as u32
                + if r.below(4) == 0 {
                    r.below(32) as u32 * 64
                } else {
                    0
                };
            let loc = Locator::new(psm, base, r.below(12) as u32).unwrap();
            let (x0, y0) = (r.below(200) as u32, r.below(200) as u32);
            let rect = (x0, y0, x0 + r.below(300) as u32, y0 + r.below(150) as u32);
            let Some(pages) = write_pages(&loc, rect) else {
                continue;
            };
            accepted += 1;
            owner.clear();
            for y in rect.1..=rect.3 {
                for x in rect.0..=rect.2 {
                    let w = loc.at(x, y).word;
                    assert!(page_bit(&pages, w), "{psm:#x} ({x}, {y}) outside the pages");
                    let s = *owner.entry(w).or_insert(y >> STRIPE_LOG);
                    assert_eq!(s, y >> STRIPE_LOG, "{psm:#x}: word {w:#x} in two stripes");
                }
            }
        }
        assert!(accepted > 150, "{accepted}");
        // Large buffers (up to 2048 × 2048, which can wrap around VRAM):
        // sampled pixels instead of all of them.
        let mut large = 0;
        for i in 0..300 {
            let psm = fmts[i % fmts.len()];
            let loc =
                Locator::new(psm, (r.below(512) * 2048) as u32, 8 + r.below(56) as u32).unwrap();
            let rect = (
                r.below(64) as u32,
                r.below(64) as u32,
                (loc.row_width() - 1).min(2047),
                1024 + r.below(1024) as u32,
            );
            let Some(pages) = write_pages(&loc, rect) else {
                continue;
            };
            large += 1;
            owner.clear();
            for _ in 0..40_000 {
                let x = rect.0 + r.below((rect.2 - rect.0 + 1) as u64) as u32;
                let y = rect.1 + r.below((rect.3 - rect.1 + 1) as u64) as u32;
                // A wrapped mapping reaches ~all of VRAM several times, so
                // 40 000 samples hit shared words hundreds of times.
                let w = loc.at(x, y).word;
                assert!(page_bit(&pages, w), "{psm:#x} ({x}, {y}) outside the pages");
                let s = *owner.entry(w).or_insert(y >> STRIPE_LOG);
                assert_eq!(s, y >> STRIPE_LOG, "{psm:#x}: word {w:#x} in two stripes");
            }
        }
        assert!(large > 20, "{large}");
    }

    /// Rule 3: `read_pages` holds every page a texel lookup can touch.
    #[test]
    fn read_pages_cover_every_texel() {
        let mut r = Rng(0x7E7);
        let tpsms = [
            0u64, 1, 2, 0x0A, 0x13, 0x14, 0x1B, 0x24, 0x2C, 0x30, 0x31, 0x32, 0x3A,
        ];
        for i in 0..300 {
            let mut gs = Gs::default();
            let tex0 = r.below(1 << 14)
                | r.below(64) << 14
                | tpsms[i % tpsms.len()] << 20
                | r.below(11) << 26
                | r.below(11) << 30;
            gs.regs[reg::TEX0_1 as usize] = tex0;
            gs.regs[reg::CLAMP_1 as usize] = r.next() & ((1 << 44) - 1);
            gs.regs[reg::PRIM as usize] = 1 << 4;
            let job = super::super::setup(&mut gs, 0, Shape::Point(Vertex::default()));
            let tx = job.t.tex.expect("textured");
            let pages = read_pages(&tx);
            for _ in 0..2000 {
                let (u, v) = (
                    r.below(1 << 16) as i32 - (1 << 15),
                    r.below(1 << 16) as i32 - (1 << 15),
                );
                let (u, v) = (
                    super::super::wrap(tx.wms, u, tx.w, tx.minu, tx.maxu),
                    super::super::wrap(tx.wmt, v, tx.h, tx.minv, tx.maxv),
                );
                let w = tx.loc.at(u as u32 & 0x7FF, v as u32 & 0x7FF).word;
                assert!(
                    page_bit(&pages, w),
                    "TEX0 {tex0:#x}: texel ({u}, {v}) outside the pages"
                );
            }
        }
    }
}
