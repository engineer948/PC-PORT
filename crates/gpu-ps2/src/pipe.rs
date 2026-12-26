// SPDX-License-Identifier: GPL-3.0-or-later
//! The GS on its own thread (D110): [`GsPipe`] owns a [`Gs`] and feeds it
//! GIF data either at once (local mode, the old behaviour) or through a
//! queue drained by a worker thread (threaded mode), so drawing overlaps
//! with EE/VU emulation.
//!
//! Determinism: the worker consumes commands strictly in submission order,
//! so the `Gs` passes through exactly the states it would pass through in
//! local mode; only *when* that happens differs. The guest-visible answers
//! the GIF stream produces (SIGNAL/FINISH/LABEL) are computed on the EE side
//! by [`crate::front::GifFront`] and never wait for the worker. Everything
//! else that reads the `Gs` goes through [`GsPipe::lock`], which first
//! drains the queue (the **sync point**), or through [`GsPipe::request`],
//! which runs a closure at the current queue position on the worker and
//! hands back the result later (e.g. the frame shown at a VSync, while the
//! EE already runs on).

use crate::Gs;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;

/// Qwords collected before they go to the worker in one command.
const BATCH: usize = 4096;
/// Commands in flight before the EE side blocks (back-pressure; with full
/// batches about 4 MiB of GIF data).
const DEPTH: usize = 64;

type Job = Box<dyn FnOnce(&mut Gs) + Send>;

enum Cmd {
    Gif(Vec<[u8; 16]>),
    Run(Job),
    /// Answered once every earlier command is done.
    Sync(SyncSender<()>),
}

struct Worker {
    tx: Option<SyncSender<Cmd>>,
    /// GIF data not sent yet (see [`BATCH`]).
    pending: Mutex<Vec<[u8; 16]>>,
    handle: Mutex<Option<JoinHandle<()>>>,
}

/// The GS behind an optional worker thread (see the module doc).
pub struct GsPipe {
    gs: Arc<Mutex<Gs>>,
    worker: Option<Worker>,
}

/// A result [`GsPipe::request`] computes at a queue position.
pub enum Ticket<R> {
    Ready(R),
    Pending(Receiver<R>),
}

impl<R> Ticket<R> {
    /// Waits for the result (at once in local mode).
    pub fn wait(self) -> R {
        match self {
            Ticket::Ready(r) => r,
            Ticket::Pending(rx) => rx
                .recv()
                .unwrap_or_else(|_| panic!("the GS thread stopped (it panicked)")),
        }
    }

    /// The result if it is ready, without waiting; `Err(self)` otherwise.
    pub fn try_take(self) -> Result<R, Ticket<R>> {
        match self {
            Ticket::Ready(r) => Ok(r),
            Ticket::Pending(rx) => match rx.try_recv() {
                Ok(r) => Ok(r),
                Err(mpsc::TryRecvError::Empty) => Err(Ticket::Pending(rx)),
                Err(mpsc::TryRecvError::Disconnected) => {
                    panic!("the GS thread stopped (it panicked)")
                }
            },
        }
    }
}

impl Default for GsPipe {
    fn default() -> Self {
        GsPipe::new(Gs::default(), false)
    }
}

/// Locks a `Gs` mutex; a poisoned lock means the worker panicked while
/// drawing, which already ended the run.
fn guard(m: &Mutex<Gs>) -> MutexGuard<'_, Gs> {
    m.lock()
        .unwrap_or_else(|_| panic!("the GS thread stopped (it panicked)"))
}

impl GsPipe {
    /// A pipe around `gs`, with a worker thread when `threaded`.
    pub fn new(gs: Gs, threaded: bool) -> GsPipe {
        let mut p = GsPipe {
            gs: Arc::new(Mutex::new(gs)),
            worker: None,
        };
        p.set_threaded(threaded);
        p
    }

    /// Whether a worker thread draws.
    pub fn is_threaded(&self) -> bool {
        self.worker.is_some()
    }

    /// Starts or stops the worker thread (stopping drains the queue first).
    /// The `Gs` state carries over unchanged.
    pub fn set_threaded(&mut self, on: bool) {
        if on == self.is_threaded() {
            return;
        }
        if !on {
            drop(self.lock());
            self.worker = None; // Drop joins the thread
            return;
        }
        let (tx, rx) = mpsc::sync_channel::<Cmd>(DEPTH);
        let gs = self.gs.clone();
        let handle = std::thread::Builder::new()
            .name("pc-port-gs".into())
            .spawn(move || {
                for cmd in rx {
                    match cmd {
                        Cmd::Gif(qs) => guard(&gs).gif_qwords(&qs),
                        Cmd::Run(f) => f(&mut guard(&gs)),
                        Cmd::Sync(done) => {
                            let _ = done.send(());
                        }
                    }
                }
            })
            .expect("spawning the GS thread");
        self.worker = Some(Worker {
            tx: Some(tx),
            pending: Mutex::new(Vec::with_capacity(BATCH)),
            handle: Mutex::new(Some(handle)),
        });
    }

    /// Feeds consecutive GIF qwords ([`Gs::gif_qwords`]).
    pub fn gif_qwords(&mut self, qs: &[[u8; 16]]) {
        match self.worker.as_mut() {
            None => guard(&self.gs).gif_qwords(qs),
            Some(w) => {
                let p = w.pending.get_mut().unwrap();
                p.extend_from_slice(qs);
                if p.len() >= BATCH {
                    w.flush();
                }
            }
        }
    }

    /// Feeds one GIF qword ([`Gs::gif_qword`]; the reference path). In
    /// threaded mode it joins the batch ([`Gs::gif_qwords`] leaves the same
    /// state as qword-by-qword feeding).
    pub fn gif_qword(&mut self, q: &[u8; 16]) {
        match self.worker {
            None => guard(&self.gs).gif_qword(q),
            Some(_) => self.gif_qwords(std::slice::from_ref(q)),
        }
    }

    /// The `Gs` after everything submitted so far (sync point: waits for
    /// the worker to drain the queue). Hold the guard briefly.
    pub fn lock(&self) -> MutexGuard<'_, Gs> {
        if let Some(w) = self.worker.as_ref() {
            w.flush();
            let (tx, rx) = mpsc::sync_channel(1);
            w.send(Cmd::Sync(tx));
            if rx.recv().is_err() {
                w.fail();
            }
        }
        guard(&self.gs)
    }

    /// Runs `f` with the `Gs` at the current queue position: at once in
    /// local mode, on the worker (without waiting) in threaded mode.
    pub fn run(&mut self, f: impl FnOnce(&mut Gs) + Send + 'static) {
        match self.worker.as_ref() {
            None => f(&mut guard(&self.gs)),
            Some(w) => {
                w.flush();
                w.send(Cmd::Run(Box::new(f)));
            }
        }
    }

    /// Computes `f(gs)` at the current queue position; the EE side goes on
    /// and collects the result with [`Ticket::wait`] later.
    pub fn request<R: Send + 'static>(
        &mut self,
        f: impl FnOnce(&mut Gs) -> R + Send + 'static,
    ) -> Ticket<R> {
        if self.worker.is_none() {
            return Ticket::Ready(f(&mut guard(&self.gs)));
        }
        let (tx, rx) = mpsc::sync_channel(1);
        self.run(move |gs| {
            let _ = tx.send(f(gs));
        });
        Ticket::Pending(rx)
    }
}

impl Worker {
    /// Sends the collected GIF data.
    fn flush(&self) {
        let mut p = self.pending.lock().unwrap();
        if !p.is_empty() {
            let qs = std::mem::replace(&mut *p, Vec::with_capacity(BATCH));
            drop(p);
            self.send(Cmd::Gif(qs));
        }
    }

    fn send(&self, c: Cmd) {
        if self.tx.as_ref().unwrap().send(c).is_err() {
            self.fail();
        }
    }

    /// The worker is gone: re-raise its panic here.
    fn fail(&self) -> ! {
        let h = self.handle.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(h) = h {
            if let Err(e) = h.join() {
                std::panic::resume_unwind(e);
            }
        }
        panic!("the GS thread stopped (it panicked)");
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.tx = None; // ends the worker's loop
        let h = self.handle.get_mut().unwrap_or_else(|e| e.into_inner());
        if let Some(h) = h.take() {
            let r = h.join();
            if r.is_err() && !std::thread::panicking() {
                panic!("the GS thread panicked");
            }
        }
    }
}

impl Clone for GsPipe {
    /// A synced copy of the `Gs` in a pipe of the same mode.
    fn clone(&self) -> Self {
        let gs = self.lock().clone();
        GsPipe::new(gs, self.is_threaded())
    }
}

impl PartialEq for GsPipe {
    /// Compares the synced `Gs` states (the mode does not matter).
    fn eq(&self, other: &Self) -> bool {
        if Arc::ptr_eq(&self.gs, &other.gs) {
            return true;
        }
        let a = self.lock().clone();
        a == *other.lock()
    }
}

impl Eq for GsPipe {}

impl std::fmt::Debug for GsPipe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GsPipe")
            .field("threaded", &self.is_threaded())
            .field("gs", &*self.lock())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reg;

    fn q(lo: u64, hi: u64) -> [u8; 16] {
        let mut b = [0u8; 16];
        b[..8].copy_from_slice(&lo.to_le_bytes());
        b[8..].copy_from_slice(&hi.to_le_bytes());
        b
    }

    fn ad(r: u8, v: u64) -> [u8; 16] {
        q(v, r as u64)
    }

    /// Many small packets: FRAME/SCISSOR setup, then sprites of changing
    /// colours (each a 1-loop A+D packet), so a lot of drawing is queued.
    fn packets() -> Vec<Vec<[u8; 16]>> {
        let mut v = vec![vec![
            q(5 | 1 << 15 | 1 << 60, 0xE),
            ad(reg::FRAME_1, 10 << 16),
            ad(reg::SCISSOR_1, 639 << 16 | 479 << 48),
            ad(reg::TEST_1, 0),
            ad(reg::PRMODECONT, 1),
            ad(reg::PRIM, 6),
        ]];
        for i in 0..2000u64 {
            let (x, y) = ((i * 37) % 600, (i * 53) % 440);
            v.push(vec![
                q(3 | 1 << 15 | 1 << 60, 0xE),
                ad(reg::RGBAQ, (i * 0x0102_0304) & 0xFFFF_FFFF),
                ad(reg::XYZ2, (x << 4) | (y << 4) << 16),
                ad(reg::XYZ2, ((x + 40) << 4) | ((y + 40) << 4) << 16),
            ]);
        }
        v
    }

    fn feed(p: &mut GsPipe) -> Vec<u32> {
        let mut seen = Vec::new();
        for (i, pk) in packets().iter().enumerate() {
            if i % 2 == 0 {
                p.gif_qwords(pk);
            } else {
                for x in pk {
                    p.gif_qword(x);
                }
            }
            if i % 500 == 250 {
                // Sync point mid-stream: the state must be complete.
                seen.push(p.lock().prims_drawn as u32);
                seen.push(p.lock().vram[10 * 2048 + 1000]);
            }
        }
        seen
    }

    #[test]
    fn threaded_pipe_reaches_the_same_states() {
        let mut a = GsPipe::default();
        let mut b = GsPipe::new(Gs::default(), true);
        assert!(b.is_threaded() && !a.is_threaded());
        let sa = feed(&mut a);
        let sb = feed(&mut b);
        assert_eq!(sa, sb);
        assert_eq!(a.lock().prims_drawn, 2000);
        assert!(a == b, "final GS state differs");
        // Requests see the state at their queue position, not later.
        let t = b.request(|gs| gs.prims_drawn);
        b.gif_qwords(&packets()[1]);
        assert_eq!(t.wait(), 2000);
        assert_eq!(b.lock().prims_drawn, 2001);
        // Switching modes keeps the state.
        b.set_threaded(false);
        assert_eq!(b.lock().prims_drawn, 2001);
        b.set_threaded(true);
        let c = b.clone();
        assert!(c.is_threaded() && c == b);
    }

    #[test]
    fn worker_panic_reaches_the_ee_side() {
        let mut p = GsPipe::new(Gs::default(), true);
        p.run(|_| panic!("boom in the GS"));
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            drop(p.lock());
        }));
        let msg = r.unwrap_err();
        let s = msg
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| msg.downcast_ref::<String>().cloned())
            .unwrap_or_default();
        assert!(s.contains("boom") || s.contains("GS thread"), "{s}");
        drop(p); // the worker was joined by the failed lock
    }
}
