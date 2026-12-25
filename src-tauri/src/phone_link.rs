//! The sending side of a connected phone's link: frames queue here and one writer thread per link
//! puts them on the network. No caller ever waits for the phone (SEC B-1): a phone that does not read
//! fills the queue and loses its link, and an ending link is shut after `LAST_FRAME_TIME` at the latest.
//! On Windows that does not free a write already blocked on the socket: the writer thread and its one
//! frame then stay until the write times out (10 s). Nothing waits for them, and nothing more is sent.

use std::collections::VecDeque;
use std::io;
use std::net::{Shutdown, TcpStream};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use serde::Serialize;
use zeroize::Zeroizing;

use crate::phone_channel::Sender;

/// Frames waiting for a phone, at most: more than `phone_bridge::KEPT_FRAMES`, all of which a resume may queue.
const MAX_QUEUED: usize = 320;
/// An ending link has this long to deliver its last frame; then the socket is shut whatever it does.
pub const LAST_FRAME_TIME: Duration = Duration::from_millis(500);

type Plain = Zeroizing<Vec<u8>>;

#[derive(Default)]
struct Queue {
    frames: VecDeque<Plain>,
    /// Nothing more may be queued; the writer stops after what is left.
    ending: bool,
    /// The writer stopped and the socket is shut.
    done: bool,
}

#[derive(Default)]
struct Shared {
    queue: Mutex<Queue>,
    changed: Condvar,
}

/// A link's queue. Clones are the same link.
#[derive(Clone)]
pub struct Link {
    shared: Arc<Shared>,
    /// Shuts the socket without waiting for the writer. A write already blocked may last until its timeout.
    socket: Arc<TcpStream>,
}

impl Link {
    /// Starts the writer of a link whose other traffic so far went through `sender` directly.
    pub fn start(mut sender: Sender) -> io::Result<Self> {
        let link = Self { shared: Arc::default(), socket: Arc::new(sender.socket()?) };
        let writer = link.clone();
        thread::Builder::new().name("phone-writer".into()).spawn(move || {
            while let Some(frame) = writer.next() {
                if sender.send_plain(&frame).is_err() {
                    break;
                }
            }
            writer.shut();
            let mut queue = writer.shared.queue.lock().unwrap();
            queue.ending = true;
            queue.done = true;
            writer.shared.changed.notify_all();
        })?;
        Ok(link)
    }

    /// The writer's next frame; None once the link ends and nothing is left.
    fn next(&self) -> Option<Plain> {
        let queue = self.shared.queue.lock().unwrap();
        let mut queue = self.shared.changed.wait_while(queue, |queue| queue.frames.is_empty() && !queue.ending).unwrap();
        queue.frames.pop_front()
    }

    /// Queues a frame; false when the link takes no more (`queue`).
    pub fn send<T: Serialize>(&self, frame: &T) -> bool {
        match serde_json::to_vec(frame) {
            Ok(plain) => self.queue(Zeroizing::new(plain)),
            Err(e) => {
                eprintln!("Phone frame not written: {e}");
                true
            }
        }
    }

    /// Queues a frame as it goes on the network; false when the link takes no more: it is ending, broken, or cut
    /// right now because the phone is too far behind.
    pub fn queue(&self, plain: Plain) -> bool {
        let mut queue = self.shared.queue.lock().unwrap();
        if queue.ending {
            return false;
        }
        if queue.frames.len() >= MAX_QUEUED {
            drop(queue);
            self.cut();
            return false;
        }
        queue.frames.push_back(plain);
        self.shared.changed.notify_all();
        true
    }

    /// Ends the link at once; the receiving half's next read fails.
    pub fn cut(&self) {
        let mut queue = self.shared.queue.lock().unwrap();
        queue.frames.clear();
        queue.ending = true;
        self.shut();
        self.shared.changed.notify_all();
    }

    /// Ends the link after `last`, in place of anything still waiting, without waiting for it here:
    /// the socket is shut after `LAST_FRAME_TIME` at the latest.
    pub fn end_with<T: Serialize>(&self, last: &T) {
        self.shared.queue.lock().unwrap().frames.clear();
        self.send(last);
        self.shared.queue.lock().unwrap().ending = true;
        self.shared.changed.notify_all();
        let link = self.clone();
        let spawned = thread::Builder::new().name("phone-end".into()).spawn(move || {
            link.wait_done();
            link.cut();
        });
        if spawned.is_err() {
            self.cut();
        }
    }

    /// Waits for an ending link to deliver its last frame, `LAST_FRAME_TIME` at most.
    pub fn wait_done(&self) {
        let queue = self.shared.queue.lock().unwrap();
        drop(self.shared.changed.wait_timeout_while(queue, LAST_FRAME_TIME, |queue| !queue.done).unwrap());
    }

    fn shut(&self) {
        // Fails only when the phone closed it already.
        let _ = self.socket.shutdown(Shutdown::Both);
    }
}
