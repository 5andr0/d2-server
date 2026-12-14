//! Tests for packet layouts, queue behavior and frame ordering.

use std::io;

use d2_gs::d2gs_compression::{CLIENT_INFLATE_LIMIT, Codebook, frame_size};

use super::control::{self, HostedClient, HostedGame, PacketClass, ShutdownStep};
use super::direct::{self, ClientSocket, Mode};
use super::flush::{self, DispatchGate, GameType};
use super::frame::{self, Client, Game, STATE_CHANGING_ACT, STATE_IN_GAME, STATE_JOINING};
use super::nearby::{self, NearUnit, UNIT_PLAYER, VisibilityEntry};
use super::queue::{NODE_BYTES, PacketQueue};
use super::vitals::{self, PlayerBasics, PlayerMode, PlayerVitals, PotionList};
use super::writers::{self, BitBuffer, EventMessage, PlayerJoin};

fn hex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

/// Independent LSB-first field reader for the vitals bit layouts.
fn read_bits(bytes: &[u8], widths: &[usize]) -> Vec<u32> {
    let mut pos = 0;
    widths
        .iter()
        .map(|&width| {
            let mut value = 0u32;
            for bit in 0..width {
                let at = pos + bit;
                if bytes[at / 8] >> (at % 8) & 1 == 1 {
                    value |= 1 << bit;
                }
            }
            pos += width;
            value
        })
        .collect()
}

const MEDIUM: [usize; 8] = [8, 15, 15, 15, 16, 16, 8, 8];
const BIG: [usize; 10] = [8, 15, 15, 15, 7, 7, 16, 16, 8, 8];
const SMALL: [usize; 6] = [8, 15, 16, 16, 8, 8];

// Queue appends, dispatch and failed sends.

#[test]
fn queue_appends_until_512_bytes_then_links_a_new_node() {
    let mut queue = PacketQueue::new();
    queue.queue(&[1; 500]);
    queue.queue(&[2; 12]);
    assert_eq!(queue.chain().len(), 1, "offset + n == 0x200 still fits");
    queue.queue(&[3]);
    let chain = queue.chain();
    assert_eq!(chain.len(), 2, "offset + n > 0x200 takes a new node");
    assert_eq!(chain[0].len(), 512);
    assert_eq!(chain[1], vec![3]);
}

#[test]
fn queue_reuses_released_nodes_from_the_empty_list() {
    let mut queue = PacketQueue::new();
    queue.queue(&[1]);
    let node = queue.pop_dispatch().unwrap();
    queue.release(node);
    assert_eq!(queue.free_nodes(), 1);
    queue.queue(&[2, 3]);
    assert_eq!(queue.allocated(), 1, "pEmpty node reused");
    assert_eq!(queue.chain(), vec![vec![2, 3]], "reused node is cleared");
    assert_eq!(queue.free_nodes(), 0);
}

#[test]
fn popping_the_last_node_clears_head_and_tail() {
    let mut queue = PacketQueue::new();
    queue.queue(&[1]);
    assert!(queue.pop_dispatch().is_some());
    assert!(!queue.has_dispatch_head());
    assert!(queue.pop_dispatch().is_none());
    queue.queue(&[2]);
    assert_eq!(
        queue.chain(),
        vec![vec![2]],
        "next append starts a new chain"
    );
}

#[test]
fn restoring_a_failed_head_detaches_the_rest_of_the_chain() {
    let mut queue = PacketQueue::new();
    queue.queue(&[1; 511]);
    queue.queue(&[2; 511]);
    queue.queue(&[3; 2]);
    assert_eq!(queue.chain().len(), 3);
    let node = queue.pop_dispatch().unwrap();
    queue.restore_failed(node);
    assert_eq!(
        queue.chain(),
        vec![vec![1; 511]],
        "tail = failed node, its pNext cleared"
    );
    queue.queue(&[4]);
    let chain = queue.chain();
    assert_eq!(
        chain.len(),
        1,
        "appends go to the restored node while it has room"
    );
    assert_eq!(chain[0].len(), 512);
    assert_eq!(chain[0][511], 4);
    assert_eq!(queue.allocated(), 3, "detached nodes stay allocated");
}

#[test]
fn restoring_the_only_node_orphans_it_on_the_next_append() {
    let mut queue = PacketQueue::new();
    queue.queue(&[1]);
    let node = queue.pop_dispatch().unwrap();
    queue.restore_failed(node);
    assert_eq!(queue.chain(), vec![vec![1]]);
    queue.queue(&[2]);
    assert_eq!(
        queue.chain(),
        vec![vec![2]],
        "null tail: the new node replaces the head"
    );
    assert_eq!(queue.allocated(), 2);
}

// Flush and dispatch timing.

fn no_status() -> impl FnMut(&mut PacketQueue) {
    |_: &mut PacketQueue| {}
}

#[test]
fn flush_sends_every_node_and_returns_them_to_the_empty_list() {
    let mut queue = PacketQueue::new();
    queue.queue(&[1; 400]);
    queue.queue(&[2; 400]);
    let mut sent = Vec::new();
    let outcome = flush::flush_client(
        &mut queue,
        GameType::Closed,
        true,
        STATE_IN_GAME,
        &mut no_status(),
        &mut |bytes: &[u8]| {
            sent.push(bytes.to_vec());
            bytes.len()
        },
    );
    assert_eq!(outcome.sent, 2);
    assert!(!outcome.disconnect && !outcome.save_file && outcome.status_updates);
    assert_eq!(sent, vec![vec![1; 400], vec![2; 400]]);
    assert_eq!(queue.free_nodes(), 2);
    assert!(!queue.has_dispatch_head());
}

#[test]
fn three_consecutive_failed_sends_disconnect_the_client() {
    let mut queue = PacketQueue::new();
    queue.queue(&[1; 511]);
    queue.queue(&[2; 511]);
    let mut attempts = Vec::new();
    let mut fail = |bytes: &[u8]| {
        attempts.push(bytes[0]);
        0
    };
    let first = flush::flush_client(
        &mut queue,
        GameType::Closed,
        false,
        STATE_IN_GAME,
        &mut no_status(),
        &mut fail,
    );
    assert_eq!(
        (first.sent, first.disconnect, first.status_updates),
        (0, false, false)
    );
    assert_eq!(queue.packets_in_list, 1);
    let second = flush::flush_client(
        &mut queue,
        GameType::Closed,
        false,
        STATE_IN_GAME,
        &mut no_status(),
        &mut fail,
    );
    assert!(!second.disconnect);
    let third = flush::flush_client(
        &mut queue,
        GameType::Closed,
        false,
        STATE_IN_GAME,
        &mut no_status(),
        &mut fail,
    );
    assert!(third.disconnect);
    assert_eq!(
        attempts,
        vec![1, 1, 1],
        "the failed head is retried, the detached node never"
    );
}

#[test]
fn a_successful_send_resets_the_failure_count() {
    let mut queue = PacketQueue::new();
    queue.queue(&[1]);
    flush::flush_client(
        &mut queue,
        GameType::Closed,
        false,
        4,
        &mut no_status(),
        &mut |_: &[u8]| 0,
    );
    assert_eq!(queue.packets_in_list, 1);
    let outcome = flush::flush_client(
        &mut queue,
        GameType::Closed,
        false,
        4,
        &mut no_status(),
        &mut |bytes: &[u8]| bytes.len(),
    );
    assert_eq!(outcome.sent, 1);
    assert_eq!(queue.packets_in_list, 0);
}

#[test]
fn open_hosts_stop_after_three_nodes_and_attempt_the_save_file() {
    let mut queue = PacketQueue::new();
    for byte in 1..=4u8 {
        queue.queue(&[byte; 300]);
    }
    let outcome = flush::flush_client(
        &mut queue,
        GameType::OpenHost,
        false,
        4,
        &mut no_status(),
        &mut |bytes: &[u8]| bytes.len(),
    );
    assert_eq!(outcome.sent, 3);
    assert!(outcome.save_file);
    assert_eq!(queue.chain(), vec![vec![4; 300]]);
}

#[test]
fn failed_dispatch_keeps_only_the_failed_heads_receipts_for_retry() {
    use std::sync::mpsc::{self, TryRecvError};

    let mut queue = PacketQueue::new();
    let [prefix, retry, detached] = [1, 2, 3].map(|tag| {
        let (sender, receiver) = mpsc::channel();
        queue.queue(&[tag; NODE_BYTES]);
        queue.mark_batch_end(sender);
        receiver
    });
    let dispatch = |queue: &mut PacketQueue, refuse: u8| {
        flush::flush_client_with_receipts(
            queue,
            GameType::Closed,
            false,
            STATE_IN_GAME,
            &mut no_status(),
            &mut |bytes| usize::from(bytes[0] != refuse),
            None,
        )
    };
    assert!(dispatch(&mut queue.clone(), 0).1.is_empty());
    let (outcome, reached) = dispatch(&mut queue, 2);
    assert_eq!((outcome.sent, reached.len()), (1, 1));
    assert_eq!(detached.try_recv(), Err(TryRecvError::Disconnected));
    drop(reached);
    assert_eq!(prefix.try_recv(), Err(TryRecvError::Disconnected));
    assert_eq!(retry.try_recv(), Err(TryRecvError::Empty));
    // Reuse the sent prefix behind the restored head.
    queue.queue(&[1; NODE_BYTES]);
    let (outcome, reached) = dispatch(&mut queue, 0);
    assert_eq!((outcome.sent, reached.len()), (2, 1));
    drop(reached);
    assert_eq!(retry.try_recv(), Err(TryRecvError::Disconnected));

    let (sender, discarded) = mpsc::channel();
    queue.queue(&[]);
    queue.mark_batch_end(sender);
    assert!(dispatch(&mut queue, 0).1.is_empty());
    assert_eq!(discarded.try_recv(), Err(TryRecvError::Disconnected));
}

#[test]
fn load_complete_on_the_fourth_node_waits_for_the_second_open_flush() {
    for state in [STATE_JOINING, STATE_CHANGING_ACT] {
        let mut entrant = client(1, b"A");
        entrant.connection_state = state;
        for tag in 1..=3 {
            let mut payload = [tag; NODE_BYTES];
            payload[10] = 0x04;
            entrant.queue_packet(&payload);
        }
        let mut game = Game {
            clients: vec![entrant],
            application_membership: true,
            ..Game::default()
        };
        frame::update_clients(&mut game).unwrap();
        assert_eq!(game.clients[0].connection_state, STATE_IN_GAME);
        let queue = &mut game.clients[0].queue;
        for tag in 5..=7 {
            queue.queue(&[tag; NODE_BYTES]);
        }
        let expected = queue.chain();
        assert_eq!(expected.len(), 7);
        assert_eq!(&expected[3][..2], &[0x04, 0x48]);

        for status in [true, false] {
            for kind in [GameType::OpenHost, GameType::Closed] {
                let mut pending = queue.clone();
                let mut sent = Vec::new();
                let batches: &[(usize, bool)] = match kind {
                    GameType::OpenHost => &[(3, false), (3, true), (1, false)],
                    GameType::Closed => &[(7, true)],
                };
                for &(count, marked) in batches {
                    let outcome = flush::flush_client(
                        &mut pending,
                        kind,
                        status,
                        STATE_IN_GAME,
                        &mut no_status(),
                        &mut |bytes| {
                            sent.push(bytes.to_vec());
                            bytes.len()
                        },
                    );
                    assert_eq!((outcome.sent, outcome.load_complete), (count, marked));
                    assert_eq!(outcome.status_updates, status);
                    assert_eq!(pending.chain(), expected[sent.len()..]);
                }
                assert_eq!(sent, expected);
            }
        }
    }
}

#[test]
fn load_complete_survives_a_failed_head_but_not_node_reuse() {
    let mut entrant = client(1, b"A");
    entrant.connection_state = STATE_JOINING;
    entrant.queue_packet(&[0x01]);
    let mut game = Game {
        clients: vec![entrant],
        application_membership: true,
        ..Game::default()
    };
    frame::update_clients(&mut game).unwrap();
    let queue = &mut game.clients[0].queue;
    let original = queue.chain();
    assert_eq!(&original[0][..3], &[0x01, 0x04, 0x48]);
    let dispatch = |queue: &mut PacketQueue, accepted: bool| {
        flush::flush_client(
            queue,
            GameType::OpenHost,
            false,
            STATE_IN_GAME,
            &mut no_status(),
            &mut |bytes| if accepted { bytes.len() } else { 0 },
        )
    };
    let failed = dispatch(queue, false);
    assert_eq!((failed.sent, failed.load_complete), (0, false));
    assert_eq!(queue.chain(), original);
    let retried = dispatch(queue, true);
    assert_eq!((retried.sent, retried.load_complete), (1, true));

    // Identical bytes appended without the typed command must not stamp a later job.
    queue.queue(&original[0]);
    assert_eq!(queue.allocated(), 1);
    let reused = dispatch(queue, true);
    assert_eq!((reused.sent, reused.load_complete), (1, false));
}

#[test]
fn status_updates_run_only_for_state_four_with_the_flag() {
    for (flag, state, expected) in [
        (true, 4, true),
        (true, 3, false),
        (false, 4, false),
        (true, 5, false),
    ] {
        let mut queue = PacketQueue::new();
        let mut called = false;
        let mut status = |queue: &mut PacketQueue| {
            called = true;
            queue.queue(&[0x95]);
        };
        let outcome = flush::flush_client(
            &mut queue,
            GameType::Closed,
            flag,
            state,
            &mut status,
            &mut |bytes: &[u8]| bytes.len(),
        );
        assert_eq!(called, expected);
        assert_eq!(outcome.status_updates, expected);
        assert_eq!(
            outcome.sent,
            usize::from(expected),
            "status packets are flushed in the same call"
        );
    }
}

#[test]
fn a_zero_size_head_ends_the_flush_and_drops_the_node() {
    let mut queue = PacketQueue::new();
    queue.queue(&[]);
    let outcome = flush::flush_client(
        &mut queue,
        GameType::Closed,
        false,
        4,
        &mut no_status(),
        &mut |_: &[u8]| panic!("no send"),
    );
    assert_eq!(outcome.sent, 0);
    assert_eq!(queue.free_nodes(), 0, "neither released nor restored");
    assert!(!queue.has_dispatch_head());
}

#[test]
fn dispatch_gate_throttles_to_40_ms() {
    let mut gate = DispatchGate::default();
    assert!(!gate.should_dispatch(39, false));
    assert!(gate.should_dispatch(40, false));
    assert!(!gate.should_dispatch(79, false));
    assert!(
        gate.should_dispatch(79, true),
        "cursor or force skips the throttle"
    );
    assert_eq!(gate.last_tick, 40, "forced calls do not record the tick");
    assert!(gate.should_dispatch(80, false));
}

#[test]
fn empty_games_are_destroyed_after_300_s_or_inside_the_frame_window() {
    let mut last = 0;
    assert!(!flush::after_dispatch(0, &mut last, 1000, 10));
    assert_eq!(last, 1000);
    assert!(!flush::after_dispatch(0, &mut last, 301_000, 10));
    assert!(flush::after_dispatch(0, &mut last, 301_001, 10));
    let mut last = 0;
    assert!(flush::after_dispatch(0, &mut last, 5, 0x5DD));
    assert!(!flush::after_dispatch(0, &mut last, 5, 0x5DC));
    assert!(!flush::after_dispatch(0, &mut last, 5, 0x1D4C));
    let mut last = 77;
    assert!(!flush::after_dispatch(1, &mut last, 5, 0x600));
    assert_eq!(last, 0, "clients present reset dwLastUpdateTick");
}

// Direct framing, unicast, broadcast and shutdown.

fn unframe(frame: &[u8]) -> Vec<u8> {
    let (prefix, total) = frame_size(frame).unwrap().unwrap();
    assert_eq!(total, frame.len());
    Codebook::default()
        .inflate(&frame[prefix..total], CLIENT_INFLATE_LIMIT)
        .unwrap()
}

#[test]
fn direct_framing_follows_the_mode() {
    let codebook = Codebook::default();
    assert_eq!(
        direct::frame_direct(Mode::Setup, &[0xAF, 0x01], Some(&codebook)).unwrap(),
        vec![0xAF, 0x01]
    );
    assert_eq!(
        direct::frame_direct(Mode::System, &[0xFF, 0x01, 0x02], Some(&codebook)).unwrap(),
        vec![0xFF, 0x01, 0x02]
    );
    let b0 = direct::frame_direct(Mode::Setup, &[0xB0], Some(&codebook)).unwrap();
    assert_ne!(b0, vec![0xB0], "mode 0 without 0xAF is compressed");
    assert_eq!(unframe(&b0), vec![0xB0]);
    let short = direct::frame_direct(Mode::InGame, &[0x06], Some(&codebook)).unwrap();
    assert!(short[0] < 0xF0);
    assert_eq!(unframe(&short), vec![0x06]);
    let long: Vec<u8> = (0..0x204).map(|i| (i * 7 % 256) as u8).collect();
    let framed = direct::frame_direct(Mode::InGame, &long, Some(&codebook)).unwrap();
    assert_eq!(framed[0] & 0xF0, 0xF0, "two-byte header at 0xF0 and above");
    assert_eq!(unframe(&framed), long);
    assert!(
        direct::frame_direct(Mode::InGame, &[0; 0x205], Some(&codebook)).is_err(),
        "size > 0x204 halts"
    );
}

#[derive(Default)]
struct FakeSocket {
    sent: Vec<Vec<u8>>,
    short: bool,
    fail: bool,
    pending: bool,
    closed: bool,
}

impl ClientSocket for FakeSocket {
    fn send_once(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.fail {
            return Err(io::Error::other("send failed"));
        }
        self.sent.push(bytes.to_vec());
        Ok(if self.short { 1 } else { bytes.len() })
    }

    fn close_pending(&self) -> bool {
        self.pending
    }

    fn close(&mut self) {
        self.closed = true;
    }
}

#[test]
fn fog_unicast_counts_short_writes_and_skips_closing_connections() {
    let mut short = FakeSocket {
        short: true,
        ..FakeSocket::default()
    };
    assert!(direct::fog_unicast(Some(&mut short), &[1, 2, 3]));
    let mut pending = FakeSocket {
        pending: true,
        ..FakeSocket::default()
    };
    assert!(!direct::fog_unicast(Some(&mut pending), &[1]));
    assert!(pending.sent.is_empty());
    let mut failing = FakeSocket {
        fail: true,
        ..FakeSocket::default()
    };
    assert!(!direct::fog_unicast(Some(&mut failing), &[1]));
    assert!(!direct::fog_unicast(None, &[1]));
    let mut ok = FakeSocket::default();
    assert_eq!(
        direct::send_packet_to_client(Mode::Setup, Some(&mut ok), &[0xAF, 0], None).unwrap(),
        2
    );
    assert_eq!(
        direct::send_packet_to_client(Mode::Setup, Some(&mut failing), &[0xAF, 0], None).unwrap(),
        0
    );
}

#[test]
fn broadcast_goes_in_token_bucket_order_and_shutdown_closes_everything() {
    let mut a = FakeSocket::default();
    let mut b = FakeSocket {
        pending: true,
        ..FakeSocket::default()
    };
    let mut c = FakeSocket::default();
    let mut connections: [(u32, &mut dyn ClientSocket); 3] =
        [(3, &mut a), (2, &mut b), (1, &mut c)];
    assert_eq!(
        direct::broadcast_to_all(&mut connections, &[0x5A]),
        vec![1, 3]
    );
    assert_eq!(direct::shutdown_broadcast(&mut connections), vec![1, 3]);
    assert_eq!(a.sent, vec![vec![0x5A], vec![0xB0]]);
    assert!(b.sent.is_empty());
    assert_eq!(c.sent, vec![vec![0x5A], vec![0xB0]], "raw 0xB0");
    assert!(a.closed && b.closed && c.closed);
}

// Control replies, hosted games, shutdown and packet classification.

#[test]
fn control_replies_have_the_server_cmd_layouts() {
    let b0 = control::connection_terminated(7);
    assert_eq!((b0.client, b0.mode, b0.bytes), (7, Mode::Setup, vec![0xB0]));
    let single = control::single_byte_06(7);
    assert_eq!((single.mode, single.bytes), (Mode::InGame, vec![0x06]));
    assert_eq!(control::connection_refused(7, 2).bytes, hex("b402000000"));
    let entry = control::hosted_game_entry(7, 0x0102, 0x0304, b"game-one-is-long-name");
    assert_eq!(entry.bytes.len(), 0x35);
    assert_eq!(entry.bytes[0], 0xB2);
    assert_eq!(
        &entry.bytes[1..16],
        b"game-one-is-lon",
        "SStrCopy 0x10 keeps 15 characters"
    );
    assert!(entry.bytes[16..0x31].iter().all(|&b| b == 0));
    assert_eq!(
        &entry.bytes[0x31..0x35],
        &[0x04, 0x03, 0x02, 0x01],
        "unique code, then guild flags"
    );
}

#[test]
fn hosted_game_list_ends_with_the_sentinel() {
    let slots = [
        None,
        Some(HostedGame {
            server_token: 7,
            name: b"a".to_vec(),
            clients: vec![HostedClient::default(); 2],
            open_host: false,
        }),
        Some(HostedGame {
            server_token: 9,
            name: b"b".to_vec(),
            clients: Vec::new(),
            open_host: false,
        }),
    ];
    let list = control::request_hosted_games(3, &slots);
    assert_eq!(list.len(), 3);
    assert_eq!(
        (list[0].bytes[1], &list[0].bytes[0x31..0x35]),
        (b'a', &[2, 0, 7, 0][..])
    );
    assert_eq!(
        (list[1].bytes[1], &list[1].bytes[0x31..0x35]),
        (b'b', &[0, 0, 9, 0][..])
    );
    assert_eq!(&list[2].bytes[0x31..0x35], &[0, 0, 0xFF, 0xFF]);
    assert!(list[2].bytes[1..0x31].iter().all(|&b| b == 0));
}

#[test]
fn shutdown_all_games_orders_b0_save_b3_06_cleanup_per_client() {
    let slots = [
        Some(HostedGame {
            server_token: 1,
            name: Vec::new(),
            clients: vec![
                HostedClient {
                    client: 4,
                    save_chunks: 2,
                },
                HostedClient {
                    client: 5,
                    save_chunks: 0,
                },
            ],
            open_host: true,
        }),
        None,
        Some(HostedGame {
            server_token: 2,
            name: Vec::new(),
            clients: vec![HostedClient {
                client: 6,
                save_chunks: 3,
            }],
            open_host: false,
        }),
    ];
    let steps = control::shutdown_all_games(&slots);
    let expected = vec![
        ShutdownStep::Send(control::connection_terminated(4)),
        ShutdownStep::Save { client: 4 },
        ShutdownStep::SaveFileChunk { client: 4 },
        ShutdownStep::SaveFileChunk { client: 4 },
        ShutdownStep::Send(control::single_byte_06(4)),
        ShutdownStep::CleanUp { client: 4 },
        ShutdownStep::Send(control::connection_terminated(5)),
        ShutdownStep::Save { client: 5 },
        ShutdownStep::Send(control::single_byte_06(5)),
        ShutdownStep::CleanUp { client: 5 },
        ShutdownStep::DestroyGame { slot: 0 },
        ShutdownStep::Send(control::connection_terminated(6)),
        ShutdownStep::Save { client: 6 },
        ShutdownStep::Send(control::single_byte_06(6)),
        ShutdownStep::CleanUp { client: 6 },
        ShutdownStep::DestroyGame { slot: 2 },
    ];
    assert_eq!(steps, expected);
}

#[test]
fn packet_classes_follow_the_opcode_ranges() {
    // Unsized or incomplete frames need more data (3). Ends above 0x204 fail (4). Complete game
    // and setup frames select modes 1 and 0. Opcode 0xFF requires a token match for mode 2.
    use super::control::Classified::{self, Ban, NeedMore};
    let frame = |class, size| Classified::Frame { class, size };
    assert_eq!(control::classify(&[], false), NeedMore, "empty buffer");
    // 0x15 chat: two strings from offset 3, then the signed trailing length byte.
    let chat = hex("15010041000000");
    assert_eq!(control::classify(&chat, false), frame(PacketClass::InGame, 7));
    assert_eq!(control::classify(&chat[..6], false), NeedMore);
    assert_eq!(control::classify(&hex("15010041000080"), true), Ban, "end 7 - 128 as u16");
    let join_act = d2_gs::d2gs_messages::ClientMessage::JoinAct(
        d2_gs::d2gs_messages::c2s::JoinAct {},
    )
    .encode();
    assert_eq!(join_act[0], 0x6B);
    assert_eq!(
        control::classify(&join_act, false),
        frame(PacketClass::Setup, join_act.len())
    );
    assert_eq!(control::classify(&[0x71, 0, 0, 0], true), NeedMore, "no width from 0x71");
    let system = [0xFF; 16];
    assert_eq!(control::classify(&system, true), frame(PacketClass::System, 16));
    assert_eq!(control::classify(&system, false), Ban, "0xFF without a filter match");
    assert_eq!(control::classify(&system[..15], false), NeedMore);
    assert!(
        control::system_control(false).is_empty(),
        "standalone has no BattleNetServerService"
    );
}

// ---- writers ----

#[test]
fn join_group_writers_match_the_recorded_join() {
    let join = PlayerJoin {
        guid: 1,
        class: 1,
        name: b"Sorcllglfnuv",
        level: 99,
        party_id: 0xFFFF,
        ..PlayerJoin::default()
    };
    // The join packet carries the character name, level and no-party sentinel.
    assert_eq!(
        writers::player_join(&join),
        hex("5b24000100000001536f72636c6c676c666e7576000000006300ffff0000000000000000")
    );
    // The join event also includes the account name.
    let event = EventMessage::player_joined(b"Sorcllglfnuv", b"guest1330");
    assert_eq!(
        writers::system_message(&event).unwrap(),
        hex("5a02040000000000536f72636c6c676c666e75760000000067756573743133333000000000000000")
    );
    assert_eq!(
        writers::score_update(1, 0),
        hex("65010000000000"),
        "record 286"
    );
    assert_eq!(
        writers::player_party(1, 0xFFFF),
        hex("8d01000000ffff"),
        "record 287"
    );
    assert_eq!(
        frame::item_requirements_met(0, 1, 0),
        hex("4800000100000000000000"),
        "records 281, 283"
    );
    assert_eq!(writers::state_command(4), vec![0x04], "record 282");
}

#[test]
fn guild_fields_extend_the_0x5b_length() {
    let join = PlayerJoin {
        guid: 2,
        class: 3,
        name: b"x",
        guild_flags: 5,
        guild_tag: b"AB",
        guild_name: b"Guild",
        ..PlayerJoin::default()
    };
    let packet = writers::player_join(&join);
    assert_eq!(packet.len(), 0x22 + 2 + 1 + 5 + 1);
    assert_eq!(
        u16::from_le_bytes([packet[1], packet[2]]) as usize,
        packet.len()
    );
    assert_eq!(&packet[32..34], &[5, 0]);
    assert_eq!(&packet[34..], b"AB\0Guild\0");
}

#[test]
fn set_attribute_widths_match_the_reference_stats_and_boundaries() {
    // Exercise stat values spanning all three encoded widths.
    let stats = [
        (0, 0x9c),
        (1, 0x23),
        (2, 0x3c),
        (3, 0x14e),
        (7, 0x31200),
        (9, 0xe700),
        (0xb, 0x1f000),
        (0xc, 0x63),
        (0xf, 0x2625a0),
    ];
    let expected = [
        "1d009c",
        "1d0123",
        "1d023c",
        "1e034e01",
        "1f0700120300",
        "1e0900e7",
        "1f0b00f00100",
        "1d0c63",
        "1f0fa0252600",
    ];
    for ((stat, value), expected) in stats.into_iter().zip(expected) {
        assert_eq!(writers::set_attribute(stat, value).unwrap(), hex(expected));
    }
    assert_eq!(writers::set_attribute(1, 0xFE).unwrap(), hex("1d01fe"));
    assert_eq!(writers::set_attribute(1, 0xFF).unwrap(), hex("1e01ff00"));
    assert_eq!(writers::set_attribute(1, 0xFFFE).unwrap(), hex("1e01feff"));
    assert_eq!(
        writers::set_attribute(1, 0xFFFF).unwrap(),
        hex("1f01ffff0000")
    );
    assert!(writers::set_attribute(0xFF, 1).is_err());
    assert_eq!(
        writers::stat_change_player(0x20, 1, 0x0c, 0x63).unwrap(),
        hex("20010000000c63000000")
    );
    assert!(writers::stat_change_player(0x20, 1, 0x100, 0).is_err());
}

#[test]
fn gold_and_experience_writers_pick_delta_or_absolute_forms() {
    assert_eq!(
        writers::gold(0x0f1b30, 0),
        hex("1f0e301b0f00"),
        "record 128"
    );
    assert_eq!(writers::gold(10, 9), hex("1901"));
    assert_eq!(writers::gold(0x10E, 0x10), hex("19fe"));
    assert_eq!(
        writers::gold(0x10F, 0x10),
        hex("1e0e0f01"),
        "delta 0xFF uses the absolute value"
    );
    assert_eq!(
        writers::gold(5, 10),
        hex("1d0e05"),
        "a decrease uses the absolute value"
    );
    assert_eq!(writers::gold(0xFFFF, 0), hex("1f0effff0000"));
    assert_eq!(
        writers::experience(0xe4bf4009, 0),
        hex("1c0940bfe4"),
        "record 129"
    );
    assert_eq!(writers::experience(10, 0), hex("1a0a"));
    assert_eq!(writers::experience(0xFE, 0), hex("1afe"));
    assert_eq!(writers::experience(0xFF, 0), hex("1bff00"));
    assert_eq!(writers::experience(0xFFFE, 0), hex("1bfeff"));
    assert_eq!(writers::experience(0xFFFF, 0), hex("1cffff0000"));
    assert_eq!(
        writers::experience(5, 10),
        hex("1c05000000"),
        "a decrease sends the absolute value"
    );
}

#[test]
fn vitals_bit_writers_match_the_recorded_bytes_and_field_widths() {
    // Check packed vitals with both zero and nonzero position fields.
    assert_eq!(
        writers::vitals_medium(0x455, 0x373, 0x230, 0, 0, 0, 0),
        hex("955584b9018c00000000000000")
    );
    assert_eq!(
        writers::vitals_medium(0x456, 0x38e, 0x230, 0x12ff, 0x1615, 0xff, 0x15),
        hex("955604c7018ce05fa2c2e2bf02")
    );
    let big = writers::vitals_big(0x7fff, 1, 2, 100, 0x7f, 0x1234, 0x5678, 9, 10);
    assert_eq!(big.len(), 15);
    assert_eq!(
        read_bits(&big, &BIG),
        vec![0x18, 0x7fff, 1, 2, 100, 0x7f, 0x1234, 0x5678, 9, 10]
    );
    let small = writers::vitals_small(0x230, 0x12ff, 0x1615, 0xff, 0x15);
    assert_eq!(small.len(), 9);
    assert_eq!(
        read_bits(&small, &SMALL),
        vec![0x96, 0x230, 0x12ff, 0x1615, 0xff, 0x15]
    );
    let masked = writers::vitals_medium(0xffff, 0, 0, 0, 0, 0, 0);
    assert_eq!(
        read_bits(&masked, &MEDIUM)[1..3],
        [0x7fff, 0],
        "values are masked to the field width"
    );
    let mut bits = BitBuffer::new(1);
    bits.write(0xff, 8);
    assert!(!bits.end);
    bits.write(1, 1);
    assert!(bits.end, "overflow sets bEnd");
}

#[test]
fn leave_and_health_writers() {
    assert_eq!(writers::remove_client(1), hex("5c01000000"));
    assert_eq!(writers::health_update(0, 1, 0x40), hex("ab000100000040"));
    let mut long = EventMessage::player_joined(b"", b"");
    long.name1 = [b'a'; 16];
    assert!(
        writers::system_message(&long).is_err(),
        "strlen(name1) >= 16 halts"
    );
}

// Vitals packet selection, status updates and regeneration.

fn sorceress() -> PlayerVitals {
    PlayerVitals {
        hitpoints: 0x456 << 8,
        max_life: 0x600 << 8,
        mana: 0x39f << 8,
        max_mana: 0x39f << 8,
        stamina: 0x230 << 8,
        max_stamina: 0x230 << 8,
        position: (0x12ff, 0x1615),
        path_sp1: Some((0, 0)),
        ..PlayerVitals::default()
    }
}

fn primed(unit: &PlayerVitals) -> PlayerBasics {
    let mut basics = PlayerBasics::default();
    let mut queue = PacketQueue::new();
    assert!(vitals::life_mana_stamina_location_update(
        Some(&mut basics),
        unit,
        0,
        true,
        &mut queue
    ));
    basics
}

#[test]
fn forced_evaluation_without_changes_counts_skips_and_returns_one() {
    let unit = sorceress();
    let mut basics = primed(&unit);
    let mut queue = PacketQueue::new();
    for skip in 1..=4 {
        assert!(vitals::life_mana_stamina_location_update(
            Some(&mut basics),
            &unit,
            0,
            true,
            &mut queue
        ));
        assert_eq!(basics.skip_tick, skip);
    }
    assert!(queue.chain().is_empty());
}

#[test]
fn unforced_evaluation_needs_a_ten_percent_life_change() {
    let mut unit = sorceress();
    let mut basics = primed(&unit);
    let mut queue = PacketQueue::new();
    unit.hitpoints += 0x9a << 8; // 154 / 1536 = 10.0 % -> integer 10
    assert!(!vitals::life_mana_stamina_location_update(
        Some(&mut basics),
        &PlayerVitals {
            hitpoints: unit.hitpoints - (1 << 8),
            ..unit
        },
        0,
        false,
        &mut queue
    ));
    assert!(vitals::life_mana_stamina_location_update(
        Some(&mut basics),
        &unit,
        0,
        false,
        &mut queue
    ));
    let chain = queue.chain();
    assert_eq!(chain.len(), 1);
    assert_eq!(read_bits(&chain[0], &MEDIUM)[..2], [0x95, 0x456 + 0x9a]);
    let mut dead = sorceress();
    dead.hitpoints = 0x80;
    assert!(
        !vitals::life_mana_stamina_location_update(Some(&mut basics), &dead, 0, false, &mut queue),
        "life 0 with cached life"
    );
    let mut zero_max = sorceress();
    zero_max.max_life = 0xff;
    assert!(!vitals::life_mana_stamina_location_update(
        Some(&mut basics),
        &zero_max,
        0,
        true,
        &mut queue
    ));
    assert!(!vitals::life_mana_stamina_location_update(
        None, &unit, 0, true, &mut queue
    ));
}

#[test]
fn packet_choice_follows_regen_then_life_mana_then_stamina_then_movement() {
    let unit = sorceress();
    // health potion -> projected regen percent differs -> 0x18
    let mut pot = unit;
    pot.health_pot = Some(PotionList {
        regen: 0x100,
        expire_frame: 100,
        ..PotionList::default()
    });
    let mut basics = primed(&unit);
    let mut queue = PacketQueue::new();
    vitals::life_mana_stamina_location_update(Some(&mut basics), &pot, 50, true, &mut queue);
    let packet = queue.chain().remove(0);
    let fields = read_bits(&packet, &BIG);
    assert_eq!(fields[0], 0x18);
    assert_eq!(
        fields[4],
        ((0x100 * 50 + (0x456 << 8)) >> 8) * 100 / 0x600,
        "GetHPRegen projection"
    );
    // stamina only -> 0x96
    let mut tired = unit;
    tired.stamina -= 3 << 8;
    let mut basics = primed(&unit);
    let mut queue = PacketQueue::new();
    vitals::life_mana_stamina_location_update(Some(&mut basics), &tired, 0, true, &mut queue);
    assert_eq!(
        read_bits(&queue.chain()[0], &SMALL),
        vec![0x96, 0x230 - 3, 0x12ff, 0x1615, 0xff, 0x15]
    );
    // more than three skips, then a 2-tile move -> 0x96; a 1-tile move keeps skipping
    let mut basics = primed(&unit);
    let mut queue = PacketQueue::new();
    for _ in 0..4 {
        vitals::life_mana_stamina_location_update(Some(&mut basics), &unit, 0, true, &mut queue);
    }
    let mut near = unit;
    near.position.0 += 1;
    vitals::life_mana_stamina_location_update(Some(&mut basics), &near, 0, true, &mut queue);
    assert!(queue.chain().is_empty());
    assert_eq!(basics.skip_tick, 5);
    let mut moved = unit;
    moved.position.1 += 2;
    vitals::life_mana_stamina_location_update(Some(&mut basics), &moved, 0, true, &mut queue);
    assert_eq!(
        read_bits(&queue.chain()[0], &SMALL)[..4],
        [0x96, 0x230, 0x12ff, 0x1617]
    );
    assert_eq!((basics.skip_tick, basics.y), (0, 0x1617));
}

#[test]
fn gold_and_experience_follow_the_vitals_packet() {
    let unit = sorceress();
    let mut basics = primed(&unit);
    let mut changed = unit;
    changed.hitpoints += 1 << 8;
    changed.gold = 25;
    changed.experience = 300;
    let mut queue = PacketQueue::new();
    vitals::life_mana_stamina_location_update(Some(&mut basics), &changed, 0, true, &mut queue);
    let chain = queue.chain();
    assert_eq!(chain[0][0], 0x95);
    assert_eq!(&chain[0][13..], &hex("19191b2c01")[..]);
    // also on the skip path
    let mut basics = primed(&unit);
    let mut richer = unit;
    richer.gold = 1;
    let mut queue = PacketQueue::new();
    vitals::life_mana_stamina_location_update(Some(&mut basics), &richer, 0, true, &mut queue);
    assert_eq!(queue.chain(), vec![hex("1901")]);
}

#[test]
fn split_funded_purchase_reports_carried_gold_on_the_next_forced_status_pass() {
    let stash = writers::set_attribute(15, 160_000).unwrap();
    let carried = writers::gold(0, 10_000);
    for purchase_tick in [9, 10] {
        let mut buyer = placed(1, b"Buyer");
        buyer.basics = primed(&PlayerVitals { gold: 10_000, ..sorceress() });
        buyer.changed_stats.push((15, 160_000));
        buyer.room_ticker = purchase_tick - 1;
        let mut game = Game { clients: vec![buyer], application_room_updates: true, ..Game::default() };
        frame::update_single_client(&mut game, 0).unwrap();
        frame::send_player_vital_stats(&mut game.clients[0], 0);
        if purchase_tick == 9 {
            assert_eq!(sent(&mut game, 0), stash);
            assert_eq!(game.clients[0].room_ticker, 9);
            // The next flush also has a dispatch head, now at ticker ten.
            let update = writers::set_attribute(0, 25).unwrap();
            game.clients[0].changed_stats.push((0, 25));
            frame::update_single_client(&mut game, 0).unwrap();
            frame::send_player_vital_stats(&mut game.clients[0], 1);
            assert_eq!(sent(&mut game, 0), [update.as_slice(), &carried].concat());
        } else {
            assert_eq!(sent(&mut game, 0), [stash.as_slice(), &carried].concat());
        }
        assert_eq!(game.clients[0].room_ticker, 0);
    }
}

#[test]
fn idle_placement_reports_after_four_skipped_status_passes() {
    // At join the player is primed before placement. Unchanged vitals leave only the
    // change of position to report. A queued pong shortens the evaluation interval.
    let pong = crate::session::pong().encode();
    for (with_pong, interval) in [(true, 10), (false, 20)] {
        let start = PlayerVitals { position: (0, 0), stamina: 90 << 8, max_stamina: 90 << 8, ..sorceress() };
        let mut client = placed(1, b"Stationary");
        client.basics = primed(&start);
        client.unit = Some(PlayerVitals { position: (4473, 4628), ..start });
        client.room_ticker = 0;
        let mut game = Game { clients: vec![client], application_room_updates: true, ..Game::default() };
        for tick in 1..=10 * interval {
            let mut expected = Vec::new();
            if with_pong {
                game.clients[0].queue_packet(&pong);
                expected.extend_from_slice(&pong);
            }
            frame::update_single_client(&mut game, 0).unwrap();
            frame::send_player_vital_stats(&mut game.clients[0], tick);
            if tick == 5 * interval {
                expected.extend_from_slice(&writers::vitals_small(90, 4473, 4628, 121, 20));
                assert_eq!(game.clients[0].basics.skip_tick, 0);
            }
            assert_eq!(game.clients[0].room_ticker, (tick % interval) as i32);
            assert_eq!(sent(&mut game, 0), expected, "pong {with_pong}, tick {tick}");
        }
    }
}

#[test]
fn vitals_force_rule_and_ticker_reset() {
    let unit = sorceress();
    let mut basics = primed(&unit);
    let mut queue = PacketQueue::new();
    let mut ticker = 19;
    vitals::send_player_vital_stats(&mut ticker, &mut basics, Some(&unit), 0, &mut queue);
    assert_eq!(
        ticker, 19,
        "no head, ticker < 20: unforced, no change, returns 0"
    );
    ticker = 20;
    vitals::send_player_vital_stats(&mut ticker, &mut basics, Some(&unit), 0, &mut queue);
    assert_eq!(ticker, 0);
    queue.queue(&[0x67]);
    ticker = 10;
    vitals::send_player_vital_stats(&mut ticker, &mut basics, Some(&unit), 0, &mut queue);
    assert_eq!(ticker, 0, "head and ticker >= 10");
    ticker = 9;
    vitals::send_player_vital_stats(&mut ticker, &mut basics, Some(&unit), 0, &mut queue);
    assert_eq!(ticker, 9);
    ticker = 30;
    vitals::send_player_vital_stats(&mut ticker, &mut basics, None, 0, &mut queue);
    assert_eq!(ticker, 30, "no control unit");
}

#[test]
fn town_mana_waits_for_the_next_status_check_and_stops_at_full() {
    use d2_gs::d2gs_messages::ServerMessage;

    // At 7/256 mana per frame the last three points arrive on frames 37, 74 and 110.
    // Only the last one falls on a queued check between two idle checks.
    for (queued, full_frame) in [(true, 110), (false, 120)] {
        let mut unit = PlayerVitals {
            mode: PlayerMode::TownNeutral,
            mana: 87 << 8,
            max_mana: 90 << 8,
            charstats_mana_regen: Some(120),
            ..sorceress()
        };
        let mut basics = primed(&unit);
        let mut ticker = 0;
        let mut sent = Vec::new();
        let prefix = if queued { writers::state_command(4) } else { Vec::new() };
        for frame in 1..=140 {
            vitals::periodic_stat_regen(&mut unit);
            ticker += 1;
            let mut queue = PacketQueue::new();
            if queued {
                queue.queue(&prefix);
            }
            vitals::send_player_vital_stats(&mut ticker, &mut basics, Some(&unit), frame, &mut queue);
            let bytes = queue.chain().concat();
            let packet = bytes.strip_prefix(prefix.as_slice()).unwrap();
            if !packet.is_empty() {
                let ServerMessage::Vitals(v) = ServerMessage::decode(packet).unwrap() else {
                    panic!("expected 0x95 at frame {frame}");
                };
                sent.push((frame, v.mana));
            }
        }
        assert_eq!(sent, [(40, 88), (80, 89), (full_frame, 90)]);
        assert_eq!(unit.mana, unit.max_mana);
    }
}

#[test]
fn regen_hp_clamps_and_stages_0xab_past_a_four_point_change() {
    let mut unit = PlayerVitals {
        hitpoints: 4 << 8,
        max_life: 128 << 8,
        hpregen: 1 << 8,
        ..PlayerVitals::default()
    };
    assert_eq!(
        vitals::regen_hp(&mut unit),
        Some(vitals::StagedHealth { hp_pct128: 5 })
    );
    assert_eq!(unit.last_sent_hp_pct, 5);
    assert_eq!(vitals::regen_hp(&mut unit), None, "6 - 5 <= 4");
    let mut none = PlayerVitals {
        hitpoints: 7,
        max_life: 128 << 8,
        ..PlayerVitals::default()
    };
    assert_eq!(vitals::regen_hp(&mut none), None);
    assert_eq!(none.hitpoints, 7, "hpregen 0 returns before the floor");
    let mut full = PlayerVitals {
        hitpoints: (128 << 8) - 1,
        max_life: 128 << 8,
        hpregen: 5,
        last_sent_hp_pct: 0x80,
        health_pot: Some(PotionList {
            regen: 1,
            expire_frame: 9,
            ..PotionList::default()
        }),
        ..PlayerVitals::default()
    };
    assert_eq!(vitals::regen_hp(&mut full), None);
    assert_eq!(full.hitpoints, 128 << 8);
    assert!(
        full.health_pot.is_none(),
        "full life removes the potion list"
    );
    let mut draining = PlayerVitals {
        hitpoints: 0x180,
        max_life: 128 << 8,
        hpregen: -0x100,
        last_sent_hp_pct: 1,
        ..PlayerVitals::default()
    };
    vitals::regen_hp(&mut draining);
    assert_eq!(draining.hitpoints, 0x100, "floor at one life point");
}

#[test]
fn stamina_recovery_depends_on_mode_and_bonus() {
    let base = PlayerVitals {
        stamina: 0x1000,
        max_stamina: 0x1f000,
        ..PlayerVitals::default()
    };
    let mut neutral = base;
    vitals::recover_stamina(&mut neutral);
    assert_eq!(neutral.stamina, 0x1000 + 0x1f0);
    let mut town_walk = PlayerVitals {
        mode: PlayerMode::TownWalk,
        ..base
    };
    vitals::recover_stamina(&mut town_walk);
    assert_eq!(town_walk.stamina, 0x1000 + 0xf8);
    let mut exhausted_walk = PlayerVitals {
        mode: PlayerMode::Walk,
        stamina: 0x80,
        ..base
    };
    vitals::recover_stamina(&mut exhausted_walk);
    assert_eq!(exhausted_walk.stamina, 0x80);
    let mut other = PlayerVitals {
        mode: PlayerMode::Other,
        staminarecoverybonus: 999,
        ..base
    };
    vitals::recover_stamina(&mut other);
    assert_eq!(other.stamina, 0x1000);
    other.staminarecoverybonus = 1000;
    vitals::recover_stamina(&mut other);
    assert_eq!(other.stamina, 0x1000 + 0x1f0 * 11);
    let mut near_max = PlayerVitals {
        stamina: 0x1f000 - 1,
        ..base
    };
    vitals::recover_stamina(&mut near_max);
    assert_eq!(near_max.stamina, 0x1f000);
}

#[test]
fn mana_regeneration_uses_charstats_and_bonuses() {
    let base = PlayerVitals {
        mana: 0,
        max_mana: 0xe700,
        charstats_mana_regen: Some(5),
        ..PlayerVitals::default()
    };
    let mut plain = base;
    vitals::regen_mana(&mut plain);
    assert_eq!(plain.mana, 0xe700 / 125);
    let mut bonus = PlayerVitals {
        manarecoverybonus: 50,
        ..base
    };
    vitals::regen_mana(&mut bonus);
    assert_eq!(bonus.mana, 0xe700 / 125 * 150 / 100);
    let mut zero_regen = PlayerVitals {
        charstats_mana_regen: Some(0),
        ..base
    };
    vitals::regen_mana(&mut zero_regen);
    assert_eq!(zero_regen.mana, 0xe700 / 7500);
    let mut flat = PlayerVitals {
        no_mana_regen: true,
        manarecovery: 3,
        charstats_mana_regen: None,
        ..base
    };
    vitals::regen_mana(&mut flat);
    assert_eq!(flat.mana, 3);
    let mut no_row = PlayerVitals {
        charstats_mana_regen: None,
        ..base
    };
    vitals::regen_mana(&mut no_row);
    assert_eq!(no_row.mana, 0);
    let mut full = PlayerVitals {
        mana: 0xe700,
        mana_pot: Some(PotionList {
            regen: 0,
            expire_frame: 3,
            ..PotionList::default()
        }),
        ..base
    };
    vitals::regen_mana(&mut full);
    assert_eq!(full.mana, 0xe700);
    assert!(full.mana_pot.is_none());
}

#[test]
fn apply_percent_takes_the_d2common_branches() {
    assert_eq!(vitals::apply_percent(200, 50, 0), 0);
    assert_eq!(vitals::apply_percent(200, 50, 100), 100);
    assert_eq!(
        vitals::apply_percent(0x200000, 50, 100),
        0x200000 / 100 * 50
    );
    assert_eq!(vitals::apply_percent(10, 0x20000, 100), 0x20000 / 100 * 10);
    assert_eq!(vitals::apply_percent(1000, 0x10010, 0x2000), 8001);
}

#[test]
fn dead_players_do_not_regenerate() {
    let mut unit = PlayerVitals {
        dead: true,
        hitpoints: 0x100,
        max_life: 0x1000,
        hpregen: 0x10,
        stamina: 0,
        max_stamina: 0x1000,
        ..PlayerVitals::default()
    };
    assert_eq!(vitals::periodic_stat_regen(&mut unit), None);
    assert_eq!((unit.hitpoints, unit.stamina), (0x100, 0));
}

// Nearby position collection and delivery.

#[test]
fn nearby_collects_only_players_and_stops_before_the_last_node() {
    let player = NearUnit {
        unit_type: UNIT_PLAYER,
        guid: 1,
        x: 100,
        y: 100,
    };
    let monster = NearUnit {
        unit_type: 1,
        guid: 9,
        x: 100,
        y: 101,
    };
    let peer = NearUnit {
        unit_type: UNIT_PLAYER,
        guid: 2,
        x: 103,
        y: 102,
    };
    let only = nearby::collect((100, 100), &[player, monster], 55);
    assert_eq!(
        only,
        vec![VisibilityEntry {
            unit_type: 0,
            guid: 1,
            x: 100,
            y: 100
        }]
    );
    // The loop stops before the last node: two players give one entry, three give two, and
    // the farthest is left out.
    let two = nearby::collect((100, 100), &[player, peer], 55);
    assert_eq!(two.len(), 1, "{two:?}");
    let near = NearUnit {
        unit_type: UNIT_PLAYER,
        guid: 3,
        x: 101,
        y: 100,
    };
    let three = nearby::collect((100, 100), &[player, peer, near], 55);
    assert_eq!(three.iter().map(|entry| entry.guid).collect::<Vec<_>>(), vec![1, 3], "{three:?}");
}

#[test]
fn nearby_with_no_player_in_reach_sends_nothing() {
    assert!(nearby::collect((100, 100), &[], 55).is_empty());
    let monster = NearUnit {
        unit_type: 1,
        guid: 9,
        x: 100,
        y: 101,
    };
    assert!(nearby::collect((100, 100), &[monster], 55).is_empty());
    let mut queue = PacketQueue::new();
    queue.queue(&[1, 2, 3]);
    nearby::send_nearby_unit_positions(&mut queue, 10, Some((100, 100)), &[]).unwrap();
    nearby::send_nearby_unit_positions(&mut queue, 10, Some((100, 100)), &[monster]).unwrap();
    assert_eq!(queue.head_size(), Some(3), "no 0x16 without a collected player");
    assert_eq!(queue.chain()[0], vec![1, 2, 3]);
}

#[test]
fn nearby_needs_a_head_and_ticker_ten_and_fits_the_head() {
    let player = NearUnit {
        unit_type: UNIT_PLAYER,
        guid: 1,
        x: 0x12ff,
        y: 0x1615,
    };
    let mut empty = PacketQueue::new();
    nearby::send_nearby_unit_positions(&mut empty, 30, Some((0x12ff, 0x1615)), &[player]).unwrap();
    assert!(empty.chain().is_empty());
    let mut queue = PacketQueue::new();
    queue.queue(&[1, 2, 3]);
    nearby::send_nearby_unit_positions(&mut queue, 9, Some((0x12ff, 0x1615)), &[player]).unwrap();
    assert_eq!(queue.head_size(), Some(3));
    nearby::send_nearby_unit_positions(&mut queue, 10, None, &[player]).unwrap();
    assert_eq!(queue.head_size(), Some(3), "no control unit");
    nearby::send_nearby_unit_positions(&mut queue, 10, Some((0x12ff, 0x1615)), &[player]).unwrap();
    assert_eq!(queue.head_size(), Some(3 + 22), "nSize += 9n + 13");
    assert_eq!(
        queue.chain()[0],
        hex("010203161600010001000000ff121516000000000000000000")
    );
    let mut full = PacketQueue::new();
    full.queue(&[0; 491]);
    nearby::send_nearby_unit_positions(&mut full, 10, Some((0, 0)), &[player]).unwrap();
    assert_eq!(full.head_size(), Some(491), "limit (499 - 491) / 9 == 0");
    let mut room = PacketQueue::new();
    room.queue(&[0; 490]);
    nearby::send_nearby_unit_positions(&mut room, 10, Some((0, 0)), &[player]).unwrap();
    assert_eq!(room.head_size(), Some(512));
}

// Client updates and join and leave broadcasts.

fn client(guid: u32, name: &[u8]) -> Client {
    Client {
        client_no: guid as i32,
        guid,
        class: 1,
        char_name: name.to_vec(),
        account: b"acct".to_vec(),
        level: 99,
        party_id: 0xFFFF,
        unit: Some(sorceress()),
        near_rooms_active: true,
        ..Client::default()
    }
}

#[test]
fn joining_waits_for_active_near_rooms_and_counts_the_ticker() {
    let mut waiting = client(1, b"A");
    waiting.connection_state = STATE_JOINING;
    waiting.near_rooms_active = false;
    let mut game = Game {
        frame: 0,
        clients: vec![waiting],
        ..Game::default()
    };
    frame::server_game_loop(&mut game, 0).unwrap();
    frame::server_game_loop(&mut game, 0).unwrap();
    assert_eq!(game.frame, 2);
    assert_eq!(game.clients[0].connection_state, STATE_JOINING);
    assert_eq!(game.clients[0].room_ticker, 2);
    assert!(game.clients[0].queue.chain().is_empty());
}

#[test]
fn act_change_returns_to_state_four_with_start_act_and_inventory() {
    let mut changing = client(1, b"A");
    changing.connection_state = STATE_CHANGING_ACT;
    let mut game = Game {
        frame: 0,
        clients: vec![changing],
        ..Game::default()
    };
    frame::update_clients(&mut game).unwrap();
    assert_eq!(game.clients[0].connection_state, STATE_IN_GAME);
    assert_eq!(
        game.clients[0].queue.chain(),
        vec![hex("044800000100000000000000")]
    );
}

#[test]
fn act_completion_refreshes_equipment_only_for_later_room_observers() {
    use d2_gs::d2gs_messages::{ServerMessage, s2c};

    let reassign = crate::world::portal::reassign(2, [100, 110]);
    let modifiers = ServerMessage::Relator1(s2c::Relator1 { unit_id: 2, ..Default::default() }).encode();
    let requirements = ServerMessage::Relator2(s2c::Relator2 { unit_id: 2, ..Default::default() }).encode();
    for ready in [false, true] {
        let mut traveler = placed(2, b"Traveler");
        traveler.connection_state = STATE_CHANGING_ACT;
        traveler.near_rooms_active = ready;
        traveler.teleported = Some(reassign.clone());
        // The newest client reads the room before the traveler completes loading.
        let mut game = Game {
            clients: vec![placed(1, b"Later"), traveler, placed(3, b"Earlier")],
            appended_clients: true,
            ..Game::default()
        };
        frame::link_unit(&mut game, 1);
        frame::update_clients(&mut game).unwrap();
        assert_eq!(sent(&mut game, 2), reassign);
        if ready {
            assert_eq!(sent(&mut game, 1), [reassign.clone(), vec![0x04], requirements.clone()].concat());
            assert_eq!(sent(&mut game, 0), [reassign.clone(), modifiers.clone(), requirements.clone()].concat());

            // Equipment changes already supply the pair. A player assignment
            // carries its own equipment and skips the refresh altogether.
            let parts = frame::PlayerParts { items: vec![modifiers.clone(), requirements.clone()], ..Default::default() };
            frame::packet_update_for_client_with(&mut game, 1, 0, &parts);
            assert_eq!(sent(&mut game, 0), [reassign.clone(), modifiers.clone(), requirements.clone()].concat());
            game.clients[1].new_unit = true;
            frame::packet_update_for_client(&mut game, 1, 0);
            assert_eq!(sent(&mut game, 0), reassign);
        } else {
            assert_eq!(sent(&mut game, 1), reassign);
            assert_eq!(sent(&mut game, 0), reassign);
        }
        frame::process_unit_update_flags(&mut game);
        frame::link_unit(&mut game, 1);
        frame::update_clients(&mut game).unwrap();
        assert!(sent(&mut game, 0).is_empty());
        assert!(sent(&mut game, 2).is_empty());
    }
}

#[test]
fn second_player_join_sends_mutual_records_scores_and_parties() {
    let mut first = client(1, b"A");
    first.connection_state = STATE_IN_GAME;
    first.score = 3;
    let mut second = client(2, b"B");
    second.connection_state = STATE_JOINING;
    second.pet_list = vec![vec![0x81, 0xEE]];
    let mut game = Game {
        frame: 0,
        clients: vec![first, second],
        ..Game::default()
    };
    frame::update_clients(&mut game).unwrap();
    let rec = |guid: u32, name: &[u8]| {
        writers::player_join(&PlayerJoin {
            guid,
            class: 1,
            name,
            level: 99,
            party_id: 0xFFFF,
            ..PlayerJoin::default()
        })
    };
    let event = writers::system_message(&EventMessage::player_joined(b"B", b"acct")).unwrap();
    // Party setup visits GUID 1 before 2 by bucket (GUID & 0x7F). Player 2 receives 1's party
    // ID, both receive 0x8B and 2 receives 1's flags for 2. The self visit sends 2 its own
    // party ID and its flags for 1, skipping 0x8B.
    let mut to_first = rec(2, b"B");
    to_first.extend_from_slice(&[0x81, 0xEE]);
    to_first.extend(hex("8b0200000000"));
    to_first.extend_from_slice(&event);
    assert_eq!(game.clients[0].queue.chain(), vec![to_first.clone()]);
    let mut to_second = hex("04");
    to_second.extend(frame::item_requirements_met(0, 2, 0));
    to_second.extend(rec(1, b"A"));
    to_second.extend(rec(2, b"B"));
    to_second.extend_from_slice(&[0x81, 0xEE]);
    to_second.extend(hex("6501000000030065020000000000"));
    to_second.extend(hex("8d01000000ffff"));
    to_second.extend(hex("8b0100000000"));
    to_second.extend(hex("8c01000000020000000000"));
    to_second.extend(hex("8d02000000ffff"));
    to_second.extend(hex("8c02000000010000000000"));
    to_second.extend(event);
    assert_eq!(game.clients[1].queue.chain(), vec![to_second]);
    frame::broadcast_player_leave(&mut game, 0);
    assert!(game.clients[1].queue.chain()[0].ends_with(&hex("5c01000000")));
    // The leaving client is off the list before the broadcast: no 0x5C of its own.
    assert_eq!(game.clients[0].queue.chain(), vec![to_first]);
}

/// Join and score broadcasts visit the newest client first. With appended clients, the third
/// entrant receives player 2's 0x5B before player 1's and scores in order 3, 2, 1.
#[test]
fn a_third_player_gets_the_records_and_scores_newest_first() {
    let mut first = client(1, b"A");
    first.connection_state = STATE_IN_GAME;
    let mut second = client(2, b"B");
    second.connection_state = STATE_IN_GAME;
    let mut third = client(3, b"C");
    third.connection_state = STATE_JOINING;
    let mut game = Game { frame: 0, clients: vec![first, second, third], appended_clients: true, ..Game::default() };
    assert_eq!(frame::client_list_order(&game), vec![2, 1, 0]);
    frame::update_clients(&mut game).unwrap();
    let rec = |guid: u32, name: &[u8]| {
        writers::player_join(&PlayerJoin { guid, class: 1, name, level: 99, party_id: 0xFFFF, ..PlayerJoin::default() })
    };
    let mut records = rec(2, b"B");
    records.extend(rec(1, b"A"));
    records.extend(rec(3, b"C"));
    records.extend(hex("650300000000006502000000000065010000000000"));
    let to_third = game.clients[2].queue.chain().concat();
    assert!(to_third.windows(records.len()).any(|window| window == records.as_slice()), "{to_third:02x?}");
}

#[test]
fn owner_changed_stats_send_each_final_value_once_in_stat_order() {
    let mut owner = client(1, b"A");
    owner.connection_state = STATE_IN_GAME;
    // Spend one point on dexterity and then the last point on strength before dispatch.
    owner.changed_stats.extend([(2, 21), (4, 1)]);
    owner.changed_stats.extend([(0, 31), (4, 0)]);
    let mut game = Game { clients: vec![owner], ..Game::default() };

    frame::update_single_client(&mut game, 0).unwrap();
    assert_eq!(sent(&mut game, 0), hex("1d001f1d02151d0400"));
    frame::update_single_client(&mut game, 0).unwrap();
    assert!(sent(&mut game, 0).is_empty());
}

#[test]
fn changed_stats_halt_on_a_wide_stat_id() {
    let mut bad = client(1, b"A");
    bad.connection_state = STATE_IN_GAME;
    bad.changed_stats = vec![(0x100, 1)];
    let mut game = Game {
        frame: 0,
        clients: vec![bad],
        ..Game::default()
    };
    assert!(frame::update_clients(&mut game).is_err());
}

// ---- frame producers: timers, update list, 0xAB filter, hover text, arena, NPC prompt ----

use super::frame::{ArenaTxt, Combatant, PlayerListEntry, PlayerTimer, Timer, relation};
use super::host::{FrameHost, FrameReport, HostClient, HostEvent};
use super::npc::{self, Npc, QuestEntry};
use super::overhead::{self, OverheadStatus};
use super::vitals::StagedHealth;

fn placed(guid: u32, name: &[u8]) -> Client {
    Client {
        connection_state: STATE_IN_GAME,
        room: Some(1),
        adjacent_rooms: vec![1],
        ..client(guid, name)
    }
}

fn sent(game: &mut Game, index: usize) -> Vec<u8> {
    let bytes = game.clients[index].queue.chain().concat();
    game.clients[index].queue = PacketQueue::new();
    bytes
}

fn entry(guid: u32, flags: u32) -> PlayerListEntry {
    PlayerListEntry {
        guid,
        relationship_flags: flags,
        ..PlayerListEntry::default()
    }
}

#[test]
fn bit_21_refresh_is_sent_once_after_the_unit_was_linked() {
    // Bit 21 requests 0x48 on each update. Only linked units clear the bit during cleanup (mask
    // 0x211800), so a unit without a room keeps requesting it.
    let mut linked = placed(1, b"A");
    linked.refresh_inventory = true;
    let mut roomless = client(2, b"B");
    roomless.connection_state = STATE_IN_GAME;
    roomless.refresh_inventory = true;
    let mut game = Game {
        clients: vec![linked, roomless],
        ..Game::default()
    };
    for _ in 0..3 {
        frame::server_game_loop(&mut game, 0).unwrap();
    }
    let refresh = |guid| hex(&format!("480000{guid:02x}00000000000000"));
    assert_eq!(sent(&mut game, 0), refresh(1));
    assert_eq!(sent(&mut game, 1), [refresh(2), refresh(2), refresh(2)].concat());
    assert!(!game.clients[0].refresh_inventory);
    assert!(game.clients[1].refresh_inventory);
}

#[test]
fn placement_arms_regeneration_for_the_next_frame() {
    // Placement arms regeneration for the next frame. Event 3 re-arms before running. Deadlines
    // at or before the current frame move to the next frame.
    let mut player = client(1, b"A");
    player.unit.as_mut().unwrap().hpregen = 0x100;
    let mut game = Game {
        frame: 7,
        clients: vec![player],
        ..Game::default()
    };
    frame::place_player(&mut game, 0, 1, vec![1]);
    let regen = |frame| Timer {
        frame,
        client: 0,
        kind: PlayerTimer::Regen,
    };
    assert_eq!(game.timers, vec![regen(8)]);
    let hp0 = game.clients[0].unit.as_ref().unwrap().hitpoints;
    frame::dispatch_player_timers(&mut game);
    assert_eq!(game.clients[0].unit.as_ref().unwrap().hitpoints, hp0, "frame 7: not due");
    game.frame = 8;
    frame::dispatch_player_timers(&mut game);
    assert_eq!(
        game.clients[0].unit.as_ref().unwrap().hitpoints,
        hp0 + 0x100
    );
    assert_eq!(game.timers, vec![regen(9)]);
    frame::set_event(&mut game, 0, PlayerTimer::Hover, 3);
    assert_eq!(
        game.timers[1],
        Timer {
            frame: 9,
            client: 0,
            kind: PlayerTimer::Hover
        }
    );
}

#[test]
fn staged_health_goes_only_to_recipients_that_may_attack_the_unit() {
    // A pending life and hit class update blocks 0xAB. Otherwise only controlled recipients
    // with hostile flag 8 for the unit receive it. The unit never receives its own update.
    let make = |upgrade: bool| {
        let mut owner = placed(1, b"A");
        owner.staged_health = vec![StagedHealth { hp_pct128: 0x55 }];
        owner.upgrade_life_and_hit_class = upgrade;
        let mut hostile = placed(2, b"B");
        hostile.player_list = vec![entry(1, relation::HOSTILE)];
        let mut friendly = placed(3, b"C");
        friendly.player_list = vec![entry(1, relation::HOSTILE ^ 0xFF)];
        let mut game = Game {
            clients: vec![owner, hostile, friendly],
            ..Game::default()
        };
        frame::link_unit(&mut game, 0);
        frame::update_clients(&mut game).unwrap();
        game
    };
    let mut game = make(false);
    assert_eq!(sent(&mut game, 0), Vec::<u8>::new());
    assert_eq!(sent(&mut game, 1), hex("ab000100000055"));
    assert_eq!(sent(&mut game, 2), Vec::<u8>::new());
    let mut game = make(true);
    assert_eq!(sent(&mut game, 1), Vec::<u8>::new());
    frame::process_unit_update_flags(&mut game);
    assert!(game.clients[0].staged_health.is_empty());
    assert!(!game.clients[0].upgrade_life_and_hit_class);
}

#[test]
fn overhead_text_reaches_the_room_and_expires_with_a_clear() {
    let mut game = Game {
        frame: 10,
        clients: vec![placed(1, b"A"), placed(2, b"B"), placed(3, b"C")],
        ..Game::default()
    };
    // Client 2 blocks client 0 via flag 2 in the text owner's list.
    game.clients[0].player_list = vec![entry(3, relation::HOVER_BLOCK_OWNER)];
    // [14][unk][lang 7]["hi\0"][""\0][count 0]
    let packet = hex("1400076869000000");
    assert_eq!(overhead::overhead_message(&mut game, 0, &packet), OverheadStatus::Ok);
    // Two bytes expire at 10 + 2 * 8 + 0x7D = 151. Schedule event 6 at max(11, 151).
    assert_eq!(game.clients[0].hover.as_ref().unwrap().expire_frame, 151);
    assert_eq!(
        game.timers,
        vec![Timer {
            frame: 151,
            client: 0,
            kind: PlayerTimer::Hover
        }]
    );
    frame::update_clients(&mut game).unwrap();
    frame::process_unit_update_flags(&mut game);
    let text = hex("2605070001000000000000686900");
    assert_eq!(sent(&mut game, 0), text);
    assert_eq!(sent(&mut game, 1), text);
    assert_eq!(sent(&mut game, 2), Vec::<u8>::new(), "owner-side flag 2");
    // No resend while the text stands (frame 150).
    game.frame = 149;
    frame::server_game_loop(&mut game, 0).unwrap();
    assert_eq!(sent(&mut game, 1), Vec::<u8>::new());
    assert!(game.clients[0].hover.is_some());
    // At frame 151 expiry links the unit for a text update, sending 0x76 to everyone.
    frame::server_game_loop(&mut game, 0).unwrap();
    assert!(game.clients[0].hover.is_none());
    for index in 0..3 {
        assert_eq!(sent(&mut game, index), hex("760001000000"), "client {index}");
    }
}

#[test]
fn a_replaced_overhead_text_rearms_the_old_event() {
    // An early event reschedules itself for the current text's expiry frame.
    let mut game = Game {
        frame: 10,
        clients: vec![placed(1, b"A")],
        ..Game::default()
    };
    overhead::overhead_message(&mut game, 0, &hex("1400006869000000"));
    game.frame = 20;
    // "hello": expire 20 + 5 * 8 + 0x7D = 185.
    overhead::overhead_message(&mut game, 0, &hex("14000068656c6c6f000000"));
    game.frame = 151;
    frame::dispatch_player_timers(&mut game);
    assert_eq!(game.clients[0].hover.as_ref().unwrap().message, b"hello");
    assert_eq!(
        game.timers
            .iter()
            .filter(|timer| timer.kind == PlayerTimer::Hover)
            .map(|timer| timer.frame)
            .collect::<Vec<_>>(),
        vec![185, 185]
    );
}

#[test]
fn overhead_command_checks_size_length_and_0xff() {
    // Accept sizes 4..=0x113 and empty text. Reject text of 0x100 bytes or more and drop
    // messages containing 0xFF.
    let mut game = Game {
        frame: 1,
        clients: vec![placed(1, b"A")],
        ..Game::default()
    };
    assert_eq!(
        overhead::overhead_message(&mut game, 0, &[0x14, 0, 0]),
        OverheadStatus::BadParams
    );
    assert_eq!(
        overhead::overhead_message(&mut game, 0, &vec![0x14; 0x114]),
        OverheadStatus::BadParams
    );
    assert_eq!(
        overhead::overhead_message(&mut game, 0, &hex("14000000000000")),
        OverheadStatus::Ok
    );
    let mut long = vec![0x14, 0, 0];
    long.extend([b'a'; 0x100]);
    long.extend([0, 0, 0]);
    assert_eq!(
        overhead::overhead_message(&mut game, 0, &long),
        OverheadStatus::BadData
    );
    assert_eq!(
        overhead::overhead_message(&mut game, 0, &hex("140000ff69000000")),
        OverheadStatus::Ok
    );
    assert!(game.clients[0].hover.is_none());
    assert!(game.timers.is_empty());
    assert!(!game.clients[0].has_text_message);
    // Only the duration is clamped. A 0xFF-byte message lasts 0xFE * 8 + 0x7D frames.
    let mut longest = vec![0x14, 0, 0];
    longest.extend([b'a'; 0xFF]);
    longest.extend([0, 0, 0]);
    assert_eq!(overhead::overhead_message(&mut game, 0, &longest), OverheadStatus::Ok);
    let hover = game.clients[0].hover.as_ref().unwrap();
    assert_eq!(hover.message.len(), 0xFF);
    assert_eq!(hover.expire_frame, 1 + 0xFE * 8 + 0x7D);
}

#[test]
fn arena_kill_handler_adjusts_scores_with_truncating_percentages() {
    // Score the kill using the arena rules below.
    let arena = ArenaTxt {
        suicide: -3,
        player_kill: 4,
        player_kill_percent: 25,
        monster_kill: 1,
        player_death: -2,
        player_death_percent: -10,
        monster_death: -6,
    };
    let mut a = placed(1, b"A");
    a.score = 10;
    let mut b = placed(2, b"B");
    b.score = 7;
    b.dead = true;
    let mut game = Game {
        clients: vec![a, b],
        arena,
        ..Game::default()
    };
    // A = 10 + 4 = 14, + 25 * 7 / 100 = 1 -> 15; B = 7 - 2 = 5, + (-10 * 15) / 100 = -1 -> 4.
    frame::arena_kill_handler(&mut game, Combatant::Player(0), Combatant::Player(1));
    assert_eq!((game.clients[0].score, game.clients[1].score), (15, 4));
    assert!(game.scores_dirty);
    assert_eq!(game.update_list, vec![1, 0]);
    // Both get their changed scores. Dead player B also gets A's changed score.
    frame::update_clients(&mut game).unwrap();
    frame::process_unit_update_flags(&mut game);
    assert_eq!(sent(&mut game, 0), hex("65010000000f00"));
    assert_eq!(sent(&mut game, 1), hex(concat!("65020000000400", "65010000000f00")));
    // Not dirty any more: nothing on the next frame.
    frame::update_clients(&mut game).unwrap();
    assert_eq!(sent(&mut game, 0), Vec::<u8>::new());
    assert_eq!(sent(&mut game, 1), Vec::<u8>::new());
    frame::process_unit_update_flags(&mut game);
    // Suicide leaves A at 15 - 3 = 12. B loses 6 to a monster and gains 1 for killing one,
    // leaving 4 - 6 + 1 = -1 sent as an unsigned 16-bit value.
    frame::arena_kill_handler(&mut game, Combatant::Player(0), Combatant::Player(0));
    frame::arena_kill_handler(&mut game, Combatant::Monster, Combatant::Player(1));
    frame::arena_kill_handler(&mut game, Combatant::Player(1), Combatant::Monster);
    frame::arena_kill_handler(&mut game, Combatant::Monster, Combatant::Monster);
    assert_eq!((game.clients[0].score, game.clients[1].score), (12, -1));
    frame::update_clients(&mut game).unwrap();
    assert_eq!(sent(&mut game, 0), hex("65010000000c00"));
    assert_eq!(
        sent(&mut game, 1),
        hex(concat!("6502000000ffff", "65010000000c00"))
    );
}

#[test]
fn arena_records_read_from_the_compiled_table() {
    let mut bytes = 2i32.to_le_bytes().to_vec();
    for value in [-1, 2, 10, 1, -1, 5, -1, 0, 0, 0, 0, 0, 0, 7] {
        bytes.extend(i32::to_le_bytes(value));
    }
    assert_eq!(
        ArenaTxt::from_bin(&bytes, 0),
        Some(ArenaTxt {
            suicide: -1,
            player_kill: 2,
            player_kill_percent: 10,
            monster_kill: 1,
            player_death: -1,
            player_death_percent: 5,
            monster_death: -1,
        })
    );
    assert_eq!(ArenaTxt::from_bin(&bytes, 1).unwrap().monster_death, 7);
    assert_eq!(ArenaTxt::from_bin(&bytes, 2), None);
    assert_eq!(ArenaTxt::from_bin(&bytes[..bytes.len() - 1], 0), None);
}

#[test]
#[ignore = "requires a local Legacy Diablo II 1.14d install via D2_SERVER_TEST_DATA"]
fn installed_arena_record_zero_matches_the_text_table() {
    let root = std::path::PathBuf::from(
        std::env::var_os("D2_SERVER_TEST_DATA")
            .expect("set D2_SERVER_TEST_DATA to the install directory"),
    );
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
    let bin = archives
        .read(r"data\global\excel\arena.bin")
        .unwrap()
        .expect("installed arena.bin");
    let record = ArenaTxt::from_bin(&bin.bytes, 0).expect("arena.bin record 0");
    if let Some(source) = archives.read(r"data\global\excel\arena.txt").unwrap() {
        let text = d2_tables::table::Table::parse("arena.txt", &source.bytes);
        let row = text.records()[0];
        let field = |name: &str| text.get(row, name).trim().parse::<i32>().unwrap_or(0);
        assert_eq!(
            record,
            ArenaTxt {
                suicide: field("Suicide"),
                player_kill: field("PlayerKill"),
                player_kill_percent: field("PlayerKillPercent"),
                monster_kill: field("MonsterKill"),
                player_death: field("PlayerDeath"),
                player_death_percent: field("PlayerDeathPercent"),
                monster_death: field("MonsterDeath"),
            }
        );
    }
}

#[test]
fn npc_prompt_needs_the_interact_flag_and_an_accepting_quest_of_the_act() {
    // Check the interaction flag before requiring a selected quest set. The first accepting
    // quest in the player's act sends 0x8A.
    let mut game = Game {
        clients: vec![placed(1, b"A")],
        ..Game::default()
    };
    let npc = Npc {
        guid: 0x2a,
        class_id: 146,
        interact: Some(true),
    };
    let accept = |_: &Npc| true;
    let reject = |_: &Npc| false;
    let quests = [
        QuestEntry {
            act: 1,
            active: &accept,
        },
        QuestEntry {
            act: 0,
            active: &reject,
        },
        QuestEntry {
            act: 0,
            active: &accept,
        },
    ];
    assert_eq!(
        npc::quest_npc_wants_interact(&mut game, 0, 0, &npc, true, &quests),
        Ok(true)
    );
    assert_eq!(sent(&mut game, 0), hex("8a012a000000"));
    assert_eq!(
        npc::quest_npc_wants_interact(&mut game, 0, 2, &npc, true, &quests),
        Ok(false)
    );
    for interact in [None, Some(false)] {
        let plain = Npc { interact, ..npc };
        assert_eq!(
            npc::quest_npc_wants_interact(&mut game, 0, 0, &plain, false, &quests),
            Ok(false)
        );
    }
    assert!(npc::quest_npc_wants_interact(&mut game, 0, 0, &npc, false, &quests).is_err());
    assert_eq!(sent(&mut game, 0), Vec::<u8>::new());
}

#[test]
fn frame_host_fixture_and_report_text_round_trip() {
    let mut first = placed(1, b"A");
    first.pet_list = vec![hex("81ee")];
    first.changed_stats = vec![(0, 0x9c), (0xf, 0x2625a0)];
    first.corpses = vec![0x20, u32::MAX];
    first.score = -4;
    first.refresh_inventory = true;
    let fixture = FrameHost {
        clients: vec![
            HostClient {
                client: first,
                prime: Some(PlayerVitals {
                    path_sp1: None,
                    ..sorceress()
                }),
                join_frame: 0,
                room: 1,
                adjacent_rooms: vec![1, 2],
            },
            HostClient {
                client: placed(2, b"B"),
                prime: None,
                join_frame: 3,
                room: 2,
                adjacent_rooms: vec![2],
            },
        ],
        frames: 40,
        huffman: true,
        player_pos: true,
        arena: ArenaTxt {
            suicide: -1,
            player_kill: 2,
            player_kill_percent: 3,
            monster_kill: 4,
            player_death: -5,
            player_death_percent: -6,
            monster_death: -7,
        },
        events: vec![
            (5, HostEvent::Overhead { client: 1 }),
            (
                6,
                HostEvent::Kill {
                    killer: Combatant::Player(0),
                    victim: Combatant::Monster,
                },
            ),
            (7, HostEvent::Dead { client: 1, dead: true }),
            (
                8,
                HostEvent::Relation {
                    client: 0,
                    other: 1,
                    flags: 12,
                },
            ),
        ],
    };
    let text = fixture.to_text();
    let parsed = FrameHost::parse(&text).unwrap();
    assert_eq!(parsed.to_text(), text);
    assert_eq!(parsed.events, fixture.events);
    assert_eq!(parsed.clients[0].client.corpses, vec![0x20, u32::MAX]);
    assert!(FrameHost::parse("client\nguid 1\n").is_err());
    let report = FrameReport {
        frames: 3,
        flushes: vec![(
            1,
            flush::FlushOutcome {
                sent: 2,
                status_updates: true,
                ..flush::FlushOutcome::default()
            },
        )],
        vitals_evaluations: vec![(0, 20), (1, 23)],
        scores: vec![5, -1],
        final_hitpoints: vec![0x45600, 0],
    };
    assert_eq!(FrameReport::parse(&report.to_text()).unwrap(), report);
}

/// Walking to a unit sends 0x10 to clients in the target room's client list. Others get 0x0F
/// with the path's SP1.
#[test]
fn walk_to_unit_sends_0x10_near_the_target_and_0x0f_elsewhere() {
    let mut walker = client(1, b"A");
    walker.connection_state = STATE_IN_GAME;
    let to_unit = hex("1000010000000400200000000a000b00");
    let to_point = hex("0f0001000000170a000b0000000000");
    walker.mode_message = Some(frame::ModeMessage { owner: None, others: Some(to_unit.clone()) });
    walker.mode_near_target = Some((7, to_point.clone()));
    let mut near = client(2, b"B");
    near.connection_state = STATE_IN_GAME;
    near.adjacent_rooms = vec![6, 7];
    let mut far = client(3, b"C");
    far.connection_state = STATE_IN_GAME;
    far.adjacent_rooms = vec![5, 6];
    let mut game = Game { frame: 0, clients: vec![walker, near, far], ..Game::default() };
    frame::packet_update_for_client(&mut game, 0, 0);
    frame::packet_update_for_client(&mut game, 0, 1);
    frame::packet_update_for_client(&mut game, 0, 2);
    assert!(game.clients[0].queue.chain().is_empty());
    assert_eq!(game.clients[1].queue.chain(), vec![to_unit]);
    assert_eq!(game.clients[2].queue.chain(), vec![to_point]);
}
