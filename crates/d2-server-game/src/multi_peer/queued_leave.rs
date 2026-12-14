//! A single-peer test can hold one input drain until the socket worker queues EndGame.

use super::{ClientMessage, Duration, Instant, Receiver, peer::PeerIo, thread};
use std::{cell::RefCell, sync::mpsc::Sender};

pub struct Request {
    pub paused: Sender<()>,
    pub collected: Sender<Vec<ClientMessage>>,
}

thread_local! {
    static REQUESTS: RefCell<Option<Receiver<Request>>> = const { RefCell::new(None) };
}

/// Scope the rendezvous to the calling host thread.
pub fn install(requests: Receiver<Request>) {
    REQUESTS.set(Some(requests));
}

pub(super) fn pause(io: &PeerIo<'_>, start: usize) -> Option<(usize, Sender<Vec<ClientMessage>>)> {
    let request = REQUESTS.with_borrow(|rx| rx.as_ref()?.try_recv().ok())?;
    assert!(!io.input_has_ended());
    request.paused.send(()).unwrap();
    // The worker sets this flag after posting the last packet to the FIFO.
    let deadline = Instant::now() + Duration::from_secs(10);
    while !io.input_has_ended() {
        assert!(Instant::now() < deadline, "EndGame never reached the host queue");
        thread::sleep(Duration::from_millis(1));
    }
    Some((start, request.collected))
}
