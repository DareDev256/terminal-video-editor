//! The picture under the playhead, decoded off the drawing thread. Only the newest request for a
//! slot is kept, so a held key never builds a queue and the playhead never waits for ffmpeg.
use crate::media::{self, Image};
use crate::model::Timeline;
use crate::store::Project;
use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Condvar, Mutex};

pub struct Want {
    pub key: String,
    pub p: Project,
    pub t: Timeline,
    pub frame: i64,
    pub w: u32,
    pub h: u32,
}

type Done = (u32, u64, String, Result<Image, String>);

pub struct Frames {
    next: Arc<(Mutex<HashMap<u32, (u64, Want)>>, Condvar)>,
    rx: Receiver<Done>,
    /// slot -> key asked for and not yet answered
    asked: HashMap<u32, String>,
    ready: HashMap<u32, (String, Result<Image, String>)>,
    sent: u64,
    /// slot -> order number of the newest picture received
    newest: HashMap<u32, u64>,
}

/// Two decoders, so the frame a key stopped on never waits behind the one it passed.
const WORKERS: usize = 2;

impl Frames {
    pub fn new() -> Self {
        let next: Arc<(Mutex<HashMap<u32, (u64, Want)>>, Condvar)> = Arc::default();
        let (tx, rx) = channel();
        for _ in 0..WORKERS {
            let (inbox, tx) = (next.clone(), tx.clone());
            std::thread::spawn(move || loop {
                let (slot, (order, w)) = {
                    let Ok(mut q) = inbox.0.lock() else { return };
                    loop {
                        if let Some(slot) = q.keys().next().copied() {
                            break (slot, q.remove(&slot).unwrap());
                        }
                        let Ok(woken) = inbox.1.wait(q) else { return };
                        q = woken;
                    }
                };
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| media::cut_frame(&w.p, &w.t, w.frame, w.w, w.h).map_err(|e| e.to_string()))).unwrap_or_else(|_| Err("could not draw that frame".into()));
                if tx.send((slot, order, w.key, r)).is_err() {
                    return;
                }
            });
        }
        Self { next, rx, asked: HashMap::new(), ready: HashMap::new(), sent: 0, newest: HashMap::new() }
    }

    pub fn want(&mut self, slot: u32, w: Want) {
        if self.asked.get(&slot) == Some(&w.key) {
            return;
        }
        self.asked.insert(slot, w.key.clone());
        self.sent += 1;
        if let Ok(mut q) = self.next.0.lock() {
            q.insert(slot, (self.sent, w));
            self.next.1.notify_one();
        }
    }

    pub fn pending(&self) -> bool {
        !self.asked.is_empty()
    }

    pub fn poll(&mut self) -> bool {
        let mut new = false;
        while let Ok((slot, order, key, r)) = self.rx.try_recv() {
            if self.asked.get(&slot) == Some(&key) {
                self.asked.remove(&slot);
            }
            // An older frame that finishes late never covers a newer one.
            if order > self.newest.get(&slot).copied().unwrap_or(0) {
                self.newest.insert(slot, order);
                self.ready.insert(slot, (key, r));
                new = true;
            }
        }
        new
    }

    /// The newest finished picture for a slot, handed over once. It may be for an earlier moment.
    pub fn take(&mut self, slot: u32) -> Option<(String, Result<Image, String>)> {
        self.ready.remove(&slot)
    }
}
