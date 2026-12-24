// SPDX-License-Identifier: GPL-3.0-or-later
//! Band-parallel drawing (D120): bit-identical to drawing the primitives
//! one by one.
//!
//! While the GS consumes a batch of GIF data ([`crate::Gs::gif_qwords`]),
//! kicked primitives are set up at once ([`super::setup`], so counters and
//! register reads happen in order) and collected in a *segment*. A segment
//! is drawn by `parts` workers at the same time; worker `j` draws the rows
//! of every primitive whose 16-row stripe number is `j` modulo `parts`, in
//! primitive order. That gives exactly the serial result when
//!
//! 1. every VRAM word a primitive writes (frame or Z) is only reachable
//!    from one stripe: each *surface* (a frame or Z buffer, identified by its
//!    [`Locator`]) is used inside a rectangle where its address mapping is
//!    injective per pixel group (no x beyond the row of pages, fewer than
//!    512 pages, so no wrap-around), and pixels sharing a word lie in one
//!    GS block (8 or 16 rows, aligned), i.e. one stripe;
//! 2. different surfaces of a segment occupy disjoint VRAM pages (so a word
//!    has one surface and therefore one owning worker);
//! 3. no texture of the segment reads a page any surface of it writes
//!    (texels are then constant for the whole segment); the CLUT only
//!    changes between segments (CLUT loads, transfers and local copies end
//!    the segment first).
//!
//! Then every word sees the same sequence of read-modify-writes as in the
//! serial renderer, by the same code ([`super::draw`] with a row filter).
//! A primitive that would break a rule ends the segment; one that breaks a
//! rule on its own (e.g. sampling its own frame buffer) is drawn alone,
//! serially. Pages are a conservative over-approximation, never too small.
//!
//! The workers are a small persistent pool of std threads ([`run_parts`]);
//! the GS thread itself draws part 0.

use super::{ceil_px, draw, Job, Mem, Rows, Shape, Tex};
use crate::mem::{Locator, VRAM_WORDS};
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

/// The pending segment of a [`crate::Gs`] and its drawing settings.
#[derive(Clone, Default)]
pub(crate) struct Bands {
    /// Workers per segment (1 = the serial renderer, nothing deferred).
    pub(crate) threads: u32,
    /// Least estimated work for drawing a segment in parallel.
    pub(crate) min_work: u64,
    /// Test mode: draw the parts of a segment one after another, last part
    /// first (a deterministic worst case for any dependency between parts).
    pub(crate) reversed: bool,
    pub(crate) stats: BandStats,
    /// Collect kicked primitives instead of drawing them at once (only
    /// inside [`crate::Gs::gif_qwords`], which flushes before returning).
    pub(crate) defer: bool,
    jobs: Vec<Job>,
    fp: Footprint,
    work: u64,
    /// Pages of the last texture seen (texture state rarely changes).
    tex_cache: Option<(Tex, PageSet)>,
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

    /// Adds `job` to the segment if the rules allow it.
    fn try_add(&mut self, job: &Job) -> bool {
        let Some(r) = bounds(job) else {
            // Draws no pixel, reads no texel.
            return true;
        };
        let t = &job.t;
        let mut fp = self.fp;
        if let Some(loc) = t.loc {
            if !fp.add_surface(loc, r) {
                return false;
            }
        }
        if let Some(d) = &t.depth {
            if !fp.add_surface(d.loc, r) {
                return false;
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
                return false;
            }
        }
        self.fp = fp;
        self.work += work(job, r);
        true
    }

    /// Queues `job` (drawing earlier jobs first when it cannot join them).
    pub(crate) fn push(&mut self, job: Job, vram: &mut [u32], clut: &[u32]) {
        if self.try_add(&job) {
            self.jobs.push(job);
            return;
        }
        self.stats.conflicts += 1;
        self.flush(vram, clut);
        if self.try_add(&job) {
            self.jobs.push(job);
        } else {
            // Breaks a rule on its own: draw it alone, serially.
            self.stats.alone += 1;
            draw(Mem::new(vram, clut), &job, Rows::ALL);
        }
    }

    /// Draws the pending segment.
    pub(crate) fn flush(&mut self, vram: &mut [u32], clut: &[u32]) {
        if self.jobs.is_empty() {
            return;
        }
        let m = Mem::new(vram, clut);
        let parts = if self.work >= self.min_work {
            self.threads
        } else {
            1
        };
        if parts > 1 {
            self.stats.parallel += 1;
        } else {
            self.stats.serial += 1;
        }
        let jobs = &self.jobs;
        let part = |part| {
            let rows = Rows { part, parts };
            for j in jobs {
                draw(m, j, rows);
            }
        };
        if self.reversed {
            (0..parts).rev().for_each(part);
        } else {
            run_parts(parts, &part);
        }
        self.jobs.clear();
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

/// A borrowed task with its lifetime erased; only dereferenced while
/// [`run_parts`] (which owns the borrow) waits for the workers.
#[derive(Clone, Copy)]
struct Task(*const (dyn Fn(u32) + Sync + 'static));

// SAFETY: the pointee is `Sync`, and `run_parts` keeps it alive until every
// worker has finished with it.
unsafe impl Send for Task {}

struct PoolState {
    /// Incremented per dispatch.
    gen: u64,
    task: Option<Task>,
    parts: u32,
    /// Workers of the current dispatch still running.
    pending: u32,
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
        parts: 0,
        pending: 0,
        spawned: 0,
        panic: None,
    }),
    work: Condvar::new(),
    done: Condvar::new(),
};

/// Held by the one dispatcher using the pool (others draw serially).
static USER: Mutex<()> = Mutex::new(());

fn lock(m: &Mutex<PoolState>) -> MutexGuard<'_, PoolState> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn worker(k: u32, mut seen: u64) {
    loop {
        let task = {
            let mut st = lock(&POOL.st);
            while st.gen == seen {
                st = POOL.work.wait(st).unwrap_or_else(|e| e.into_inner());
            }
            seen = st.gen;
            if k >= st.parts {
                continue;
            }
            st.task.expect("task set while pending")
        };
        // SAFETY: see `Task`; this worker is counted in `pending`.
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe { (*task.0)(k) }));
        let mut st = lock(&POOL.st);
        if let Err(e) = r {
            st.panic.get_or_insert(e);
        }
        st.pending -= 1;
        if st.pending == 0 {
            POOL.done.notify_all();
        }
    }
}

/// Runs `f(0)`, …, `f(parts − 1)` at the same time (part 0 on this thread)
/// and returns when all are done; serially when the pool is in use by
/// another `Gs`. A panic in any part is re-raised here.
pub(crate) fn run_parts(parts: u32, f: &(dyn Fn(u32) + Sync)) {
    let _user = match USER.try_lock() {
        _ if parts <= 1 => {
            f(0);
            return;
        }
        Ok(g) => g,
        Err(TryLockError::Poisoned(e)) => e.into_inner(),
        Err(TryLockError::WouldBlock) => {
            (0..parts).for_each(f);
            return;
        }
    };
    {
        let mut st = lock(&POOL.st);
        while st.spawned < parts - 1 {
            st.spawned += 1;
            let (k, gen) = (st.spawned, st.gen);
            std::thread::Builder::new()
                .name(format!("pc-port-gs-band{k}"))
                .spawn(move || worker(k, gen))
                .expect("spawning a GS band worker");
        }
        // SAFETY: lifetime erasure only; see `Task`.
        let task: &'static (dyn Fn(u32) + Sync) = unsafe { std::mem::transmute(f) };
        st.task = Some(Task(task));
        st.parts = parts;
        st.pending = parts - 1;
        st.gen += 1;
    }
    POOL.work.notify_all();
    let r0 = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(0)));
    let panic = {
        let mut st = lock(&POOL.st);
        while st.pending > 0 {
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
