use super::*;

struct Socket<F> {
    greeted: bool,
    write: F,
}

impl<F> Read for Socket<F> {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        panic!("queued output should run before input");
    }
}

impl<F: FnMut(&[u8]) -> io::Result<usize>> Write for Socket<F> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if !self.greeted {
            self.greeted = true;
            return Ok(bytes.len());
        }
        (self.write)(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<F: FnMut(&[u8]) -> io::Result<usize>> TimedWrite for Socket<F> {
    fn set_write_timeout(&mut self, _: Duration) -> io::Result<()> {
        Ok(())
    }
}

fn run_writer(
    state: &WriterState,
    writes: Receiver<Job>,
    write: impl FnMut(&[u8]) -> io::Result<usize>,
) -> Result<(), PeerError> {
    let socket = Socket {
        greeted: false,
        write,
    };
    let mut connection = Connection::greet(socket, Compression::Raw).unwrap();
    let (input, _inputs) = mpsc::sync_channel(FRAME_INPUTS);
    run_io::<{ cfg!(windows) }>(
        &mut connection,
        writes,
        input,
        &StopHandle::default(),
        state,
        &|| 0,
        &Catalogue::default(),
        Instant::now() + ADMISSION_TIMEOUT,
    )
}

fn enqueue_flush(state: &WriterState, writer: &Sender<Job>) -> Receiver<()> {
    let (notify, receipt) = mpsc::channel();
    assert!(state.enqueue(
        writer,
        Job {
            frames: vec![Frame::QueuedGroup(vec![0x07, 1, 2, 3, 4, 5])],
            completion: Completion::Flushed {
                notifies: vec![notify],
                load_complete: false,
            },
            flushed: true,
        },
    ));
    receipt
}

fn terminal(written: Sender<()>) -> Job {
    Job::packets(
        vec![ServerMessage::GameExitSuccessful(s2c::GameExitSuccessful {})],
        Completion::Terminal {
            written,
            after_readiness: false,
            notifies: Vec::new(),
        },
    )
}

#[test]
fn terminal_bounds_refused_flushes_across_jobs_without_stop() {
    let mut state = WriterState::default();
    let (writer, writes) = mpsc::channel();
    let first = enqueue_flush(&state, &writer);
    let second = enqueue_flush(&state, &writer);
    for _ in 0..WRITER_JOBS {
        assert!(state.enqueue(&writer, Job::packets(Vec::new(), Completion::Ordinary)));
    }
    assert!(state.flush_deadline.get().is_none());
    let (written, ack) = mpsc::channel();
    let before = Instant::now();
    assert!(state.enqueue(&writer, terminal(written)));
    assert_eq!(state.queued.load(Ordering::Relaxed), WRITER_JOBS);
    let until = *state.flush_deadline.get().unwrap();
    assert!(until >= before + SOCKET_WRITE_TIMEOUT);
    assert!(until <= Instant::now() + SOCKET_WRITE_TIMEOUT);
    // Advance to the terminal deadline without waiting on the wall clock.
    *state.flush_deadline.get_mut().unwrap() = Instant::now();
    let mut calls = 0;
    let result = run_writer(&state, writes, |bytes| {
        calls += 1;
        match calls {
            1 => Ok(bytes.len()),
            2 => Ok(2),
            3 => {
                assert_eq!(bytes, &[2, 3, 4, 5]);
                Err(io::ErrorKind::WouldBlock.into())
            }
            _ => panic!("a refused suffix past the deadline must end the writer"),
        }
    });
    let Err(PeerError::Write(error)) = result else {
        panic!("expected a terminal flush timeout");
    };
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    assert_eq!(calls, 3);
    assert!(state.writer_finished.load(Ordering::Acquire));
    assert!(!state.refused.load(Ordering::Acquire));
    assert_eq!(first.try_recv(), Ok(()));
    assert_eq!(second.try_recv(), Err(TryRecvError::Disconnected));
    assert_eq!(ack.try_recv(), Err(TryRecvError::Disconnected));
}

#[test]
fn gameplay_refusal_retries_only_the_unwritten_suffix() {
    let state = WriterState::default();
    let (writer, writes) = mpsc::channel();
    let receipt = enqueue_flush(&state, &writer);
    drop(writer);
    let mut calls = 0;
    run_writer(&state, writes, |bytes| {
        calls += 1;
        match calls {
            1 => Ok(2),
            2 => Err(io::ErrorKind::WouldBlock.into()),
            3 => {
                assert!(state.refused.load(Ordering::Acquire));
                assert!(state.flush_deadline.get().is_none());
                assert_eq!(receipt.try_recv(), Err(TryRecvError::Empty));
                assert_eq!(bytes, &[2, 3, 4, 5]);
                Ok(bytes.len())
            }
            _ => panic!("unexpected retry"),
        }
    })
    .unwrap();
    assert_eq!(calls, 3);
    assert_eq!(receipt.try_recv(), Ok(()));
    assert!(!state.refused.load(Ordering::Acquire));
    assert_eq!(state.backlog.load(Ordering::Relaxed), 0);
}

#[test]
fn terminal_queued_during_a_refusal_allows_recovery() {
    let state = WriterState::default();
    let (writer, writes) = mpsc::channel();
    let receipt = enqueue_flush(&state, &writer);
    let (written, ack) = mpsc::channel();
    let mut pending = Some((writer, terminal(written)));
    let mut calls = 0;
    run_writer(&state, writes, |bytes| {
        calls += 1;
        match calls {
            1 => Err(io::ErrorKind::WouldBlock.into()),
            2 => {
                assert!(state.refused.load(Ordering::Acquire));
                let (writer, job) = pending.take().unwrap();
                assert!(state.enqueue(&writer, job));
                assert!(state.flush_deadline.get().is_some());
                Ok(bytes.len())
            }
            3 => {
                assert_eq!(receipt.try_recv(), Ok(()));
                assert_eq!(ack.try_recv(), Err(TryRecvError::Empty));
                assert_eq!(bytes, &[0x06]);
                Ok(bytes.len())
            }
            _ => panic!("unexpected write after terminal"),
        }
    })
    .unwrap();
    assert_eq!(ack.try_recv(), Ok(()));
}

#[test]
fn terminal_does_not_extend_a_stop_and_close_aborts_immediately() {
    let state = WriterState::default();
    let stop = StopHandle::default();
    let start = Instant::now();
    stop.request_stop();
    assert!(!state.give_up_flush(&stop, start).unwrap());
    let (writer, _writes) = mpsc::channel();
    let (written, _ack) = mpsc::channel();
    assert!(state.enqueue(&writer, terminal(written)));
    let until = start + SOCKET_WRITE_TIMEOUT;
    assert_eq!(*state.flush_deadline.get().unwrap(), until);
    let just_before = until - Duration::from_nanos(1);
    assert!(!state.give_up_flush(&stop, just_before).unwrap());
    assert_eq!(
        state.give_up_flush(&stop, until).unwrap_err().kind(),
        io::ErrorKind::TimedOut
    );
    state.closed.store(true, Ordering::Relaxed);
    assert!(state.give_up_flush(&stop, until).unwrap());
}
