//! Two game slots on the realm host's single control and data loop.

use std::ops::RangeInclusive;

use super::*;

const MAX_POOL_SEATS: usize = MAX_GAME_SLOTS * MAX_REALM_SEATS;

type ClaimRegistry = Mutex<[Option<Arc<ClaimSlot>>; MAX_GAME_SLOTS]>;

// The slot number may be reused. Its claim state belongs to one immutable game
// generation and is never shared with its replacement.
struct ClaimSlot {
    slot: usize,
    game_id: u16,
    bank: Mutex<SeatBank<Admission>>,
    window: Arc<InitialFrameWindow>,
    lifecycle: SyncSender<Lifecycle>,
    promotion: PromotionGate,
}

struct PoolGame {
    hosted: HostedGame,
    claim: Arc<ClaimSlot>,
    events: Receiver<Lifecycle>,
}

struct Pool<'a> {
    games: [Option<PoolGame>; MAX_GAME_SLOTS],
    claims: &'a ClaimRegistry,
    ids: RangeInclusive<u16>,
    capacity: usize,
}

struct PoolApplication<'a> {
    claims: &'a ClaimRegistry,
    catalogue: Option<Arc<Catalogue>>,
    attached: [Option<PoolPeer>; MAX_POOL_SEATS],
    progress: [GameProgress; MAX_GAME_SLOTS],
    last_vacancy_dispatch: u32,
}

struct PoolPeer {
    claim: Arc<ClaimSlot>,
    character: AttachedCharacter,
}

#[derive(Default)]
struct GameProgress {
    claim: Option<Arc<ClaimSlot>>,
    last_unit_id: u32,
    frame: u32,
    checkpoint: bool,
    vacancy: EmptyGameAge,
}

pub(super) fn serve(
    listener: TcpListener,
    compression: Compression,
    control: &mut Control,
    tables: &Tables,
    capacity: usize,
    stop_at: StopAt,
    ids: RangeInclusive<u16>,
) -> io::Result<()> {
    let data_listener = listener.try_clone()?;
    let claims = ClaimRegistry::default();
    let stop = StopHandle::default();
    let claims = &claims;
    let stop = &stop;
    let mut pool = Pool {
        games: Default::default(),
        claims,
        ids,
        capacity,
    };
    let catalogue = control.catalogue.clone();
    thread::scope(|scope| {
        let worker = thread::Builder::new()
            .name("d2r-realm-pool-data".into())
            .spawn_scoped(scope, move || {
                let mut application = PoolApplication::new(claims);
                application.catalogue = catalogue;
                let identities: Vec<_> = (0..MAX_GAME_SLOTS)
                    .flat_map(|slot| {
                        (0..capacity).map(move |index| {
                            PeerIdentity((slot * MAX_REALM_SEATS + index + 1) as u16)
                        })
                    })
                    .collect();
                multi_peer::run_realm_pool_with_compression(
                    data_listener,
                    compression,
                    &identities,
                    &mut application,
                    stop,
                )
            })?;
        let control_result = control
            .publish()
            .and_then(|()| crate::host::announce(&listener))
            .and_then(|()| pool.poll(control, tables, stop_at, || worker.is_finished()));
        if let Some(catalogue) = &control.catalogue {
            catalogue.clear();
        }
        stop.request_stop();
        let data_result = worker
            .join()
            .map_err(|_| io::Error::other("realm pool data worker panicked"))
            .and_then(|result| result);
        let cleanup = pool.finish(control);
        control_result.and(data_result).and(cleanup)
    })
}

impl PoolGame {
    fn new(slot: usize, game_id: u16, capacity: usize, create: &wire::Create) -> Self {
        let (lifecycle, events) = sync_channel(lifecycle_capacity(capacity));
        let identity_offset = slot * MAX_REALM_SEATS;
        let mut bank = SeatBank::with_identity_offset(capacity, identity_offset);
        let window = Arc::clone(&bank.initial_frame_window);
        let mut hosted = HostedGame::new(game_id, identity_offset);
        hosted.create(create, &mut bank);
        let claim = Arc::new(ClaimSlot {
            slot,
            game_id,
            bank: Mutex::new(bank),
            window,
            lifecycle,
            promotion: PromotionGate::default(),
        });
        Self {
            hosted,
            claim,
            events,
        }
    }
}

impl ClaimSlot {
    fn retire(&self, peer: Peer, last: bool) -> io::Result<()> {
        if last {
            // Block further claims before notifying control. The bank remains
            // available to the queued final save until Retired is consumed.
            self.promotion.seal();
        }
        relay_lifecycle(&self.lifecycle, Lifecycle::Retired(peer))
    }
}

impl Pool<'_> {
    fn poll(
        &mut self,
        control: &mut Control,
        tables: &Tables,
        stop_at: StopAt,
        data_finished: impl Fn() -> bool,
    ) -> io::Result<()> {
        let should_stop = || data_finished() || stop_at.due(Instant::now());
        let mut next_heartbeat = Instant::now() + HEARTBEAT_INTERVAL;
        loop {
            if should_stop() || self.maintain(control)? {
                return Ok(());
            }
            if Instant::now() >= next_heartbeat {
                control.publish()?;
                next_heartbeat = Instant::now() + HEARTBEAT_INTERVAL;
            }
            for _ in 0..REQUESTS_PER_PASS {
                if should_stop() || self.maintain(control)? {
                    return Ok(());
                }
                let Some(packet) = control.store.pop_request(control.gsid)? else {
                    break;
                };
                self.handle(control, &packet, tables)?;
            }
            thread::sleep(CONTROL_POLL);
        }
    }

    fn handle(
        &mut self,
        control: &mut Control,
        packet: &[u8],
        tables: &Tables,
    ) -> io::Result<()> {
        let Some(request) = control.decode_request(packet)? else {
            return Ok(());
        };
        match &request.kind {
            RequestKind::Create(create) => {
                let Some(slot) = self.games.iter().position(Option::is_none) else {
                    return control
                        .store
                        .put_reply(request.seqno, &request.reply(SERVER_FULL, 0));
                };
                let Some(id) = self.ids.next() else {
                    return control
                        .store
                        .put_reply(request.seqno, &request.reply(SERVER_FULL, 0));
                };
                let game = PoolGame::new(slot, id, self.capacity, create);
                let claim = Arc::clone(&game.claim);
                // Record creation before an operation whose result might be lost. Cleanup can
                // still close this exact game even if its CREATE reply fails.
                self.games[slot] = Some(game);
                self.claims.lock().map_err(|_| registry_error())?[slot] = Some(claim);
                control
                    .store
                    .put_reply(request.seqno, &request.reply(SUCCESS, id))?;
                if let Some(catalogue) = &control.catalogue {
                    catalogue.publish(slot, id, &create.game_name, create.password.is_empty());
                }
                self.update_heartbeat(control);
                control.publish()
            }
            RequestKind::Join(join) => {
                let Some(entry) = self.games.iter_mut().flatten().find(|entry| {
                    entry.claim.game_id == join.game_id && entry.claim.game_id == join.token
                }) else {
                    return control
                        .store
                        .put_reply(request.seqno, &request.reply(REFUSED, 0));
                };
                let seats = ControlSeats {
                    bank: &entry.claim.bank,
                    lifecycle: &entry.events,
                    promotion: Some(&entry.claim.promotion),
                };
                entry.hosted.offer(control, &request, join, tables, &seats)
            }
        }
    }

    /// Drain addressed retirements first. A game can release capacity only after
    /// its bank is sealed, its last data owner has retired, and CLOSE is confirmed.
    fn maintain(&mut self, control: &mut Control) -> io::Result<bool> {
        let now = Instant::now();
        let mut changed = false;
        for (slot, entry) in self.games.iter_mut().enumerate() {
            let Some(game) = entry else {
                continue;
            };
            let seats = ControlSeats {
                bank: &game.claim.bank,
                lifecycle: &game.events,
                promotion: Some(&game.claim.promotion),
            };
            game.hosted.drain_lifecycle(control, &seats)?;
            let closed = {
                let mut bank = seats.current()?;
                bank.expire_and_seal(now, seats.promotion) && bank.attached_peers().is_empty()
            };
            if closed {
                game.hosted.close(control)?;
                self.claims.lock().map_err(|_| registry_error())?[slot] = None;
                *entry = None;
                changed = true;
                continue;
            }

            for event in game.hosted.membership.present(now) {
                control.publish_membership(game.claim.game_id, event)?;
            }
        }
        self.update_heartbeat(control);
        let finished = self.ids.is_empty() && control.heartbeat.live == 0;
        if changed && !finished {
            control.publish()?;
        }
        Ok(finished)
    }

    fn update_heartbeat(&self, control: &mut Control) {
        let live = self.games.iter().flatten().count();
        control.heartbeat.live = live as u32;
        control.heartbeat.full = u8::from(live == MAX_GAME_SLOTS || self.ids.is_empty());
    }

    fn finish(&mut self, control: &mut Control) -> io::Result<()> {
        // The saves still commit one by one; the events and the heartbeat go in one write.
        control.begin_exit();
        let mut result = Ok(());
        for entry in self.games.iter_mut().filter_map(Option::take) {
            let PoolGame {
                mut hosted,
                claim,
                events,
            } = entry;
            let seats = ControlSeats {
                bank: &claim.bank,
                lifecycle: &events,
                promotion: Some(&claim.promotion),
            };
            let membership = hosted.finish_membership(control, &seats);
            let close = hosted.close(control);
            result = result.and(membership).and(close);
        }
        result.and(control.end_exit())
    }
}

fn registry_error() -> io::Error {
    io::Error::other("realm game slot lock poisoned")
}

impl MultiPeerApplication for PoolApplication<'_> {
    fn realm_catalogue(&self) -> Option<Arc<RealmCatalogue>> {
        self.catalogue.as_ref().map(Catalogue::reader)
    }

    fn claim_realm(
        &mut self,
        connection: ConnectionId,
        request: &JoinGame,
        available: &[PeerIdentity],
    ) -> io::Result<RealmClaim> {
        let claim = match self.claims.try_lock() {
            Ok(known) => known
                .iter()
                .flatten()
                .find(|claim| claim.game_id == request.game_id)
                .map(Arc::clone),
            Err(TryLockError::WouldBlock) => return Ok(RealmClaim::Deferred),
            Err(TryLockError::Poisoned(_)) => return Err(registry_error()),
        };
        let Some(claim) = claim.filter(|claim| !claim.promotion.is_sealed()) else {
            return Ok(RealmClaim::Rejected);
        };
        let mut bank = match claim.bank.try_lock() {
            Ok(bank) => bank,
            Err(TryLockError::WouldBlock) => return Ok(RealmClaim::Deferred),
            Err(TryLockError::Poisoned(_)) => {
                return Err(io::Error::other("realm seat lock poisoned"));
            }
        };
        if bank.closed {
            return Ok(RealmClaim::Rejected);
        }
        let now = Instant::now();
        let Some(index) = (0..bank.capacity).find(|&index| {
            available.contains(&bank.identity(index)) && bank.slots[index].matches(request, now)
        }) else {
            return Ok(RealmClaim::Rejected);
        };
        let identity = bank.identity(index);
        let attached = &mut self.attached[pool_index(identity)?];
        if attached.is_some() {
            return Err(io::Error::other(
                "realm attempted to replace an attached connection",
            ));
        }
        let progress = &mut self.progress[claim.slot];
        progress.select_claim(&claim);
        let unit_id = progress
            .last_unit_id
            .checked_add(1)
            .and_then(NonZeroU32::new)
            .ok_or_else(|| io::Error::other("realm unit IDs exhausted"))?;
        let Some(character) = bank.attach(index, connection, request, now) else {
            return Ok(RealmClaim::Rejected);
        };
        drop(bank);
        let peer = Peer {
            identity,
            connection,
        };
        let account = character.fence.identity.account.clone();
        let (ticket, application, saves) =
            character.announce(&claim.lifecycle, peer, now, None)?;
        progress.last_unit_id = unit_id.get();
        let character = AttachedCharacter {
            peer,
            pending_unit_id: Some(unit_id),
            unit_id: None,
            application,
            saves,
            sale: None,
            pending_death_save: None,
            cleanup_result: None,
            account,
        };
        *attached = Some(PoolPeer {
            claim: Arc::clone(&claim),
            character,
        });
        if let Some(catalogue) = &self.catalogue {
            catalogue.set_attached_count(claim.game_id, self.attached_count(&claim));
        }
        Ok(RealmClaim::Accepted(AuthorizedPeer { identity, ticket }))
    }

    fn retire(&mut self, peer: Peer) -> io::Result<()> {
        let index = pool_index(peer.identity)?;
        let slot = &mut self.attached[index];
        let Some(retired) = slot.take_if(|entry| entry.character.peer == peer) else {
            return Err(io::Error::other("realm retired an unknown character"));
        };
        let remaining = self.attached_count(&retired.claim);
        if let Some(catalogue) = &self.catalogue {
            catalogue.set_attached_count(retired.claim.game_id, remaining);
        }
        retired.claim.retire(peer, remaining == 0)
    }

    fn game_flags(&self, peer: Peer) -> s2c::GameFlags {
        // The transport requests this only for the peer just accepted by claim_realm.
        self.peer(peer).map_or_else(
            |_| s2c::GameFlags::default(),
            |entry| entry.character.application.game_flags(),
        )
    }

    fn load(&mut self, peer: Peer) -> io::Result<ApplicationLoad> {
        self.peer_mut(peer)?.character.load()
    }

    fn clock_announced_games(&self) -> bool {
        true
    }

    fn begin_announced_frame(&mut self) -> io::Result<()> {
        // A CREATE published after this snapshot starts on the next accepted frame.
        let claims = self.claims.lock().map_err(|_| registry_error())?.clone();
        for (progress, claim) in self.progress.iter_mut().zip(&claims) {
            progress.start_frame(claim.as_ref());
        }
        Ok(())
    }

    fn finish_announced_frame(&mut self, now: u32) {
        let dispatch = now.wrapping_sub(self.last_vacancy_dispatch) >= FRAME_MILLIS;
        let mut dispatched = false;
        for progress in &mut self.progress {
            // A frame with no eligible survivors cannot carry its checkpoint forward.
            progress.checkpoint = false;
            if !dispatch {
                continue;
            }
            let Some(claim) = progress.claim.as_ref().filter(|claim| {
                claim.window.is_published()
                    && !claim.window.is_due()
                    && !claim.promotion.is_sealed()
            }) else {
                continue;
            };
            // Normal dispatch consumes the interval for any live game in this frame.
            dispatched = true;
            if claim.window.is_armed() {
                claim
                    .window
                    .sample_vacancy(progress.frame, now, &mut progress.vacancy);
            }
        }
        if dispatched {
            self.last_vacancy_dispatch = now;
        }
    }

    fn advance(&mut self, _: u32, inputs: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
        for input in inputs {
            self.peer_mut(input.peer)?
                .character
                .application
                .apply_command(&input.message);
        }
        Ok(Vec::new())
    }

    fn queue_active_pongs(&self, peer: Peer) -> bool {
        self.peer(peer)
            .is_ok_and(|entry| entry.character.application.queue_active_pongs())
    }

    fn leave_precedes_pending_hotkeys(&self) -> bool {
        true
    }

    fn save(&mut self, peer: Peer) -> io::Result<()> {
        let entry = self.peer_mut(peer)?;
        entry.character.save(&entry.claim.lifecycle, Vec::new())
    }

    fn save_frame_checkpoints(
        &mut self,
        _: u32,
        survivors: &mut dyn Iterator<Item = Peer>,
        watchdog_expiries: &[Peer],
    ) -> io::Result<()> {
        let periodic = self.take_periodic_checkpoints();
        if watchdog_expiries.is_empty() && !periodic.contains(&true) {
            return Ok(());
        }
        let timed_out_games = watchdog_expiries
            .iter()
            .map(|&peer| self.peer(peer).map(|entry| entry.claim.as_ref()))
            .collect::<io::Result<Vec<_>>>()?;
        for peer in survivors {
            let entry = self.peer(peer)?;
            let slot = entry.claim.slot;
            if self.progress[slot].should_checkpoint(&entry.claim, periodic[slot], &timed_out_games)
            {
                entry.character.checkpoint(&entry.claim.lifecycle)?;
            }
        }
        Ok(())
    }
}

impl<'a> PoolApplication<'a> {
    fn attached_count(&self, claim: &Arc<ClaimSlot>) -> usize {
        self.attached
            .iter()
            .flatten()
            .filter(|entry| Arc::ptr_eq(&entry.claim, claim))
            .count()
    }

    fn new(claims: &'a ClaimRegistry) -> Self {
        Self {
            claims,
            catalogue: None,
            attached: [const { None }; MAX_POOL_SEATS],
            progress: Default::default(),
            last_vacancy_dispatch: 0,
        }
    }

    fn take_periodic_checkpoints(&mut self) -> [bool; MAX_GAME_SLOTS] {
        self.progress
            .each_mut()
            .map(|progress| std::mem::take(&mut progress.checkpoint))
    }

    fn peer(&self, peer: Peer) -> io::Result<&PoolPeer> {
        self.attached[pool_index(peer.identity)?]
            .as_ref()
            .filter(|entry| entry.character.peer == peer)
            .ok_or_else(|| io::Error::other("realm character is not attached to this connection"))
    }

    fn peer_mut(&mut self, peer: Peer) -> io::Result<&mut PoolPeer> {
        self.attached[pool_index(peer.identity)?]
            .as_mut()
            .filter(|entry| entry.character.peer == peer)
            .ok_or_else(|| io::Error::other("realm character is not attached to this connection"))
    }
}

impl GameProgress {
    fn select_claim(&mut self, claim: &Arc<ClaimSlot>) {
        if !self.matches_claim(claim) {
            *self = Self {
                claim: Some(Arc::clone(claim)),
                ..Self::default()
            };
        }
    }

    fn start_frame(&mut self, claim: Option<&Arc<ClaimSlot>>) {
        let Some(claim) = claim else {
            *self = Self::default();
            return;
        };
        self.select_claim(claim);
        self.frame = self.frame.wrapping_add(1);
        self.checkpoint = self.frame.is_multiple_of(multi_peer::PERIODIC_SAVE_FRAMES);
    }

    fn matches_claim(&self, game: &ClaimSlot) -> bool {
        self.claim
            .as_deref()
            .is_some_and(|claim| std::ptr::eq(claim, game))
    }

    fn should_checkpoint(
        &self,
        game: &ClaimSlot,
        periodic: bool,
        timed_out_games: &[&ClaimSlot],
    ) -> bool {
        self.matches_claim(game)
            && (periodic
                || timed_out_games
                    .iter()
                    .any(|&timed_out| std::ptr::eq(game, timed_out)))
    }
}

fn pool_index(identity: PeerIdentity) -> io::Result<usize> {
    usize::from(identity.0)
        .checked_sub(1)
        .filter(|index| *index < MAX_POOL_SEATS)
        .ok_or_else(|| io::Error::other("unknown realm pool seat identity"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::realm::tests::fixture_image;

    #[test]
    fn last_retirement_queues_after_save_during_an_inflight_ack() {
        let create = wire::Create {
            ladder: false,
            expansion: true,
            difficulty: 0,
            hardcore: false,
            edition: 3,
            game_name: "Fixture".into(),
            password: Vec::new(),
            description: Vec::new(),
            zone_creator: None,
        };
        let game = PoolGame::new(1, 41002, 2, &create);
        let mut bank = game.claim.bank.lock().unwrap();
        let peer = Peer {
            identity: bank.identity(0),
            connection: ConnectionId(10),
        };
        assert_eq!(peer.identity, PeerIdentity(9));
        let fence = SaveFence {
            identity: RealmIdentity {
                account: "fixture".into(),
                character: "Fixture".into(),
            },
            revision: 1,
        };
        bank.slots[0] = Seat::Attached {
            fence: fence.clone(),
            connection: peer.connection,
            terminal_save_seen: false,
        };
        assert!(game.claim.promotion.begin_ack());
        let capture = CaptureSaves {
            peer,
            fence: fence.clone(),
            checkpoint_pending: Arc::default(),
            death_pending: Arc::default(),
        };
        let claim = &game.claim;
        thread::scope(|scope| {
            let (done, completion) = sync_channel(1);
            let worker = scope.spawn(move || {
                let result = capture
                    .relay(&claim.lifecycle, Some(fixture_image(true)), true)
                    .and_then(|()| claim.retire(peer, true));
                done.send(result).unwrap();
            });
            let result = completion.recv_timeout(Duration::from_secs(5));
            // Simulated control I/O holds this exact bank across its ACK. Release first
            // on failure too, so a regression cannot strand the test worker.
            drop(bank);
            worker.join().unwrap();
            result
                .expect("retirement waited for the ACK bank lock")
                .unwrap();
        });
        assert!(claim.promotion.is_sealed());
        assert!(!claim.promotion.begin_ack());
        let mut bank = claim.bank.lock().unwrap();
        let Lifecycle::Save(save) = game.events.try_recv().unwrap() else {
            panic!("terminal save must precede retirement");
        };
        assert_eq!(save.peer, peer);
        assert!(save.checkpoint.is_none());
        assert!(bank.accept_save(save.peer, &save.fence, true));
        let Lifecycle::Retired(retired) = game.events.try_recv().unwrap() else {
            panic!("retirement must follow its terminal save");
        };
        assert_eq!(retired, peer);
        bank.retire(retired).unwrap();
        assert!(bank.closed);
        assert!(bank.attached_peers().is_empty());
    }

    fn clock_fixture_game(slot: usize, game_id: u16) -> PoolGame {
        PoolGame::new(
            slot,
            game_id,
            2,
            &wire::Create {
                ladder: false,
                expansion: true,
                difficulty: 0,
                hardcore: false,
                edition: 3,
                game_name: "Fixture".into(),
                password: Vec::new(),
                description: Vec::new(),
                zone_creator: None,
            },
        )
    }

    #[test]
    fn announced_frames_age_from_create_and_discard_empty_checkpoints() {
        let first = clock_fixture_game(0, 41001);
        let second = clock_fixture_game(1, 41002);
        let replacement = clock_fixture_game(0, 41003);
        let claims = ClaimRegistry::new([Some(Arc::clone(&first.claim)), None]);
        let mut application = PoolApplication::new(&claims);
        let cadence = multi_peer::PERIODIC_SAVE_FRAMES;
        let cold_frames = 80;

        for frame in 1..=cadence + cold_frames + 1 {
            application.begin_announced_frame().unwrap();
            if frame == cold_frames {
                assert_eq!(application.progress[0].frame, cold_frames);
                assert!(application.progress[1].claim.is_none());
                // This CREATE misses the snapshot. A claim for the first game retains its age.
                claims.lock().unwrap()[1] = Some(Arc::clone(&second.claim));
                application.progress[0].select_claim(&first.claim);
                application.progress[0].last_unit_id = 4;
                first.claim.window.finish();
                second.claim.window.finish();
                assert_eq!(application.progress[0].frame, cold_frames);
                assert!(application.progress[1].claim.is_none());
            }
            if frame == cadence {
                assert_eq!(cadence - cold_frames, 8112);
                assert_eq!(application.progress[0].frame, cadence);
                assert_eq!(application.progress[1].frame, cadence - cold_frames);
                assert!(application.progress[0].checkpoint);
                assert!(!application.progress[1].checkpoint);
                application
                    .save_frame_checkpoints(frame, &mut std::iter::empty(), &[])
                    .unwrap();
                assert_eq!(application.take_periodic_checkpoints(), [false, false]);
            }
            if frame == cadence + cold_frames {
                assert!(!application.progress[0].checkpoint);
                assert!(application.progress[1].checkpoint);
                assert_eq!(application.progress[1].frame, cadence);
                // An in-flight pass still refers to the previous slot generation.
                claims.lock().unwrap()[0] = Some(Arc::clone(&replacement.claim));
                assert!(application.progress[0].matches_claim(&first.claim));
            }
            if frame == cadence + cold_frames + 1 {
                assert!(application.progress[0].matches_claim(&replacement.claim));
                assert_eq!(application.progress[0].frame, 1);
                assert_eq!(application.progress[0].last_unit_id, 0);
                assert_eq!(application.progress[1].frame, cadence + 1);
                assert_eq!(application.take_periodic_checkpoints(), [false, false]);
            }
            application.finish_announced_frame(frame * FRAME_MILLIS);
            assert!(
                application
                    .progress
                    .iter()
                    .all(|progress| !progress.checkpoint)
            );
        }
    }

    #[test]
    fn vacancy_dispatch_uses_accepted_age_and_its_own_wrapping_stamp() {
        for (frame, elapsed, due) in [
            (1500, 40, false),
            (1501, 39, false),
            (1501, 40, true),
            (7499, 40, true),
            (7500, 40, false),
        ] {
            let game = clock_fixture_game(0, 41001);
            let claims = ClaimRegistry::new([Some(Arc::clone(&game.claim)), None]);
            let mut application = PoolApplication::new(&claims);
            let stamp = u32::MAX - 19;
            application.last_vacancy_dispatch = stamp;
            application.progress[0].select_claim(&game.claim);
            application.progress[0].frame = frame - 1;
            application.begin_announced_frame().unwrap();
            let now = stamp.wrapping_add(elapsed);
            application.finish_announced_frame(now);
            assert_eq!(
                game.claim.window.is_due(),
                due,
                "frame {frame}, elapsed {elapsed}"
            );
            assert_eq!(
                application.last_vacancy_dispatch,
                if elapsed == 40 { now } else { stamp }
            );
        }
    }

    #[test]
    fn acknowledged_game_keeps_the_pooled_dispatch_interval() {
        let acknowledged = clock_fixture_game(0, 41001);
        let unvouched = clock_fixture_game(1, 41002);
        let claims = ClaimRegistry::default();
        let mut application = PoolApplication::new(&claims);
        let stamp = u32::MAX - 60;
        application.last_vacancy_dispatch = stamp;

        application.begin_announced_frame().unwrap();
        application.finish_announced_frame(stamp + FRAME_MILLIS);
        assert_eq!(application.last_vacancy_dispatch, stamp);

        // A successful first grant ends initial vacancy without unpublishing the game.
        acknowledged.claim.window.finish();
        claims.lock().unwrap()[0] = Some(Arc::clone(&acknowledged.claim));
        application.begin_announced_frame().unwrap();
        claims.lock().unwrap()[1] = Some(Arc::clone(&unvouched.claim));
        let acknowledged_dispatch = stamp + FRAME_MILLIS + 1;
        application.finish_announced_frame(acknowledged_dispatch);
        assert_eq!(application.last_vacancy_dispatch, acknowledged_dispatch);
        assert_eq!(application.progress[0].vacancy.since_tick, 0);
        assert!(application.progress[1].claim.is_none());

        application.begin_announced_frame().unwrap();
        application.progress[1].frame = 1501;
        application.finish_announced_frame(acknowledged_dispatch.wrapping_add(FRAME_MILLIS - 1));
        assert_eq!(application.last_vacancy_dispatch, acknowledged_dispatch);
        assert_eq!(application.progress[1].vacancy.since_tick, 0);
        assert!(!unvouched.claim.window.is_due());

        application.begin_announced_frame().unwrap();
        let expiry_scan = acknowledged_dispatch.wrapping_add(FRAME_MILLIS);
        application.finish_announced_frame(expiry_scan);
        assert_eq!(application.last_vacancy_dispatch, expiry_scan);
        assert_eq!(application.progress[1].vacancy.since_tick, expiry_scan);
        assert!(unvouched.claim.window.is_due());

        // Both entries may remain in the registry while control publishes CLOSE.
        acknowledged.claim.promotion.seal();
        application.begin_announced_frame().unwrap();
        application.finish_announced_frame(expiry_scan + FRAME_MILLIS);
        assert_eq!(application.last_vacancy_dispatch, expiry_scan);
    }

    #[test]
    fn pooled_vacancy_anchors_follow_game_generations() {
        let first = clock_fixture_game(0, 41001);
        let second = clock_fixture_game(1, 41002);
        let replacement = clock_fixture_game(0, 41003);
        let claims = ClaimRegistry::new([Some(Arc::clone(&first.claim)), None]);
        let mut application = PoolApplication::new(&claims);
        let start = u32::MAX - 99;

        application.begin_announced_frame().unwrap();
        application.progress[0].frame = 7500;
        application.finish_announced_frame(start);
        assert_eq!(application.progress[0].vacancy.since_tick, start);
        assert!(!first.claim.window.is_due());

        claims.lock().unwrap()[1] = Some(Arc::clone(&second.claim));
        application.begin_announced_frame().unwrap();
        application.progress[1].frame = 7500;
        let first_due = start.wrapping_add(300_001);
        application.finish_announced_frame(first_due);
        assert!(first.claim.window.is_due());
        assert_eq!(application.progress[1].vacancy.since_tick, first_due);
        assert!(!second.claim.window.is_due());

        claims.lock().unwrap()[0] = Some(Arc::clone(&replacement.claim));
        application.begin_announced_frame().unwrap();
        application.progress[0].frame = 7500;
        let next_scan = first_due + FRAME_MILLIS;
        application.finish_announced_frame(next_scan);
        assert_eq!(application.progress[0].vacancy.since_tick, next_scan);
        assert!(!replacement.claim.window.is_due());
        assert_eq!(application.progress[1].vacancy.since_tick, first_due);
        assert!(!second.claim.window.is_due());
    }

    #[test]
    fn joining_timeout_combines_with_the_periodic_checkpoint_for_its_own_game() {
        let first = clock_fixture_game(0, 41001);
        let second = clock_fixture_game(1, 41002);
        let replacement = clock_fixture_game(0, 41003);
        let timed_out = [first.claim.as_ref(); 2];
        let cadence = multi_peer::PERIODIC_SAVE_FRAMES;

        for [first_periodic, second_periodic] in
            [[false, false], [false, true], [true, false], [true, true]]
        {
            let progress =
                [(&first, first_periodic), (&second, second_periodic)].map(|(game, periodic)| {
                    let mut progress = GameProgress {
                        claim: Some(Arc::clone(&game.claim)),
                        frame: if periodic { cadence - 1 } else { 40 },
                        ..GameProgress::default()
                    };
                    progress.start_frame(Some(&game.claim));
                    progress
                });
            let selected = [&first, &second].map(|game| {
                let progress = &progress[game.claim.slot];
                progress.should_checkpoint(&game.claim, progress.checkpoint, &timed_out)
            });
            assert_eq!(selected, [true, second_periodic]);
            assert!(!progress[0].should_checkpoint(&replacement.claim, true, &timed_out));
        }

        let mut replacement_progress = GameProgress::default();
        replacement_progress.select_claim(&replacement.claim);
        assert!(!replacement_progress.should_checkpoint(&replacement.claim, false, &timed_out));
    }
}
