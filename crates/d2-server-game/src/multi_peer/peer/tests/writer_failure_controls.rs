use std::cell::RefCell;

use super::*;

fn observation(notify: Sender<()>) -> Job {
    Job::packets(
        vec![ServerMessage::LoadComplete(s2c::LoadComplete {})],
        Completion::OrdinaryWritten {
            notify,
            load_complete: true,
            observation_written: None,
        },
    )
}

struct FailingWriter<'a> {
    greeted: bool,
    state: &'a WriterState,
    sender: &'a Sender<Job>,
    pending: &'a RefCell<Vec<Receiver<()>>>,
}

impl Read for FailingWriter<'_> {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        panic!("queued output should run before any input");
    }
}

impl Write for FailingWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if !self.greeted {
            self.greeted = true;
            return Ok(bytes.len());
        }

        // The in-flight job has already left the queue. Admit eight genuine
        // jobs while its write is in progress, then fail before another dequeue.
        assert_eq!(self.state.queued.load(Ordering::Relaxed), 0);
        for _ in 0..WRITER_JOBS {
            let (notify, receipt) = mpsc::channel();
            assert_eq!(
                self.state.try_enqueue(self.sender, observation(notify)),
                Ok(())
            );
            assert_eq!(receipt.try_recv(), Err(TryRecvError::Empty));
            self.pending.borrow_mut().push(receipt);
        }
        let (notify, _receipt) = mpsc::channel();
        assert_eq!(
            self.state.try_enqueue(self.sender, observation(notify)),
            Err(WriterQueueError::Full)
        );
        Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "scripted writer loss",
        ))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl TimedWrite for FailingWriter<'_> {
    fn set_write_timeout(&mut self, _: Duration) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn failed_writer_reports_disconnected_with_eight_stale_ordinary_jobs() {
    let state = WriterState::default();
    let (writer, writes) = mpsc::channel();
    let (input, _inputs) = mpsc::sync_channel(FRAME_INPUTS);
    let pending = RefCell::new(Vec::new());
    let stream = FailingWriter {
        greeted: false,
        state: &state,
        sender: &writer,
        pending: &pending,
    };
    let mut connection = Connection::greet(stream, Compression::Raw).unwrap();
    let (notify, in_flight) = mpsc::channel();
    assert_eq!(state.try_enqueue(&writer, observation(notify)), Ok(()));

    let error = run_io::<{ cfg!(windows) }>(
        &mut connection,
        writes,
        input,
        &StopHandle::default(),
        &state,
        &|| 0,
        &Catalogue::default(),
        Instant::now() + ADMISSION_TIMEOUT,
    )
    .unwrap_err();
    let PeerError::Write(error) = error else {
        panic!("expected a writer failure");
    };
    assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
    assert!(state.writer_finished.load(Ordering::Acquire));
    assert_eq!(state.queued.load(Ordering::Relaxed), WRITER_JOBS);
    assert_eq!(in_flight.try_recv(), Err(TryRecvError::Disconnected));
    assert_eq!(pending.borrow().len(), WRITER_JOBS);
    for receipt in pending.borrow().iter() {
        assert_eq!(receipt.try_recv(), Err(TryRecvError::Disconnected));
    }

    let (notify, rejected) = mpsc::channel();
    assert_eq!(
        state.try_enqueue(&writer, observation(notify)),
        Err(WriterQueueError::Disconnected)
    );
    assert_eq!(rejected.try_recv(), Err(TryRecvError::Disconnected));
    assert_eq!(state.queued.load(Ordering::Relaxed), WRITER_JOBS);
}
