use super::*;

struct Report {
    frame: u32,
    before: Vec<bool>,
    after: Vec<bool>,
    ready: Vec<Peer>,
}

struct WriterObserver<'a> {
    app: &'a mut PairedCharacterAdmission,
    loaded: Vec<Peer>,
    before: Vec<bool>,
    after: Vec<bool>,
    reports: mpsc::Sender<Report>,
}

impl MultiPeerApplication for WriterObserver<'_> {
    fn game_flags(&self, peer: Peer) -> s2c::GameFlags {
        self.app.game_flags(peer)
    }

    fn load(&mut self, peer: Peer) -> io::Result<ApplicationLoad> {
        let load = self.app.load(peer)?;
        assert!(matches!(load, ApplicationLoad::ReadyGrouped(_)));
        self.loaded.push(peer);
        Ok(load)
    }

    fn frame_started(&mut self, frame: u32, peers: &mut dyn Iterator<Item = Peer>) {
        self.app.frame_started(frame, peers);
    }

    fn advance(&mut self, frame: u32, inputs: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
        assert!(inputs.is_empty());
        self.before = self
            .loaded
            .iter()
            .map(|&p| self.app.owner_ready_for_load_complete(p))
            .collect();
        let mut replies = self.app.advance(frame, inputs)?;
        self.after = self
            .loaded
            .iter()
            .map(|&p| self.app.owner_ready_for_load_complete(p))
            .collect();
        assert!(replies.is_empty());
        // Sent after this frame's 04, in the same writer job. Reading the *next*
        // job's marker proves that the writer finished the earlier job and its receipt.
        replies.extend(self.loaded.iter().map(|peer| PeerReply {
            to: peer.connection,
            message: ServerMessage::GoldSmall(s2c::GoldSmall {
                amount: u8::try_from(frame).unwrap(),
            }),
        }));
        Ok(replies)
    }

    fn owner_ready_for_load_complete(&self, peer: Peer) -> bool {
        self.app.owner_ready_for_load_complete(peer)
    }

    fn observe_ready_peers_with_budget(
        &mut self,
        frame: u32,
        peers: &mut dyn Iterator<Item = Peer>,
        remaining: &dyn Fn(ConnectionId) -> usize,
    ) -> Vec<PeerReply> {
        let ready: Vec<_> = peers.collect();
        let output =
            self.app
                .observe_ready_peers_with_budget(frame, &mut ready.iter().copied(), remaining);
        self.reports
            .send(Report {
                frame,
                before: self.before.clone(),
                after: self.after.clone(),
                ready,
            })
            .unwrap();
        output
    }

    fn advance_bound_ready_owner(&mut self, peer: Peer, frame: u32, walks: &[ReadyOwnerWalk]) {
        assert!(walks.is_empty());
        self.app.advance_bound_ready_owner(peer, frame, walks);
    }

    fn save(&mut self, peer: Peer) -> io::Result<()> {
        self.app.save(peer)
    }

    fn fixed_peer_departed(&mut self, peer: Peer, cause: multi_peer::DepartureCause) {
        self.app.fixed_peer_departed(peer, cause);
    }
}

#[test]
fn generated_floor_fixed_host_observes_only_acknowledged_owners_without_input() {
    let fixture = FloorFixture::new();
    for compression in [Compression::Raw, Compression::Huffman] {
        let (authorized, mut app) = fixture.pair();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = host::StopHandle::until_owner_panics();
        let clock = AtomicU64::new(0);
        let samples = AtomicU64::new(0);
        let (send_report, reports) = mpsc::channel();

        thread::scope(|scope| {
            let server = scope.spawn(|| {
                let mut observer = WriterObserver {
                    app: &mut app,
                    loaded: Vec::new(),
                    before: Vec::new(),
                    after: Vec::new(),
                    reports: send_report,
                };
                let coordinator = thread::current().id();
                multi_peer::run_with_clock(
                    listener,
                    compression,
                    &authorized,
                    &mut observer,
                    &stop,
                    || {
                        if thread::current().id() == coordinator {
                            samples.fetch_add(1, Ordering::Release);
                        }
                        clock.load(Ordering::Acquire)
                    },
                )
            });
            let enter = |seat: usize| {
                let (mut client, id) = begin_hosted_assignment(
                    address,
                    compression,
                    [NAME, PEER_NAME][seat],
                    (seat + 1) as u32,
                    Some(ACT),
                    |_| {},
                );
                expect_room_visibility(&mut client, [17, 23], true);
                expect_reassign(&mut client, id, ENTRIES[seat]);
                client
            };
            let step = |frame: u32| {
                clock.store(
                    u64::from(frame) * u64::from(FRAME_MILLIS),
                    Ordering::Release,
                );
                let r = reports.recv_timeout(TIMEOUT).unwrap();
                assert_eq!(r.frame, frame);
                r
            };
            let marker = |client: &mut Inbound<TcpStream>, frame: u8| {
                assert_eq!(receive_frame(client), [0x19, frame]);
            };
            let first = Peer {
                identity: PRIMARY_CHARACTER,
                connection: ConnectionId(1),
            };
            let second = Peer {
                identity: SECONDARY_CHARACTER,
                connection: ConnectionId(2),
            };
            let mut a = enter(0);
            let anchor = samples.load(Ordering::Acquire) + 4;
            let deadline = Instant::now() + TIMEOUT;
            while samples.load(Ordering::Acquire) < anchor {
                assert!(Instant::now() < deadline);
                thread::yield_now();
            }

            let dispatch = step(1);
            assert_eq!(dispatch.before, [false]);
            assert_eq!(dispatch.after, [true]);
            assert!(dispatch.ready.is_empty());
            assert_eq!(receive_frame(&mut a), [4]);
            marker(&mut a, 1);
            let r = step(2);
            assert!(r.ready.is_empty() || r.ready == [first]);
            marker(&mut a, 2);
            assert_eq!(step(3).ready, [first]);
            marker(&mut a, 3);

            let mut b = enter(1);
            let dispatch = step(4);
            assert_eq!(dispatch.before, [true, true]); // Shared world was already populated.
            assert_eq!(dispatch.after, [true, true]);
            assert_eq!(dispatch.ready, [first]); // New 04 pending, sibling still observing.
            assert_eq!(receive_frame(&mut b), [4]);
            marker(&mut a, 4);
            marker(&mut b, 4);
            let r = step(5);
            assert!(r.ready == [first] || r.ready == [first, second]);
            marker(&mut a, 5);
            marker(&mut b, 5);
            assert_eq!(step(6).ready, [first, second]);
            stop.request_stop();
            server.join().unwrap().unwrap();
        });
        assert_eq!(paired_positions(&app), [None, None]);
        fixture.check_files();
    }
}
