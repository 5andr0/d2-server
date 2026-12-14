use super::*;
use crate::character::walk_rooms::WalkUpdateEvent;
use WalkUpdateEvent::{Link, Swept, Visit};

fn join(app: &mut PairedCharacterAdmission, peer: Peer) {
    assert!(matches!(
        app.load(peer).unwrap(),
        ApplicationLoad::ReadyGrouped(_)
    ));
}

fn swept(app: &PairedCharacterAdmission) {
    let world = app.walk_rooms.as_ref().unwrap();
    assert!(world.room(rid(A)).dirty.is_empty());
    assert!(world.room(rid(B)).dirty.is_empty());
    assert!(world.transfers.is_empty());
}

// Observe recipient order and inspect both room lists afterward independently of the sweep event.
fn observe(
    app: &mut PairedCharacterAdmission,
    frame: u32,
    ready: &[Peer],
    expected: &[WalkUpdateEvent],
) -> Vec<PeerReply> {
    let (writer, reader) = std::sync::mpsc::sync_channel(32);
    app.walk_rooms.as_mut().unwrap().update_probe = Some(writer);
    let replies = app.observe_ready_peers(frame, &mut ready.iter().copied());
    let actual: Vec<_> = reader.try_iter().collect();
    assert_eq!(
        actual.as_slice(),
        expected,
        "production visit sequence at frame {frame}"
    );
    assert!(matches!(
        reader.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Disconnected)
    ));
    swept(app);
    replies
}

fn link(viewer: Peer, tile: u16, number: u32, inserted: bool) -> WalkUpdateEvent {
    Link {
        viewer,
        room: rid(tile),
        unit: player(number),
        inserted,
    }
}

fn visit(viewer: Peer, tile: u16, number: u32, mode_dirty: bool) -> WalkUpdateEvent {
    Visit {
        viewer,
        room: rid(tile),
        unit: player(number),
        mode_dirty,
    }
}

fn quiet(peers: [Peer; 2], first_room: u16) -> [WalkUpdateEvent; 4] {
    [
        link(peers[0], first_room, 1, true),
        visit(peers[1], first_room, 1, false),
        link(peers[1], B, 2, true),
        Swept,
    ]
}

fn movement_and_visibility(replies: &[PeerReply]) -> Vec<(ConnectionId, Vec<u8>)> {
    replies
        .iter()
        .map(|reply| (reply.to, reply.message.encode()))
        .filter(|(_, bytes)| selected(bytes))
        .collect()
}

fn accepted_frame(app: &mut PairedCharacterAdmission, frame: u32, peers: &[Peer]) {
    assert!(app.advance(frame, &[]).unwrap().is_empty());
    for &peer in peers {
        app.tick_ready_owner(peer, frame);
    }
}

#[test]
fn egress_rejoin_reveals_the_walker_and_publishes_the_entrant_in_the_transition_frame() {
    let floor = full_life_fixture();
    let (_, mut app) = open_border(
        &floor,
        Case {
            view: View::TwoRooms,
            blocked: false,
        },
    );
    let mut archives = DataSource::open_legacy(floor.archives.path(), false).unwrap();
    app.enable_egress_frames(&mut archives).unwrap();
    let walker = Peer {
        identity: PRIMARY_CHARACTER,
        connection: ConnectionId(1),
    };
    let original = Peer {
        identity: SECONDARY_CHARACTER,
        connection: ConnectionId(2),
    };
    let returning = Peer {
        connection: ConnectionId(3),
        ..original
    };
    let advance = |app: &mut PairedCharacterAdmission, frame, ready: &[Peer]| {
        accepted_frame(app, frame, ready);
        app.observe_ready_peers(frame, &mut ready.iter().copied())
    };

    join(&mut app, walker);
    join(&mut app, original);
    advance(&mut app, 1, &[]);
    app.egress_entered_membership(original.connection);
    app.egress_entered_membership(walker.connection);
    advance(&mut app, 2, &[walker, original]);
    app.save(original).unwrap();
    app.fixed_peer_unlinked(original);
    let walk = ClientMessage::decode(INGRESS).unwrap();
    app.admit_ready_owner_command(walker, 3, &walk).unwrap();
    for frame in 3..=6 {
        advance(&mut app, frame, &[walker]);
    }

    // The walker has crossed into B. Its initial move command is no longer dirty.
    let ApplicationLoad::ReadyGrouped(load) = app.load(returning).unwrap() else {
        panic!("expected the returning player's load");
    };
    let visible: Vec<_> = load
        .iter()
        .map(ServerMessage::encode)
        .filter(|p| selected(p))
        .collect();
    let room = rid(B).reveal().encode();
    let reveal = visible.iter().position(|p| p == &room).unwrap();
    assert_eq!(visible[reveal + 1].as_slice(), NEW_OBSERVER_ASSIGN_M);
    assert_eq!(visible[reveal + 2].as_slice(), INIT_WALK_B);
    assert_eq!(visible[reveal + 3][0], 0x15);

    // Only the incumbent observes before the entry hook. The entrant is already a resident.
    let updates = advance(&mut app, 7, &[walker]);
    let assigned: Vec<_> = updates
        .iter()
        .filter_map(|reply| match &reply.message {
            ServerMessage::CreatePlayer(player) => Some((reply.to, player.unit_id, player.x, player.y)),
            _ => None,
        })
        .collect();
    assert_eq!(assigned, [(walker.connection, 2, 103, 133)]);
    app.egress_entered_membership(returning.connection);
    let next = advance(&mut app, 8, &[walker, returning]);
    assert!(!next.iter().any(|reply| matches!(&reply.message, ServerMessage::CreatePlayer(_))));
}

#[test]
fn quiet_room_update_visits_the_first_controlled_player_before_the_second_link_and_sweep() {
    let floor = full_life_fixture();
    for reverse in [false, true] {
        let (_, mut app) = open_border(
            &floor,
            Case {
                view: View::TwoRooms,
                blocked: false,
            },
        );
        let connections = if reverse { [91, 24] } else { [24, 91] };
        let primary = Peer {
            identity: PRIMARY_CHARACTER,
            connection: ConnectionId(connections[0]),
        };
        let secondary = Peer {
            identity: SECONDARY_CHARACTER,
            connection: ConnectionId(connections[1]),
        };
        let peers = [primary, secondary];
        let order = if reverse { [secondary, primary] } else { peers };
        for p in order {
            join(&mut app, p);
        }
        assert!(peers.iter().all(|&p| !app.owner_ready_for_load_complete(p)));
        // Both saves are placed, but the game has not populated the rooms yet.
        assert!(observe(&mut app, 0, &order, &[Swept]).is_empty());
        accepted_frame(&mut app, 1, &order);
        assert!(peers.iter().all(|&p| app.owner_ready_for_load_complete(p)));
        assert_eq!(
            paired_positions(&app),
            [
                Some((primary, 1, [93, 118])),
                Some((secondary, 2, [103, 133]))
            ]
        );
        let bootstrap = observe(&mut app, 1, &order, &quiet(peers, A));
        for (recipient, other_id) in [(primary, 2u32), (secondary, 1u32)] {
            let assigned: Vec<_> = bootstrap
                .iter()
                .filter(|reply| reply.to == recipient.connection)
                .map(|r| r.message.encode())
                .filter(|bytes| bytes[0] == 0x59)
                .map(|bytes| u32::from_le_bytes(bytes[1..5].try_into().unwrap()))
                .collect();
            assert_eq!(assigned, [other_id]);
        }

        // No command, mode flag, pre-existing link or view change. The peer
        // iterator may even repeat the second seat or contain a stale generation.
        let stale = Peer {
            connection: ConnectionId(404),
            ..primary
        };
        let mixed = [order[0], stale, order[1], secondary];
        assert!(!app.owner_ready_for_load_complete(stale));
        for frame in [2, 3] {
            accepted_frame(&mut app, frame, &order);
            assert!(
                movement_and_visibility(&observe(&mut app, frame, &mixed, &quiet(peers, A)))
                    .is_empty()
            );
        }

        // Linkage alone does not dispatch a new player mode. A pre-existing
        // link must retain its position and can be visited only once per viewer.
        // The extra head witness makes removal and reinsertion observable.
        for (frame, dirty) in [(4, false), (5, true)] {
            accepted_frame(&mut app, frame, &order);
            let world = app.walk_rooms.as_mut().unwrap();
            if dirty {
                world.mark_mode_dirty(rid(A), player(1));
            } else {
                world.room_mut(rid(A)).dirty.push(player(1));
            }
            world.room_mut(rid(A)).dirty.insert(0, obj(0x71));
            let head = |who| Visit {
                viewer: who,
                room: rid(A),
                unit: obj(0x71),
                mode_dirty: false,
            };
            let actual = observe(
                &mut app,
                frame,
                &mixed,
                &[
                    head(primary),
                    visit(primary, A, 1, dirty),
                    link(primary, A, 1, false),
                    head(secondary),
                    visit(secondary, A, 1, dirty),
                    link(secondary, B, 2, true),
                    Swept,
                ],
            );
            let stop = vec![0x0d, 0, 1, 0, 0, 0, 7, 93, 0, 118, 0, 0, 100];
            let expected: Vec<_> = dirty
                .then_some((secondary.connection, stop))
                .into_iter()
                .collect();
            assert_eq!(movement_and_visibility(&actual), expected);
        }
        accepted_frame(&mut app, 6, &order);
        assert!(
            movement_and_visibility(&observe(&mut app, 6, &mixed, &quiet(peers, A))).is_empty()
        );

        // The committed current room changes while both subscribed room sets
        // remain [A,B]. At the integer crossing the game has already linked B.
        let walk = ClientMessage::decode(&[1, 95, 0, 118, 0]).unwrap();
        app.admit_ready_owner_command(primary, 7, &walk).unwrap();
        for frame in 7..=13 {
            accepted_frame(&mut app, frame, &order);
            if frame == 10 {
                let seat = &app.owner_rooms.as_ref().unwrap()[0];
                let owner = seat.occupant.as_ref().unwrap();
                assert_eq!(owner.placement.room, rid(B));
                assert_eq!(owner.revealed_center, rid(A));
                let world = app.walk_rooms.as_ref().unwrap();
                assert!(world.room(rid(A)).dirty.is_empty());
                assert_eq!(world.room(rid(B)).dirty, [player(1)]);
                let replies = observe(
                    &mut app,
                    frame,
                    &mixed,
                    &[
                        visit(primary, B, 1, false),
                        link(primary, B, 1, false),
                        visit(secondary, B, 1, false),
                        link(secondary, B, 2, true),
                        Swept,
                    ],
                );
                assert!(movement_and_visibility(&replies).is_empty());
                assert_eq!(
                    app.owner_rooms.as_ref().unwrap()[0]
                        .occupant
                        .as_ref()
                        .unwrap()
                        .revealed_center,
                    rid(B)
                );
            } else if frame == 13 {
                assert!(
                    movement_and_visibility(&observe(&mut app, frame, &mixed, &quiet(peers, B)))
                        .is_empty()
                );
            } else {
                app.observe_ready_peers(frame, &mut order.iter().copied());
                swept(&app);
            }
        }

        // Repopulate the same stable character/unit with a new connection.
        // A late save and a stale element in the readiness iterator must never
        // release or link the replacement. Its saved entry is back in A.
        app.save(primary).unwrap();
        app.fixed_peer_unlinked(primary);
        let replacement = Peer {
            connection: ConnectionId(805),
            ..primary
        };
        join(&mut app, replacement);
        app.save(primary).unwrap();
        assert!(!app.owner_ready_for_load_complete(primary));
        assert!(app.owner_ready_for_load_complete(replacement));
        let live = [replacement, secondary];
        let listed = [primary, secondary, replacement, primary];
        accepted_frame(&mut app, 14, &live);
        observe(&mut app, 14, &listed, &quiet(live, A));
        accepted_frame(&mut app, 15, &live);
        assert!(
            movement_and_visibility(&observe(&mut app, 15, &listed, &quiet(live, A))).is_empty()
        );

        // Removing the resident witness while both connection IDs still match
        // makes the first seat ineligible. Only the second pass links a unit.
        let residents = &mut app.walk_rooms.as_mut().unwrap().room_mut(rid(A)).residents;
        assert_eq!(residents.as_slice(), &[player(1)]);
        residents.clear();
        assert!(!app.owner_ready_for_load_complete(replacement));
        assert!(app.owner_ready_for_load_complete(secondary));
        accepted_frame(&mut app, 16, &live);
        let limited = observe(&mut app, 16, &listed, &[link(secondary, B, 2, true), Swept]);
        assert!(limited.iter().all(|reply| reply.to == secondary.connection));
        app.walk_rooms
            .as_mut()
            .unwrap()
            .room_mut(rid(A))
            .residents
            .push(player(1));
        assert!(app.owner_ready_for_load_complete(replacement));

        for p in live {
            app.save(p).unwrap();
            app.fixed_peer_unlinked(p);
        }
        assert_eq!(paired_positions(&app), [None, None]);
        assert!(observe(&mut app, 17, &listed, &[Swept]).is_empty());
        floor.check_files();
    }
}
