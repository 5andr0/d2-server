use std::{
    io::{self, Write},
    net::{TcpListener, TcpStream},
    num::NonZeroUsize,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, SyncSender},
    },
    thread::{self, ScopedJoinHandle},
    time::{Duration, Instant},
};

use crate::{
    session::{
        ADMISSION_TIMEOUT, Application, JoinTicket, SOCKET_POLL, SessionClock, SessionEnd,
        await_logon, check_admission_time, greet_connection, run_admitted_with_clock,
    },
    tick::NormalDispatchGate,
    transport::{Compression, Connection, SOCKET_WRITE_TIMEOUT},
};

const MAX_PENDING_PEERS: usize = 8;

/// Requests an orderly stop independently of session commands and the accepted-attempt limit.
#[derive(Clone, Default)]
pub struct StopHandle {
    requested: Arc<Mutex<bool>>,
    deadline: Option<Instant>,
    /// Set without the gate lock by [`owner_stops`], which runs on the panicking thread while
    /// the host may hold the gate.
    owner_panicked: Option<Arc<AtomicBool>>,
}

impl StopHandle {
    pub fn after(duration: Duration) -> io::Result<Self> {
        let deadline = Instant::now().checked_add(duration).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "host stop interval is too long",
            )
        })?;
        Ok(Self {
            deadline: Some(deadline),
            ..Self::default()
        })
    }

    /// A stop for test harnesses with no wall-clock deadline: it is requested when the
    /// thread that created it panics, so a failed client script cannot leave its host
    /// waiting, while a slow script on a loaded machine is never stopped mid-way. A harness
    /// whose host should stop at a readiness point calls [`Self::request_stop`] there.
    pub fn until_owner_panics() -> Self {
        let owner_panicked = Arc::new(AtomicBool::new(false));
        owner_stops::register(&owner_panicked);
        Self {
            owner_panicked: Some(owner_panicked),
            ..Self::default()
        }
    }

    pub fn request_stop(&self) {
        *self.requested.lock().expect("host stop gate poisoned") = true;
    }

    pub fn is_requested(&self) -> bool {
        self.while_running(|| ()).is_none()
    }

    pub(crate) fn while_running<T>(&self, operation: impl FnOnce() -> T) -> Option<T> {
        let requested = self.requested.lock().expect("host stop gate poisoned");
        if *requested
            || self
                .deadline
                .is_some_and(|deadline| Instant::now() >= deadline)
            || self
                .owner_panicked
                .as_ref()
                .is_some_and(|panicked| panicked.load(Ordering::Acquire))
        {
            None
        } else {
            let result = operation();
            drop(requested);
            Some(result)
        }
    }
}

/// The panic hook behind [`StopHandle::until_owner_panics`].
mod owner_stops {
    use std::{
        sync::{
            Arc, Mutex, Once, Weak,
            atomic::{AtomicBool, Ordering},
        },
        thread::{self, ThreadId},
    };

    static OWNED: Mutex<Vec<(ThreadId, Weak<AtomicBool>)>> = Mutex::new(Vec::new());
    static HOOK: Once = Once::new();

    pub(super) fn register(flag: &Arc<AtomicBool>) {
        HOOK.call_once(|| {
            let previous = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |info| {
                request_owned_by(thread::current().id());
                previous(info);
            }));
        });
        let mut owned = OWNED.lock().unwrap_or_else(|poison| poison.into_inner());
        owned.retain(|(_, flag)| flag.strong_count() > 0);
        owned.push((thread::current().id(), Arc::downgrade(flag)));
    }

    fn request_owned_by(owner: ThreadId) {
        // Only `register` holds the list, briefly and never across a panic.
        let owned = OWNED.lock().unwrap_or_else(|poison| poison.into_inner());
        for (_, flag) in owned.iter().filter(|(thread, _)| *thread == owner) {
            if let Some(flag) = flag.upgrade() {
                flag.store(true, Ordering::Release);
            }
        }
    }
}

#[derive(Default)]
struct HostState {
    mapped: AtomicBool,
    cancelled: AtomicBool,
}

struct CancelOnDrop<'a>(&'a AtomicBool);

impl Drop for CancelOnDrop<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

/// Accept transport peers concurrently while running a single admitted application session
/// on the calling thread. The optional limit counts accepted sockets, including rejections.
pub fn serve(
    listener: TcpListener,
    compression: Compression,
    ticket: &JoinTicket,
    application: &mut dyn Application,
    session_limit: Option<NonZeroUsize>,
) -> io::Result<()> {
    serve_with_stop(
        listener,
        compression,
        ticket,
        application,
        session_limit,
        &StopHandle::default(),
    )
}

/// Run the application host with an explicit stop source.
pub fn serve_with_stop(
    listener: TcpListener,
    compression: Compression,
    ticket: &JoinTicket,
    application: &mut dyn Application,
    session_limit: Option<NonZeroUsize>,
    stop: &StopHandle,
) -> io::Result<()> {
    crate::frame_pacing::raise_priority();
    listener.set_nonblocking(true)?;
    let started = Instant::now();
    let scale = crate::tick::time_scale();
    let mut dispatch = NormalDispatchGate::default();
    let state = HostState::default();
    let (admit, admitted) = mpsc::sync_channel(1);
    let attempt_limit = session_limit.map_or(usize::MAX, NonZeroUsize::get);
    let (session_result, pending_result) = thread::scope(|scope| -> io::Result<_> {
        let cancel_on_exit = CancelOnDrop(&state.cancelled);
        let acceptor = thread::Builder::new()
            .name("d2r-accept".into())
            .spawn_scoped(scope, || {
                accept_pending(
                    &listener,
                    compression,
                    ticket,
                    &state,
                    attempt_limit,
                    admit,
                    stop,
                )
            })?;

        let session_result = (|| {
            for mut connection in admitted {
                if stop.is_requested() {
                    return Ok(Some(connection));
                }
                let end = run_admitted_with_clock(
                    &mut connection,
                    ticket,
                    application,
                    0,
                    SessionClock::monotonic(&|| crate::tick::scaled_elapsed_millis(started, scale)),
                    &mut dispatch,
                    Some(stop),
                );
                state.mapped.store(false, Ordering::Release);
                let end = end?;
                if matches!(
                    end,
                    SessionEnd::HostStopped | SessionEnd::HostStoppedBeforeLoad
                ) {
                    println!("session ended: {end:?}");
                    return Ok(Some(connection));
                }
                drop(connection);
                println!("session ended: {end:?}");
            }
            Ok(None)
        })();
        drop(cancel_on_exit);
        // The application session has finished, and joining the acceptor recovers every
        // surviving pre-logon stream from its writer before any raw shutdown bytes go out.
        let pending_result = acceptor
            .join()
            .map_err(|_| io::Error::other("acceptor thread panicked"))?;
        Ok((session_result, pending_result))
    })?;
    drop(listener);

    let peers = match pending_result {
        Ok(peers) => peers,
        Err(error) => return session_result.and(Err(error)),
    };
    let (attached, result) = match session_result {
        Ok(attached) => (attached, Ok(())),
        Err(error) => (None, Err(error)),
    };
    for peer in attached.into_iter().chain(peers) {
        if let Err(error) = peer.shutdown_broadcast(Instant::now() + SOCKET_WRITE_TIMEOUT) {
            eprintln!("could not finish host shutdown for a peer: {error}");
        }
    }
    result
}

fn accept_pending(
    listener: &TcpListener,
    compression: Compression,
    ticket: &JoinTicket,
    state: &HostState,
    attempt_limit: usize,
    admit: SyncSender<Connection<TcpStream>>,
    stop: &StopHandle,
) -> io::Result<Vec<Connection<TcpStream>>> {
    thread::scope(|scope| {
        let mut workers: Vec<ScopedJoinHandle<'_, Option<Connection<TcpStream>>>> = Vec::new();
        let mut survivors = Vec::new();
        let mut attempts = 0;
        while attempts < attempt_limit
            && !state.cancelled.load(Ordering::Acquire)
            && !stop.is_requested()
        {
            for worker in workers.extract_if(.., |worker| worker.is_finished()) {
                survivors.extend(
                    worker
                        .join()
                        .map_err(|_| io::Error::other("pending peer thread panicked"))?,
                );
            }
            if workers.len() == MAX_PENDING_PEERS {
                thread::sleep(SOCKET_POLL);
                continue;
            }

            let Some(accepted) = stop.while_running(|| listener.accept()) else {
                break;
            };
            let socket = match accepted {
                Ok((socket, _)) => socket,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(SOCKET_POLL);
                    continue;
                }
                Err(error) => return Err(error),
            };
            let deadline = Instant::now() + ADMISSION_TIMEOUT;
            attempts += 1;
            let admit = admit.clone();
            let worker = thread::Builder::new()
                .name("d2r-pre-logon".into())
                .spawn_scoped(scope, move || {
                    match handle_pending(socket, compression, ticket, state, admit, deadline, stop)
                    {
                        Ok(peer) => peer,
                        Err(end) => {
                            println!("session ended: {end:?}");
                            None
                        }
                    }
                })?;
            workers.push(worker);
        }
        for worker in workers {
            survivors.extend(
                worker
                    .join()
                    .map_err(|_| io::Error::other("pending peer thread panicked"))?,
            );
        }
        Ok(survivors)
    })
}

fn handle_pending(
    socket: TcpStream,
    compression: Compression,
    ticket: &JoinTicket,
    state: &HostState,
    admit: SyncSender<Connection<TcpStream>>,
    deadline: Instant,
    stop: &StopHandle,
) -> Result<Option<Connection<TcpStream>>, SessionEnd> {
    socket
        .set_nonblocking(false)
        .map_err(SessionEnd::Transport)?;
    let mut connection = greet_connection(socket, compression, Some(deadline))?;
    let check_waiting = || {
        if stop.is_requested() {
            Err(SessionEnd::HostStopped)
        } else if state.cancelled.load(Ordering::Acquire) {
            Err(SessionEnd::Disconnected)
        } else {
            check_admission_time(deadline)
        }
    };
    let client_count = || u16::from(state.mapped.load(Ordering::Acquire));
    match await_logon(
        &mut connection,
        ticket,
        client_count,
        check_waiting,
        Some(deadline),
    ) {
        Ok(()) => {}
        Err(SessionEnd::HostStopped) => return Ok(Some(connection)),
        Err(end) => return Err(end),
    }
    connection
        .restore_session_timeouts(crate::tick::scaled_poll_sleep(
            SOCKET_POLL,
            crate::tick::time_scale(),
        ))
        .map_err(SessionEnd::Transport)?;
    wait_for_slot(connection, state, &admit, deadline, stop)
}

fn wait_for_slot(
    connection: Connection<TcpStream>,
    state: &HostState,
    admit: &SyncSender<Connection<TcpStream>>,
    deadline: Instant,
    stop: &StopHandle,
) -> Result<Option<Connection<TcpStream>>, SessionEnd> {
    let mut waiting = Some(connection);
    loop {
        if stop.is_requested() {
            return Ok(waiting);
        }
        check_admission_time(deadline)?;
        if state.cancelled.load(Ordering::Acquire) {
            return Err(SessionEnd::Disconnected);
        }
        let Some(reserved) = stop.while_running(|| {
            if Instant::now() >= deadline || state.cancelled.load(Ordering::Acquire) {
                return false;
            }
            if state
                .mapped
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
            {
                // Publish the full connection under the same gate as stop and accept.
                let connection = waiting.take().expect("admission socket already handed off");
                if admit.try_send(connection).is_err() {
                    state.mapped.store(false, Ordering::Release);
                }
                return true;
            }
            false
        }) else {
            return Ok(waiting);
        };
        if reserved {
            return Ok(None);
        }
        thread::sleep(
            deadline
                .saturating_duration_since(Instant::now())
                .min(SOCKET_POLL),
        );
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};

    use d2_gs::d2gs::GameLogon;

    use super::*;

    #[test]
    fn an_owner_panic_stops_only_the_handles_its_thread_created() {
        let survivor = StopHandle::until_owner_panics();
        let created = std::thread::spawn(|| {
            let owned = StopHandle::until_owner_panics();
            let host = owned.clone();
            // The host holds the gate while the owner fails: the stop must still land.
            let (holding, held) = mpsc::sync_channel(0);
            let (release, released) = mpsc::sync_channel::<()>(0);
            let server = std::thread::spawn(move || {
                host.while_running(|| {
                    holding.send(()).unwrap();
                    released.recv().unwrap();
                })
                .unwrap();
                host
            });
            held.recv().unwrap();
            let unwound = std::panic::catch_unwind(|| panic!("scripted owner failure"));
            assert!(unwound.is_err());
            release.send(()).unwrap();
            server.join().unwrap()
        })
        .join()
        .unwrap();
        assert!(created.is_requested());
        assert!(!survivor.is_requested());
    }

    #[test]
    fn a_validated_peer_waiting_for_the_slot_keeps_its_socket_at_stop() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut peer = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let (socket, _) = listener.accept().unwrap();
        let deadline = Instant::now() + ADMISSION_TIMEOUT;
        let mut connection =
            greet_connection(socket, Compression::Huffman, Some(deadline)).unwrap();
        let mut greeting = [0; 2];
        peer.read_exact(&mut greeting).unwrap();
        assert_eq!(greeting, [0xaf, 0x01]);

        let logon = GameLogon {
            game_hash: 52_526,
            game_token: 1,
            character_class: 0,
            locale: 0,
            character_name: "Waiting",
        };
        let ticket =
            JoinTicket::new(logon.game_hash, logon.game_token, logon.character_name).unwrap();
        peer.write_all(&logon.encode().unwrap()).unwrap();
        await_logon(
            &mut connection,
            &ticket,
            || 1,
            || check_admission_time(deadline),
            Some(deadline),
        )
        .unwrap();

        let state = HostState::default();
        state.mapped.store(true, Ordering::Release);
        let (admit, admitted) = mpsc::sync_channel(1);
        let stop = StopHandle::default();
        stop.request_stop();
        let connection = wait_for_slot(connection, &state, &admit, deadline, &stop)
            .unwrap()
            .expect("stop discarded a validated waiting socket");
        assert!(matches!(
            admitted.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
        assert!(state.mapped.load(Ordering::Acquire));

        connection
            .shutdown_broadcast(Instant::now() + SOCKET_WRITE_TIMEOUT)
            .unwrap();
        let mut wire = Vec::new();
        peer.read_to_end(&mut wire).unwrap();
        assert_eq!(wire, [0xb0]);
    }
}

pub fn announce(listener: &TcpListener) -> io::Result<()> {
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "listening on {}", listener.local_addr()?)?;
    stdout.flush()
}
