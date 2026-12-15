use super::*;

struct Client {
    idle: IdleWatchdog,
    deferred: VecDeque<Input>,
    pongs: usize,
    commands: Vec<Vec<u8>>,
    undecoded: Vec<u8>,
    stash: Option<d2_gs::stash::Request>,
}

impl Client {
    fn new(hardcore: bool) -> Self {
        let mut idle = IdleWatchdog::new(0, hardcore);
        idle.refresh(0);
        Self {
            idle,
            deferred: VecDeque::new(),
            pongs: 0,
            commands: Vec::new(),
            undecoded: Vec::new(),
            stash: None,
        }
    }

    fn frame(
        &mut self,
        policy: InputBatch,
        arrivals: impl IntoIterator<Item = Input>,
    ) -> Option<Departure> {
        let mut arrivals = arrivals.into_iter();
        let mut difficulty_scaling = None;
        let mut mod_messages = Vec::new();
        drain_active_inputs(
            policy,
            &mut self.deferred,
            &mut self.idle,
            Some(&mut self.pongs),
            || arrivals.next().unwrap_or(Input::Pending),
            &mut self.undecoded,
            &mut self.stash,
            &mut difficulty_scaling,
            &mut mod_messages,
            |packet| self.commands.push(packet.frame),
        )
    }
}

fn packet(received_at: u64, message: ClientMessage) -> Input {
    Input::Packet(peer::Packet {
        frame: message.encode(),
        message,
        received_at,
        load_complete_written: true,
    })
}

fn ping(at: u64) -> Input {
    packet(at, ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 }))
}

#[test]
fn delayed_receipt_keeps_only_the_responsive_seller_alive() {
    for (hardcore, limit) in [(false, 45_000), (true, 10_000)] {
        let mut seller = Client::new(hardcore);
        let mut other = Client::new(hardcore);
        // Ten authenticated samples. The next actual Ping arms the short Hardcore limit.
        seller.idle.observe_pings(0, 10);
        other.idle.observe_pings(0, 10);
        let sale = ClientMessage::NpcSell(c2s::NpcSell {
            npc_id: 10,
            item_id: 1,
            item_mode: 0,
            zero_0b: 0,
            cost: 0,
        });
        let bind = intrinsic_hotkey_bind(1);
        let waiting = [
            packet(1, bind.clone()),
            Input::Stamp(2, 0x14),
            packet(3, sale.clone()),
            ping(4_000),
            ping(5_000),
        ];
        assert!(seller.frame(InputBatch::Deferred, waiting).is_none());
        assert_eq!(std::mem::take(&mut seller.pongs), 2);
        assert!(other.frame(InputBatch::Normal, [ping(1), packet(2, bind.clone())]).is_none());
        assert_eq!(other.commands, [bind.encode()]);
        assert_eq!(other.pongs, 1);

        for now in (10_000..=90_000).step_by(5_000) {
            assert!(seller.frame(InputBatch::Deferred, [ping(now)]).is_none());
            assert!(seller.idle.termination(now).is_none());
            assert_eq!(std::mem::take(&mut seller.pongs), 1);
            assert!(seller.commands.is_empty() && seller.undecoded.is_empty());
            if now == limit {
                assert!(other.idle.termination(2 + limit).is_none());
                assert!(matches!(other.idle.termination(3 + limit), Some(SessionEnd::TimedOut)));
            }
        }
        // The receipt releases commands only through the next sale. Its own receipt
        // still has to arrive before the following leave can take effect.
        let leave = packet(90_000, ClientMessage::EndGame(c2s::EndGame {}));
        assert!(seller.frame(InputBatch::Deferred, [leave]).is_none());
        assert!(seller.frame(InputBatch::ThroughSale, []).is_none());
        assert_eq!(seller.commands, [bind.encode(), sale.encode()]);
        assert_eq!(seller.undecoded, [0x14]);
        assert_eq!(seller.pongs, 0);
        assert!(seller.frame(InputBatch::Deferred, [Input::Closed]).is_none());
        assert!(seller.idle.termination(90_000 + limit).is_none());
        assert!(matches!(
            seller.frame(InputBatch::ThroughSale, [Input::Closed]),
            Some(Departure::Leave)
        ));
    }
}

#[test]
fn stale_pings_count_once_and_empty_frames_never_refresh_activity() {
    for (hardcore, samples, limit) in [(false, 11, 45_000), (true, 10, 45_000), (true, 11, 10_000)] {
        let mut seller = Client::new(hardcore);
        let queued = (1..=samples).map(ping);
        assert!(seller.frame(InputBatch::Deferred, queued).is_none());
        assert!(seller.frame(InputBatch::Deferred, []).is_none());
        assert_eq!(seller.pongs as u64, samples);
        assert!(seller.idle.termination(samples + limit).is_none());
        assert!(matches!(
            seller.idle.termination(samples + limit + 1),
            Some(SessionEnd::TimedOut)
        ));
    }
}

#[test]
fn disconnect_stays_in_order_and_does_not_refresh_the_seller() {
    let mut seller = Client::new(false);
    let request = ClientMessage::RequestDisconnect(c2s::RequestDisconnect {});
    let queued = [packet(1, intrinsic_hotkey_bind(1)), ping(2), packet(3, request)];
    assert!(seller.frame(InputBatch::Deferred, queued).is_none());
    assert!(!seller.idle.disconnect_requested());
    assert!(seller.frame(InputBatch::ThroughSale, []).is_none());
    assert_eq!(seller.commands, [intrinsic_hotkey_bind(1).encode()]);
    assert!(seller.idle.termination(2).is_none());
    assert!(matches!(seller.idle.termination(3), Some(SessionEnd::DisconnectRequested)));
}

#[test]
fn commands_and_pongs_remain_bounded_while_waiting() {
    let mut seller = Client::new(false);
    let full = (0..FRAME_INPUTS).map(|_| packet(1, intrinsic_hotkey_bind(1)));
    assert!(seller.frame(InputBatch::Deferred, full).is_none());
    assert!(seller.frame(InputBatch::Deferred, [ping(2)]).is_none());
    assert_eq!(seller.pongs, 1);
    assert!(matches!(
        seller.frame(InputBatch::Deferred, [packet(3, intrinsic_hotkey_bind(2))]),
        Some(Departure::Rejected)
    ));
    assert_eq!(seller.deferred.len(), FRAME_INPUTS);
    assert!(seller.commands.is_empty());

    let mut seller = Client::new(false);
    seller.pongs = MAX_REPLIES_PER_PEER;
    assert!(matches!(seller.frame(InputBatch::Deferred, [ping(1)]), Some(Departure::Rejected)));
    assert_eq!(seller.pongs, MAX_REPLIES_PER_PEER);
}

#[test]
fn shared_stash_requests_end_the_frame_in_fifo_order() {
    use d2_gs::stash::{Action, Request};
    let mut client = Client::new(false);
    let request = |nonce| Request { generation: 1, nonce, action: Action::DepositAll };
    let first = intrinsic_hotkey_bind(1);
    let second = intrinsic_hotkey_bind(2);
    let arrivals = [
        packet(1, first.clone()),
        Input::Stash(2, request(1)),
        packet(3, second.clone()),
        Input::Stash(4, request(2)),
        packet(5, ClientMessage::EndGame(c2s::EndGame {})),
    ];
    assert!(client.frame(InputBatch::Deferred, arrivals).is_none());
    assert!(client.stash.is_none() && client.commands.is_empty());
    assert!(client.frame(InputBatch::Normal, []).is_none());
    assert_eq!(client.stash.take(), Some(request(1)));
    assert_eq!(client.commands, [first.encode()]);
    assert!(client.frame(InputBatch::Normal, []).is_none());
    assert_eq!(client.stash.take(), Some(request(2)));
    assert_eq!(client.commands, [first.encode(), second.encode()]);
    assert!(matches!(client.frame(InputBatch::Normal, []), Some(Departure::Leave)));
}
