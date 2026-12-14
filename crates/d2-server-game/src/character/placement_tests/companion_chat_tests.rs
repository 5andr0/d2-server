use super::{
    companion_tests::{NAME_INDEX, SAVED_TYPE, SEED, expect_companion_pair, save_with_companion},
    *,
};

const CHAT_FRAME: u32 = 4;
const SIBLING_LEVEL: u16 = 37;
const OWNER_LEVEL: u16 = 11;
const BOTH: [PeerIdentity; 2] = [PRIMARY_CHARACTER, SECONDARY_CHARACTER];

struct ChatBudgetProbe<'a> {
    app: &'a mut PairedCharacterAdmission,
    observations: mpsc::Sender<Vec<PeerIdentity>>,
    owner: Option<Peer>,
    ordinary_owner_replies: [usize; 2],
}

impl MultiPeerApplication for ChatBudgetProbe<'_> {
    fn game_flags(&self, peer: Peer) -> s2c::GameFlags {
        self.app.game_flags(peer)
    }

    fn load(&mut self, peer: Peer) -> io::Result<ApplicationLoad> {
        let load = self.app.load(peer)?;
        if peer.identity == SECONDARY_CHARACTER {
            self.owner = Some(peer);
        }
        Ok(load)
    }

    fn owner_ready_for_load_complete(&self, peer: Peer) -> bool {
        self.app.owner_ready_for_load_complete(peer)
    }

    fn advance(&mut self, frame: u32, inputs: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
        let mut replies = self.app.advance(frame, inputs)?;
        if let Some(&count) = frame
            .checked_sub(CHAT_FRAME)
            .and_then(|offset| self.ordinary_owner_replies.get(offset as usize))
        {
            let owner = self.owner.expect("owner loaded before the saturated frame");
            replies.extend((0..count).map(|_| PeerReply {
                to: owner.connection,
                message: ServerMessage::PortalFlags(s2c::PortalFlags { flags: 0x1122_3344 }),
            }));
        }
        Ok(replies)
    }

    fn observe_ready_peers_with_budget(
        &mut self,
        frame: u32,
        peers: &mut dyn Iterator<Item = Peer>,
        remaining: &dyn Fn(ConnectionId) -> usize,
    ) -> Vec<PeerReply> {
        let peers: Vec<_> = peers.collect();
        let replies =
            self.app
                .observe_ready_peers_with_budget(frame, &mut peers.iter().copied(), remaining);
        self.observations
            .send(peers.into_iter().map(|peer| peer.identity).collect())
            .unwrap();
        replies
    }

    fn queue_active_pongs(&self, peer: Peer) -> bool {
        self.app.queue_active_pongs(peer)
    }

    fn save(&mut self, peer: Peer) -> io::Result<()> {
        self.app.save(peer)
    }
}

fn save_with_roster_level(mut bytes: Vec<u8>, level: u32) -> Vec<u8> {
    let empty = b"gf\xff\x01";
    let stats_end = STATS_OFFSET + empty.len();
    assert_eq!(&bytes[STATS_OFFSET..stats_end], empty);
    let records = [d2_save::save_sections::CharStat {
        id: 12,
        param: 0,
        value: level,
    }];
    bytes.splice(
        STATS_OFFSET..stats_end,
        encode_stats(&records, |id| (id == 12).then_some((7, 0))).unwrap(),
    );
    let len = bytes.len() as u32;
    bytes[8..12].copy_from_slice(&len.to_le_bytes());
    update_checksum(&mut bytes);
    bytes
}

const CHATS: [(u8, &[u8]); 2] = [(0, b"violet brass"), (7, b"copper coil")];

fn queue_sibling_chat(sibling: &mut Inbound<TcpStream>) {
    for (language, text) in CHATS {
        send(
            sibling,
            ClientMessage::Chat(c2s::Chat {
                chat_type: 1,
                language,
                message: text.to_vec(),
                target: Vec::new(),
                extra: Vec::new(),
            }),
        );
    }
    catalogue_fence(sibling);
}

fn expect_sibling_chat(peer: &mut Inbound<TcpStream>) {
    for (language, text) in CHATS {
        let mut expected = vec![0x26, 1, language, 2, 0, 0, 0, 0, 0, SIBLING_LEVEL as u8];
        expected.extend(NAME.as_bytes());
        expected.push(0);
        expected.extend(text);
        expected.push(0);
        assert_eq!(receive_frame(peer), expected);
    }
}

fn expect_prefix(peer: &mut Inbound<TcpStream>, count: usize) {
    for _ in 0..count {
        assert_eq!(receive_frame(peer), [0x5f, 0x44, 0x33, 0x22, 0x11]);
    }
}

fn party_assignment(player_id: u32) -> ServerMessage {
    ServerMessage::AssignParty(s2c::AssignParty {
        player_id,
        party_id: NO_PARTY,
    })
}

fn initial_visible_party_info(unit_id: u32, level: u16) -> ServerMessage {
    ServerMessage::PartyInfo(s2c::PartyInfo {
        unit_id,
        party_id: NO_PARTY,
        level,
        flags: 0,
        party_flags: 0,
    })
}

fn relation_state(unit_id: u32) -> ServerMessage {
    ServerMessage::PlayerRelation(s2c::PlayerRelation { unit_id, party: 0 })
}

fn relation_flags(player_id: u32, other_id: u32, flags: u16) -> ServerMessage {
    ServerMessage::RelationUpdate(s2c::RelationUpdate {
        player_id,
        other_id,
        flags,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ChatBudget {
    Full,
    TwoSpare,
    Squelched,
}

#[test]
fn paired_companion_yields_to_accepted_public_chat() {
    let dir = authored_character_archives();
    add_authored_roster_stat_table(dir.path());
    let paths = [dir.path().join("sibling.d2s"), dir.path().join("owner.d2s")];
    let saves = [
        save_with_roster_level(
            save_with_companion(NAME, [0, 0], 0, false),
            u32::from(SIBLING_LEVEL),
        ),
        save_with_roster_level(
            save_with_companion(PEER_NAME, [SEED, 1], NAME_INDEX, false),
            u32::from(OWNER_LEVEL),
        ),
    ];
    for (path, bytes) in paths.iter().zip(&saves) {
        fs::write(path, bytes).unwrap();
    }
    for compression in [Compression::Raw, Compression::Huffman] {
        for case in [
            ChatBudget::Full,
            ChatBudget::TwoSpare,
            ChatBudget::Squelched,
        ] {
            let mut archives = DataSource::open_legacy(dir.path(), true).unwrap();
            let room = AuthoredRoom {
                single_room_neighborhood: true,
                ..FIRST_ROOM
            };
            let (authorized, mut app) = PairedCharacterAdmission::open_with_prepared_room(
                paths.each_ref().map(|path| path.as_path()),
                HASH,
                TOKEN,
                &mut archives,
                room.spec(Some(AUTHORED_ACT)),
                PEER_ROOM.entry.map(i64::from),
            )
            .unwrap();
            app.configure_prepared_companion(PreparedCompanionSpec {
                owner: SECONDARY_CHARACTER,
                seed: SEED,
                name_index: NAME_INDEX,
                saved_type: SAVED_TYPE,
                class_id: 0x1234,
                position: [89, 118],
                string_id: 0x4567,
            })
            .unwrap();
            check_chat_budget(compression, &authorized, &mut app, case);
        }
    }
    for (path, bytes) in paths.iter().zip(&saves) {
        assert_eq!(&fs::read(path).unwrap(), bytes);
    }
}

fn check_chat_budget(
    compression: Compression,
    authorized: &[AuthorizedPeer; 2],
    app: &mut PairedCharacterAdmission,
    case: ChatBudget,
) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let stop = host::StopHandle::until_owner_panics();
    let elapsed = AtomicU64::new(0);
    let samples = AtomicU64::new(0);
    let (observations, observed) = mpsc::channel();
    // Initial owner output is an assignment, party info, level and eight roster packets.
    // Two accepted sibling messages then use the last two or leave two spare.
    let prefix = MAX_PAIRED_FRAME_REPLIES - 11 - 2 - 2 * usize::from(case == ChatBudget::TwoSpare);
    let retry_prefix = MAX_PAIRED_FRAME_REPLIES
        - match case {
            ChatBudget::Full => 2,
            ChatBudget::Squelched => 4, // Two relation responses, then two spare.
            ChatBudget::TwoSpare => MAX_PAIRED_FRAME_REPLIES,
        };

    thread::scope(|scope| {
        let server = scope.spawn(|| {
            let coordinator = thread::current().id();
            multi_peer::run_with_clock(
                listener,
                compression,
                authorized,
                &mut ChatBudgetProbe {
                    app,
                    observations,
                    owner: None,
                    ordinary_owner_replies: [prefix, retry_prefix],
                },
                &stop,
                || {
                    if thread::current().id() == coordinator {
                        samples.fetch_add(1, Ordering::Release);
                    }
                    elapsed.load(Ordering::Acquire)
                },
            )
        });
        let step = |ready: &[PeerIdentity]| {
            elapsed.fetch_add(u64::from(FRAME_MILLIS), Ordering::AcqRel);
            assert_eq!(observed.recv_timeout(TIMEOUT).unwrap(), ready);
        };
        let join = |name, unit, position| {
            let (mut peer, assigned) = begin_hosted_assignment(
                address,
                compression,
                name,
                unit,
                Some(AUTHORED_ACT),
                |_| {},
            );
            expect_room_visibility(&mut peer, FIRST_ROOM.tile, true);
            expect_reassign(&mut peer, assigned, position);
            catalogue_fence(&mut peer);
            let mut roster = PartyRoster::new();
            roster.set_local(unit);
            (peer, roster)
        };

        let (mut sibling, mut sibling_roster) = join(NAME, 1, FIRST_ROOM.entry);
        let target = samples.load(Ordering::Acquire) + 3;
        let deadline = Instant::now() + TIMEOUT;
        while samples.load(Ordering::Acquire) < target {
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        step(&[]);
        assert_eq!(receive_frame(&mut sibling), [0x04]);
        catalogue_fence(&mut sibling);
        step(&[PRIMARY_CHARACTER]);
        expect_roster_join(&mut sibling, &mut sibling_roster, 1, NAME, SIBLING_LEVEL);
        expect_party_seed(&mut sibling, &mut sibling_roster, party_assignment(1));
        expect_roster_join_announcement(&mut sibling, NAME, b"");

        let (mut owner, mut owner_roster) = join(PEER_NAME, 2, PEER_ROOM.entry);
        step(&[PRIMARY_CHARACTER]);
        assert_eq!(receive_frame(&mut owner), [0x04]);
        catalogue_fence(&mut owner);
        queue_sibling_chat(&mut sibling);
        step(&BOTH);

        expect_prefix(&mut owner, prefix);
        expect_peer_assignment(&mut owner, 1, NAME, FIRST_ROOM.entry);
        expect_party_seed(&mut owner, &mut owner_roster, initial_visible_party_info(1, SIBLING_LEVEL));
        expect_foreign_level(&mut owner, 1, SIBLING_LEVEL);
        expect_roster_join(&mut owner, &mut owner_roster, 1, NAME, SIBLING_LEVEL);
        expect_roster_join(&mut owner, &mut owner_roster, 2, PEER_NAME, OWNER_LEVEL);
        for fact in [
            party_assignment(1),
            relation_state(1),
            relation_flags(1, 2, 0),
            party_assignment(2),
            relation_flags(2, 1, 0),
        ] {
            expect_party_seed(&mut owner, &mut owner_roster, fact);
        }
        expect_roster_join_announcement(&mut owner, PEER_NAME, b"");
        expect_sibling_chat(&mut owner);

        expect_peer_assignment(&mut sibling, 2, PEER_NAME, PEER_ROOM.entry);
        expect_party_seed(&mut sibling, &mut sibling_roster, initial_visible_party_info(2, OWNER_LEVEL));
        expect_foreign_level(&mut sibling, 2, OWNER_LEVEL);
        expect_roster_join(&mut sibling, &mut sibling_roster, 2, PEER_NAME, OWNER_LEVEL);
        expect_party_seed(&mut sibling, &mut sibling_roster, relation_state(2));
        expect_roster_join_announcement(&mut sibling, PEER_NAME, b"");
        expect_sibling_chat(&mut sibling);
        catalogue_fence(&mut sibling);

        if case != ChatBudget::TwoSpare {
            // The chat-filled frame left no AC on the owner stream.
            catalogue_fence(&mut owner);
            if case == ChatBudget::Squelched {
                send(
                    &mut owner,
                    ClientMessage::SquelchHostile(c2s::SquelchHostile {
                        relation: 3,
                        toggle: 1,
                        player_id: 1,
                    }),
                );
                catalogue_fence(&mut owner);
                queue_sibling_chat(&mut sibling);
            }
            step(&BOTH);
            expect_prefix(&mut owner, retry_prefix);
            if case == ChatBudget::Squelched {
                // Commit the directed flags before chat delivery. Only the
                // sibling sees its echo, so its chat uses no owner capacity.
                for (peer, roster, other, level, flags) in [
                    (&mut owner, &mut owner_roster, 1, SIBLING_LEVEL, 4),
                    (&mut sibling, &mut sibling_roster, 2, OWNER_LEVEL, 0),
                ] {
                    expect_party_seed(peer, roster, relation_flags(2, 1, 4));
                    expect_party_seed(
                        peer,
                        roster,
                        ServerMessage::PartyInfo(s2c::PartyInfo {
                            unit_id: other,
                            party_id: NO_PARTY,
                            level,
                            flags,
                            party_flags: 0,
                        }),
                    );
                }
                expect_sibling_chat(&mut sibling);
            }
        }
        // Each case uses the initial GUID. The full-chat case spends it on
        // the immediately following frame, not during the frame filled by chat.
        expect_companion_pair(&mut owner, 1);
        for peer in [&mut sibling, &mut owner] {
            catalogue_fence(peer);
            send(
                peer,
                ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 }),
            );
            catalogue_fence(peer);
        }
        step(&BOTH);
        for peer in [&mut sibling, &mut owner] {
            assert_eq!(
                receive(peer),
                ServerMessage::Motion(ServerMotion::Pong { module: 0 })
            );
            catalogue_fence(peer);
        }
        stop.request_stop();
        server.join().unwrap().unwrap();
    });
}
