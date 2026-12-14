//! Check the survivor's view of a departure. Voluntary leave (0x69) removes the player (0x5C),
//! cleans up party and trade state, then announces type 3 with character and account names. A
//! 45-second timeout announces type 0 before cleanup. Only clients in state 4 receive these events.

use super::*;

const ACCOUNTS: [&[u8]; 2] = [b"AcctOne", b"AcctTwo"];

/// Event 0x5A contains the type, color 4, zero argument and padding, then 16-byte character and
/// account names.
fn leave_event(message_type: u8, seat: usize) -> Vec<u8> {
    let mut event = vec![0; 40];
    event[..3].copy_from_slice(&[0x5a, message_type, 4]);
    let name = NAMES[seat].as_bytes();
    event[8..8 + name.len()].copy_from_slice(name);
    event[24..24 + ACCOUNTS[seat].len()].copy_from_slice(ACCOUNTS[seat]);
    event
}

fn configure(app: &mut PairedCharacterAdmission) {
    app.configure_event_accounts(ACCOUNTS).unwrap();
}

/// Step until the host reports the entrant's departure. The survivor's output of the
/// cleanup may follow in a later pass, so the reads after it step the clock as well.
fn await_departure(host: &Harness<'_>) {
    let departed = (0..64)
        .find_map(|_| {
            host.step();
            host.departures.try_recv().ok()
        })
        .expect("the entrant departs");
    assert_eq!(departed.identity, SECONDARY_CHARACTER);
    host.step();
}

/// The survivor keeps answering after the departure.
fn expect_survivor_plays_on(host: &Harness<'_>, first: &mut Inbound<TcpStream>) {
    assert_eq!(host.ping(first), Vec::<Vec<u8>>::new());
}

#[test]
fn prepared_pair_survivor_departure_order_over_tcp() {
    let data = authored_partition_archives([4, 1]);
    let paths = write_saves(data.path());
    // The type-2 join event includes the account name.
    EVENT_ACCOUNTS.set(Some(ACCOUNTS));

    // An accepted 0x69 while both are in one party and in view of each other.
    with_configured_host(data.path(), &paths, configure, |host| {
        let [mut first, mut second] = join_pair(host);
        form_party(host, &mut first, &mut second);
        send(&mut second, ClientMessage::EndGame(c2s::EndGame {}));
        await_departure(host);
        assert_eq!(
            host.next(&mut first),
            ServerMessage::PlayerLeft(s2c::PlayerLeft { unit_id: 2 }).encode()
        );
        host.expect_messages(&mut first, &party_reset());
        host.expect_frames(&mut first, &[remove_player(1), leave_event(3, 1)]);
        expect_survivor_plays_on(host, &mut first);
    });

    // The idle timeout: the entrant stays silent for more than 45000 ms while the survivor
    // keeps sending. The `TickGate` runs at most two catch-up frames for each clock jump.
    with_configured_host(data.path(), &paths, configure, |host| {
        let [mut first, second] = join_pair(host);
        host.elapsed.fetch_add(30_000, Ordering::AcqRel);
        host.step();
        expect_survivor_plays_on(host, &mut first);
        host.elapsed.fetch_add(16_000, Ordering::AcqRel);
        await_departure(host);
        host.expect_frames(&mut first, &[leave_event(0, 1)]);
        assert_eq!(
            host.next(&mut first),
            ServerMessage::PlayerLeft(s2c::PlayerLeft { unit_id: 2 }).encode()
        );
        host.expect_frames(&mut first, &[remove_player(1)]);
        expect_survivor_plays_on(host, &mut first);
        drop(second);
    });
}

/// Even if the final save fails, send 0x5C and the type-3 event and let the survivor continue.
#[test]
fn prepared_pair_leave_with_a_failed_save_still_sends_the_leave_event() {
    let data = authored_partition_archives([4, 1]);
    let paths = write_saves(data.path());
    EVENT_ACCOUNTS.set(Some(ACCOUNTS));

    with_configured_host(data.path(), &paths, configure, |host| {
        let [mut first, mut second] = join_pair(host);
        // Without its lock file the entrant's in-place save refuses to publish.
        fs::remove_file(paths[1].with_added_extension("lock")).unwrap();
        send(&mut second, ClientMessage::EndGame(c2s::EndGame {}));
        await_departure(host);
        assert_eq!(
            host.next(&mut first),
            ServerMessage::PlayerLeft(s2c::PlayerLeft { unit_id: 2 }).encode()
        );
        host.expect_frames(&mut first, &[remove_player(1), leave_event(3, 1)]);
        expect_survivor_plays_on(host, &mut first);
    });
}
