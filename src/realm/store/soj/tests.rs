use std::{
    io::BufReader,
    net::{SocketAddr, TcpListener},
    sync::Barrier,
    thread,
    time::{SystemTime, UNIX_EPOCH},
};

use super::super::{
    BulkReply, CharacterReply, CharacterSaveRequest, Connection, SAVE_CHARACTER, SaveOutcome,
    SojCursor, SojSale, SojScope, Store, TIMEOUT, decimal, read_bulk, read_character, read_count,
    read_line, read_ok, read_save_outcome,
    test_store::{SAVE_CHARACTER_SCRIPT, SAVE_WITH_SOJ_SCRIPT, SUBMIT_SOJ_SCRIPT, TestStore},
};
use super::{PAGE, SAVE_WITH_SOJ, SUBMIT, read_cursor, read_page};

const SCOPE: SojScope = SojScope {
    expansion: true,
    ladder: false,
    hardcore: false,
};

fn cursor(sold: u32, epoch: u32) -> SojCursor {
    SojCursor { sold, epoch }
}

fn sale(id: u128, weight: u32, threshold: u32) -> SojSale {
    SojSale { id, weight, threshold }
}

#[test]
fn partitions_and_invalid_terms() {
    let mut store = Store::new(SocketAddr::from(([127, 0, 0, 1], 0)));
    for n in 0..8 {
        let scope = SojScope {
            expansion: n & 4 != 0,
            ladder: n & 2 != 0,
            hardcore: n & 1 != 0,
        };
        assert_eq!(store.soj_key(scope), format!("realmd:soj:{n}"));
    }
    for invalid in [sale(1, 0, 1), sale(1, 1, 0)] {
        let error = store.soj_submit(SCOPE, invalid).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    }
}

#[test]
fn sale_save_invalid_requests_fail_before_connecting() {
    let mut store = Store::new(SocketAddr::from(([127, 0, 0, 1], 0)));
    let valid = sale(1, 1, 1);
    for (revision, snapshot, attempt) in [
        (REV, AFTER, sale(1, 0, 1)),
        (REV, AFTER, sale(1, 1, 0)),
        (i64::MAX as u64, BEFORE, valid),
        (REV, &AFTER[..47], valid),
        (i64::MAX as u64, AFTER, valid),
    ] {
        let error = store
            .save_character_with_soj(b"acct", HERO, revision, BEFORE, snapshot, SCOPE, attempt)
            .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    }
}

#[test]
fn reject_incomplete_or_inconsistent_replies() {
    for mut bytes in [
        b"$3\r\n0:1\r\n".as_slice(),
        b"$12\r\n4294967296:1\r\n",
        b"$5\r\n1:2:3\r\n",
        b"$22\r\n",
    ] {
        assert!(read_cursor(&mut bytes).is_err());
    }
    for mut bytes in [
        b"*2\r\n".as_slice(),
        b"*3\r\n$1\r\n1\r\n$-1\r\n$1\r\n2\r\n",
        b"*3\r\n$1\r\n2\r\n$1\r\n2\r\n$1\r\n2\r\n",
        b"*3\r\n$1\r\n1\r\n$1\r\n0\r\n$1\r\n2\r\n",
        b"*3\r\n$1\r\n1\r\n$1\r\n1\r\n$1\r\n1\r\n",
    ] {
        assert!(read_page(&mut bytes, cursor(2, 1), cursor(4, 2), 4).is_err());
    }
}

#[test]
fn test_store_matches_exact_realm_scripts() {
    assert_eq!(SAVE_CHARACTER_SCRIPT, SAVE_CHARACTER);
    assert_eq!(SAVE_WITH_SOJ_SCRIPT.as_slice(), SAVE_WITH_SOJ.as_slice());
    assert_eq!(SUBMIT_SOJ_SCRIPT.as_slice(), SUBMIT.as_slice());
}

struct Fixture {
    store: TestStore,
    namespace: String,
}

impl Fixture {
    fn new() -> Self {
        let store = TestStore::start();
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let namespace = format!("realmd:soj:test:{}:{nonce}", std::process::id());
        Self { store, namespace }
    }

    fn address(&self) -> SocketAddr {
        self.store.address()
    }

    fn connect(&self) -> Store {
        let mut store = Store::new(self.address());
        store.soj_test_namespace = Some(self.namespace.clone());
        store
    }
}

#[test]
fn restart_retry_enrollment_and_weighted_cycles() {
    let fixture = Fixture::new();
    let mut first = fixture.connect();
    let start = first.soj_enroll(SCOPE).unwrap();
    assert_eq!(start, cursor(0, 0));
    let original = sale(u128::MAX, 2, 5);
    assert_eq!(first.soj_submit(SCOPE, original).unwrap(), cursor(1, 0));
    drop(first);

    // A replacement process sees the unfinished cycle, including its original target.
    let mut next = fixture.connect();
    assert_eq!(next.soj_submit(SCOPE, sale(2, 1, 1)).unwrap(), cursor(2, 0));
    assert_eq!(next.soj_submit(SCOPE, sale(3, 9, 3)).unwrap(), cursor(3, 3));
    let late = next.soj_enroll(SCOPE).unwrap();
    assert_eq!(late, cursor(3, 3));
    assert_eq!(next.soj_submit(SCOPE, original).unwrap(), cursor(1, 0));
    for conflict in [sale(u128::MAX, 1, 5), sale(u128::MAX, 2, 4)] {
        assert!(next.soj_submit(SCOPE, conflict).is_err());
    }
    assert!(next.soj_poll(SCOPE, late).unwrap().is_empty());
    assert_eq!(next.soj_submit(SCOPE, sale(4, 2, 7)).unwrap(), cursor(4, 4));
    assert_eq!(next.soj_poll(SCOPE, late).unwrap(), [cursor(4, 4)]);
    assert_eq!(
        next.soj_poll(SCOPE, start).unwrap(),
        [cursor(1, 0), cursor(2, 0), cursor(3, 3), cursor(4, 4)]
    );
    assert!(next.soj_poll(SCOPE, cursor(2, 1)).is_err());
    assert!(next.soj_poll(SCOPE, cursor(5, 4)).is_err());

    let classic = SojScope {
        expansion: false,
        ..SCOPE
    };
    assert_eq!(next.soj_enroll(classic).unwrap(), start);
    assert_eq!(next.soj_submit(classic, original).unwrap(), cursor(1, 0));
    assert_eq!(next.soj_enroll(SCOPE).unwrap(), cursor(4, 4));
}

#[test]
fn concurrent_retries_and_independent_paged_readers() {
    let fixture = Fixture::new();
    let mut fast = fixture.connect();
    let mut slow = fixture.connect();
    let start = fast.soj_enroll(SCOPE).unwrap();
    let waiting = slow.soj_enroll(SCOPE).unwrap();
    let barrier = Barrier::new(4);
    // Two pairs of writers race on the same IDs within each pair.
    let mut results = thread::scope(|scope| {
        let mut workers = Vec::new();
        for lane in [0_u32, 1, 0, 1] {
            let mut store = fixture.connect();
            let barrier = &barrier;
            workers.push(scope.spawn(move || {
                barrier.wait();
                (0..PAGE + 3)
                    .map(|n| {
                        let id = u128::from(2 * n + lane);
                        store.soj_submit(SCOPE, sale(id, 1, 3)).unwrap()
                    })
                    .collect::<Vec<_>>()
            }));
        }
        workers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert_eq!(results[0], results[2]);
    assert_eq!(results[1], results[3]);
    let mut receipts: Vec<_> = results.drain(..2).flatten().collect();
    receipts.sort_by_key(|receipt| receipt.sold);
    let expected: Vec<_> = (1..=2 * (PAGE + 3)).map(|n| cursor(n, n / 3)).collect();
    assert_eq!(receipts, expected);

    let first = fast.soj_poll(SCOPE, start).unwrap();
    assert_eq!(first, expected[..PAGE as usize]);
    assert_eq!(slow.soj_poll(SCOPE, waiting).unwrap(), first);
    let mut observed = first;
    while observed.len() < expected.len() {
        let page = fast.soj_poll(SCOPE, *observed.last().unwrap()).unwrap();
        assert!((1..=PAGE as usize).contains(&page.len()));
        observed.extend(page);
    }
    assert_eq!(observed, expected);
    let end = *observed.last().unwrap();
    assert!(fast.soj_poll(SCOPE, end).unwrap().is_empty());
}

#[test]
fn overflow_cannot_partially_commit() {
    let fixture = Fixture::new();
    let mut store = fixture.connect();
    let last = cursor(1, u32::MAX);
    assert_eq!(store.soj_submit(SCOPE, sale(1, u32::MAX, 1)).unwrap(), last);
    assert!(store.soj_submit(SCOPE, sale(2, 1, 1)).is_err());
    assert_eq!(store.soj_enroll(SCOPE).unwrap(), last);
    assert_eq!(
        store.soj_submit(SCOPE, sale(2, 1, 2)).unwrap(),
        cursor(2, u32::MAX)
    );
}

const HERO: &[u8] = b"Seller";
const BEFORE: &[u8] = &[0; 48];
const AFTER: &[u8] = &[0xff; 64];
const OTHER: &[u8] = &[1; 64];
const REV: u64 = 9_007_199_254_740_992;

struct Seller {
    fixture: Fixture,
    account: String,
    request: CharacterSaveRequest<'static>,
}

impl Seller {
    fn new() -> Self {
        let fixture = Fixture::new();
        let account = format!("Soj{}", fixture.namespace.rsplit(':').next().unwrap());
        Self::seed_on(fixture, account)
    }

    fn seed_account(fixture: &Fixture, account: &str) -> CharacterSaveRequest<'static> {
        let mut store = fixture.connect();
        let request = store
            .save_request(account.as_bytes(), HERO, REV, BEFORE, AFTER)
            .unwrap();
        store
            .command(
                &[
                    b"MSET",
                    &request.blob_key,
                    BEFORE,
                    &request.revision_key,
                    request.revision.as_bytes(),
                ],
                read_ok,
            )
            .unwrap();
        request
    }

    fn seed_on(fixture: Fixture, account: String) -> Self {
        let request = Self::seed_account(&fixture, &account);
        Self {
            fixture,
            account,
            request,
        }
    }

    fn check(&self, revision: u64, bytes: &[u8], indexed: bool) {
        let mut store = self.fixture.connect();
        let loaded = store
            .load_character(self.account.as_bytes(), HERO)
            .unwrap()
            .unwrap();
        assert_eq!(loaded.version, revision);
        assert_eq!(loaded.bytes, bytes);
        for (key, member) in [
            (self.request.character_index.as_slice(), HERO),
            (
                b"realmd:dirty".as_slice(),
                self.request.dirty_member.as_slice(),
            ),
        ] {
            let present = store
                .command(&[b"SISMEMBER", key, member], read_count)
                .unwrap();
            assert_eq!(present, u64::from(indexed));
        }
    }
}

impl Drop for Seller {
    fn drop(&mut self) {
        let mut store = self.fixture.connect();
        let _ = store.command(
            &[
                b"DEL",
                &self.request.blob_key,
                &self.request.revision_key,
                &self.request.character_index,
            ],
            read_count,
        );
        let _ = store.command(
            &[b"SREM", b"realmd:dirty", &self.request.dirty_member],
            read_count,
        );
    }
}

#[test]
fn native_store_bounds_both_images_and_leaves_oversized_replies_unread() {
    let address = SocketAddr::from(([127, 0, 0, 1], 0));
    for (mut store, limit) in [
        (Store::new(address), 0x4000),
        (
            Store::new_native(address),
            d2_gs::open_game::D2R_UPLOAD_LIMIT as usize,
        ),
    ] {
        let oversized = vec![0x55; limit];
        let largest = &oversized[..limit - 1];
        store
            .save_request(b"acct", HERO, REV, largest, largest)
            .unwrap();
        for (old, new) in [
            (oversized.as_slice(), largest),
            (largest, oversized.as_slice()),
        ] {
            let ordinary = store.save_character(b"acct", HERO, REV, old, new);
            let with_sale =
                store.save_character_with_soj(b"acct", HERO, REV, old, new, SCOPE, sale(1, 1, 1));
            for result in [ordinary, with_sale] {
                assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::InvalidInput);
            }
        }
        let reply = format!("*2\r\n$-1\r\n${limit}\r\nunread body");
        let mut reader = reply.as_bytes();
        assert!(matches!(
            read_character(&mut reader, store.character_length),
            Ok(CharacterReply::Oversized)
        ));
        assert_eq!(reader, b"unread body");
    }
}

#[test]
fn native_store_fences_large_saves_and_sale_retries() {
    let seller = Seller::new();
    let account = seller.account.as_bytes();
    let mut store = Store::new_native(seller.fixture.address());
    store.soj_test_namespace = Some(seller.fixture.namespace.clone());
    let original = vec![0x55; d2_gs::open_game::D2R_UPLOAD_LIMIT as usize - 1];
    let mut updated = original.clone();
    *updated.last_mut().unwrap() ^= 1;
    store
        .command(&[b"SET", &seller.request.blob_key, &original], read_ok)
        .unwrap();
    let mut legacy = seller.fixture.connect();
    assert!(legacy.load_character(account, HERO).unwrap().is_none());
    assert!(legacy.connection.is_none());
    let loaded = store.load_character(account, HERO).unwrap().unwrap();
    assert_eq!(loaded.version, REV);
    assert!(loaded.bytes == original);
    assert_eq!(
        store
            .save_character(account, HERO, REV, &updated, &original)
            .unwrap(),
        SaveOutcome::Stale
    );
    assert_eq!(
        store
            .save_character(account, HERO, REV, &loaded.bytes, &updated)
            .unwrap(),
        SaveOutcome::Stored(REV + 1)
    );
    for _ in 0..2 {
        assert_eq!(
            store
                .save_character_with_soj(
                    account,
                    HERO,
                    REV + 1,
                    &updated,
                    &original,
                    SCOPE,
                    sale(1, 1, 1),
                )
                .unwrap(),
            SaveOutcome::Stored(REV + 2)
        );
    }
    assert_eq!(store.soj_enroll(SCOPE).unwrap(), cursor(1, 1));
    let saved = store.load_character(account, HERO).unwrap().unwrap();
    assert_eq!(saved.version, REV + 2);
    assert!(saved.bytes == original);
}

#[test]
fn sale_save_concurrent_claimants_share_one_original() {
    race_sellers(AFTER, OTHER);
}

#[test]
fn sale_save_unchanged_competing_sessions_consume_one_revision() {
    race_sellers(BEFORE, BEFORE);
}

fn race_sellers(first: &[u8], second: &[u8]) {
    let seller = Seller::new();
    let account = seller.account.as_bytes();
    let barrier = &Barrier::new(2);
    let claims = [(sale(1, 1, 1), first), (sale(2, 1, 1), second)];
    let contenders = claims.map(|(sale, snapshot)| {
        let mut store = seller.fixture.connect();
        let loaded = store.load_character(account, HERO).unwrap().unwrap();
        (store, loaded, sale, snapshot)
    });
    let outcomes = thread::scope(|scope| {
        let workers = contenders.map(|(mut store, loaded, sale, snapshot)| {
            scope.spawn(move || {
                barrier.wait();
                store
                    .save_character_with_soj(
                        account, HERO, loaded.version, &loaded.bytes, snapshot, SCOPE, sale,
                    )
                    .unwrap()
            })
        });
        workers.map(|worker| worker.join().unwrap())
    });
    let winner = match outcomes {
        [SaveOutcome::Stored(next), SaveOutcome::Stale] if next == REV + 1 => 0,
        [SaveOutcome::Stale, SaveOutcome::Stored(next)] if next == REV + 1 => 1,
        other => panic!("expected exactly one winner, got {other:?}"),
    };
    let mut store = seller.fixture.connect();
    // A terminal checkpoint from the losing session still has the old revision,
    // even when the winning sale left the character byte-for-byte unchanged.
    assert_eq!(
        store.save_character(account, HERO, REV, BEFORE, AFTER).unwrap(),
        SaveOutcome::Stale
    );
    seller.check(REV + 1, claims[winner].1, true);
    assert_eq!(store.soj_poll(SCOPE, cursor(0, 0)).unwrap(), [cursor(1, 1)]);
    assert_eq!(
        store.soj_submit(SCOPE, claims[winner].0).unwrap(),
        cursor(1, 1)
    );
}

#[test]
fn sale_save_lost_reply_only_acknowledges_the_current_matching_save() {
    lost_sale_reply(AFTER);
}

#[test]
fn sale_save_unchanged_retry_requires_the_exact_transaction() {
    lost_sale_reply(BEFORE);
}

fn lost_sale_reply(snapshot: &[u8]) {
    let seller = Seller::new();
    let account = seller.account.as_bytes();
    let contribution = sale(1, 2, 3);
    let submit = |store: &mut Store, account: &[u8]| {
        store.save_character_with_soj(account, HERO, REV, BEFORE, snapshot, SCOPE, contribution)
    };
    let mut store = seller.fixture.connect();
    // Forward exactly one request to the store, then close the socket without the reply.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let connection = Connection::connect(listener.local_addr().unwrap()).unwrap();
    store.connection = Some(BufReader::new(connection));
    let mut peer = BufReader::new(listener.accept().unwrap().0);
    peer.get_ref().set_read_timeout(Some(TIMEOUT)).unwrap();
    thread::scope(|scope| {
        let mut upstream = seller.fixture.connect();
        let proxy = scope.spawn(move || {
            let header = read_line(&mut peer).unwrap();
            let count = decimal(header.strip_prefix(b"*").unwrap()).unwrap();
            let mut fields = Vec::new();
            for _ in 0..count {
                let BulkReply::Bytes(value) = read_bulk(&mut peer, 16_384).unwrap() else {
                    panic!("expected a bulk argument");
                };
                fields.push(value);
            }
            let args: Vec<_> = fields.iter().map(Vec::as_slice).collect();
            let outcome = upstream
                .command(&args, |r| read_save_outcome(r, REV + 1))
                .unwrap();
            assert_eq!(outcome, SaveOutcome::Stored(REV + 1));
        });
        assert!(submit(&mut store, account).is_err());
        proxy.join().unwrap();
    });
    assert!(store.connection.is_none());
    seller.check(REV + 1, snapshot, true);
    // Another host completes this cycle before the retry.
    assert_eq!(store.soj_submit(SCOPE, sale(2, 1, 5)).unwrap(), cursor(2, 1));
    assert_eq!(
        submit(&mut store, account).unwrap(),
        SaveOutcome::Stored(REV + 1)
    );
    let other_account_name = format!("{}Other", seller.account);
    Seller::seed_account(&seller.fixture, &other_account_name);
    let other_account = other_account_name.as_bytes();
    assert_eq!(
        store
            .save_character(other_account, HERO, REV, BEFORE, snapshot)
            .unwrap(),
        SaveOutcome::Stored(REV + 1)
    );
    assert_eq!(submit(&mut store, other_account).unwrap(), SaveOutcome::Stale);
    for (revision, old, new, attempt) in [
        (REV, OTHER, snapshot, contribution),
        (REV, BEFORE, OTHER, contribution),
        (REV, BEFORE, snapshot, sale(1, 1, 3)),
        (REV, BEFORE, snapshot, sale(1, 2, 4)),
        (REV, BEFORE, snapshot, sale(2, 1, 5)),
        (REV, BEFORE, snapshot, sale(3, 2, 3)),
        (REV + 1, snapshot, OTHER, contribution),
        (REV + 1, snapshot, snapshot, contribution),
    ] {
        assert_eq!(
            store
                .save_character_with_soj(account, HERO, revision, old, new, SCOPE, attempt)
                .unwrap(),
            SaveOutcome::Stale
        );
    }
    seller.check(REV + 1, snapshot, true);
    assert_eq!(
        store
            .save_character(account, HERO, REV + 1, snapshot, OTHER)
            .unwrap(),
        SaveOutcome::Stored(REV + 2)
    );
    assert_eq!(submit(&mut store, account).unwrap(), SaveOutcome::Stale);
    seller.check(REV + 2, OTHER, true);
    assert_eq!(
        store.soj_poll(SCOPE, cursor(0, 0)).unwrap(),
        [cursor(1, 0), cursor(2, 1)]
    );
}

#[test]
fn sale_save_rejections_leave_both_sides_unchanged() {
    let seller = Seller::new();
    let account = seller.account.as_bytes();
    let mut store = seller.fixture.connect();
    let key = store.soj_key(SCOPE);
    let claim = |store: &mut Store, revision, old: &[u8], threshold| {
        let attempt = sale(2, 1, threshold);
        store.save_character_with_soj(account, HERO, revision, old, AFTER, SCOPE, attempt)
    };
    let unchanged = |store: &mut Store, revision, old: &[u8]| {
        store.save_character_with_soj(account, HERO, revision, old, old, SCOPE, sale(2, 1, 1))
    };
    for (revision, old) in [(REV - 1, BEFORE), (REV, OTHER)] {
        assert_eq!(
            claim(&mut store, revision, old, 1).unwrap(),
            SaveOutcome::Stale
        );
        assert_eq!(unchanged(&mut store, revision, old).unwrap(), SaveOutcome::Stale);
    }
    store
        .command(
            &[b"SET", &seller.request.character_index, b"wrong type"],
            read_ok,
        )
        .unwrap();
    assert!(claim(&mut store, REV, BEFORE, 1).is_err());
    assert!(unchanged(&mut store, REV, BEFORE).is_err());
    store
        .command(&[b"DEL", &seller.request.character_index], read_count)
        .unwrap();
    assert_eq!(
        store.command(&[b"HLEN", key.as_bytes()], read_count).unwrap(),
        0
    );
    seller.check(REV, BEFORE, false);

    let last = cursor(1, u32::MAX);
    assert_eq!(store.soj_submit(SCOPE, sale(1, u32::MAX, 1)).unwrap(), last);
    assert!(claim(&mut store, REV, BEFORE, 1).is_err());
    assert_eq!(store.soj_enroll(SCOPE).unwrap(), last);
    seller.check(REV, BEFORE, false);
    store
        .command(&[b"HSET", key.as_bytes(), b"cycle", b"2:2"], read_count)
        .unwrap();
    assert!(claim(&mut store, REV, BEFORE, 2).is_err());
    assert_eq!(store.soj_enroll(SCOPE).unwrap(), last);
    seller.check(REV, BEFORE, false);

    store
        .command(
            &[b"DEL", key.as_bytes(), &seller.request.revision_key],
            read_count,
        )
        .unwrap();
    assert_eq!(
        claim(&mut store, REV, BEFORE, 1).unwrap(),
        SaveOutcome::Stale
    );
    seller.check(0, BEFORE, false);
    assert_eq!(store.soj_enroll(SCOPE).unwrap(), cursor(0, 0));
}

#[test]
fn sale_save_fences_unversioned_characters_by_the_original_bytes() {
    let seller = Seller::new();
    let mut store = seller.fixture.connect();
    store
        .command(&[b"DEL", &seller.request.revision_key], read_count)
        .unwrap();
    let send = |store: &mut Store, original: &[u8], id| {
        store.save_character_with_soj(
            seller.account.as_bytes(),
            HERO,
            0,
            original,
            AFTER,
            SCOPE,
            sale(id, 1, 1),
        )
    };
    assert_eq!(send(&mut store, OTHER, 1).unwrap(), SaveOutcome::Stale);
    seller.check(0, BEFORE, false);
    assert_eq!(store.soj_enroll(SCOPE).unwrap(), cursor(0, 0));
    for _ in 0..2 {
        assert_eq!(send(&mut store, BEFORE, 1).unwrap(), SaveOutcome::Stored(1));
    }
    assert_eq!(send(&mut store, BEFORE, 2).unwrap(), SaveOutcome::Stale);
    seller.check(1, AFTER, true);
    assert_eq!(store.soj_enroll(SCOPE).unwrap(), cursor(1, 1));
}
