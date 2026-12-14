//! Realm sales, their receipts and the broadcasts to populated games.

use super::*;
use crate::realm_live_world::{
    act45_quests::{SKILL_TELEPORT, SORC_STATS, SORC_TELEPORT_INDEX, cast_right_at, select_right_skill},
    tcpip_worlds,
};
use d2_gs::d2gs_events::GameEvent;
use d2_realm::control::encode_gs_control;

include!("tristram_route.rs");

const OBSERVER: CharacterFixture = CharacterFixture {
    name: "StoneWatcher",
    ranks: &[(SORC_TELEPORT_INDEX, 1)],
    ..PRIMARY_CHARACTER
};
const NORMAL: CharacterFixture = CharacterFixture { name: "StoneNormal", ..PRIMARY_CHARACTER };
const STONY_FIELD: u8 = 4;
const DIABLO_CLONE: u16 = 333;
const WALK: [(u8, u8, u32); 2] = [(0x11, 4, 1), (0x12, 4, 0)];

// Each case owns one expansion partition in the same fresh store.
struct SaleScope {
    ladder: bool,
    hardcore: bool,
    ledger: &'static [u8],
}

const SOFTCORE: SaleScope = SaleScope { ladder: false, hardcore: false, ledger: b"realmd:soj:4" };
const HARDCORE: SaleScope = SaleScope { ladder: false, hardcore: true, ledger: b"realmd:soj:5" };
const SOFTCORE_LADDER: SaleScope = SaleScope { ladder: true, hardcore: false, ledger: b"realmd:soj:6" };
const HARDCORE_LADDER: SaleScope = SaleScope { ladder: true, hardcore: true, ledger: b"realmd:soj:7" };

fn observer_save(tables: &ItemSaveTables, waypoint: Option<u8>) -> Vec<u8> {
    let mut save = live_save(OBSERVER, SORC_STATS, &[], tables);
    save[0x2b] = 20;
    save[0x25] = 10;
    save[0xaa] = 0x80;
    if let Some(waypoint) = waypoint {
        let hell_bits = WAYPOINT_NORMAL_BITS + 2 * 24;
        save[hell_bits + usize::from(waypoint / 8)] |= 1 << (waypoint % 8);
    }
    finalize_character_save(&mut save);
    save
}

fn enter_game(address: SocketAddr, game: u16, character: CharacterFixture, difficulty: u8, ladder: u8) -> Seat {
    let mut wire = connect(address, false);
    wire.get_mut().set_read_timeout(Some(HOST_STARTUP_TIMEOUT)).unwrap();
    send_realm_logon(&mut wire, 0, game, character.class_id, character.name);
    assert!(matches!(receive(&mut wire), ServerMessage::GameFlags(flags)
        if flags.difficulty == difficulty && flags.expansion == 1 && flags.ladder == ladder));
    assert!(matches!(receive(&mut wire), ServerMessage::GameLoading(_)));
    assert!(matches!(receive(&mut wire), ServerMessage::LoadSuccessful(_)));
    send_join_act(&mut wire);
    Seat::new(character.name, wire)
}

fn notices(seat: &Seat) -> Vec<(u8, u8, u32)> {
    seat.relations.iter().filter(|frame| frame[0] == 0x5a).filter_map(|frame| {
        let ServerMessage::GameEvent(event) = ServerMessage::decode(frame).unwrap() else { unreachable!() };
        match GameEvent::parse(&event) {
            GameEvent::Text { event_type: kind @ (0x11 | 0x12), color, param, .. } => Some((kind, color, param)),
            _ => None,
        }
    }).collect()
}

/// Reveal Rakanishu's rooms after the walk. Teleport past packs that block the route.
fn find_clone(observer: &mut Seat, classes: &BTreeSet<u16>) {
    let assigned = |seat: &Seat| seat.monster_assigns.iter().any(|&(_, class, _)| class == DIABLO_CLONE);
    assert!(!assigned(observer), "clone already assigned in town");
    observer.log = Some(Vec::new());
    tcpip_worlds::walk(&mut [&mut *observer], 0, &tcpip_worlds::ENCAMPMENT_WAYPOINT_ROUTE);
    tcpip_worlds::take_waypoint(&mut [&mut *observer], 0, classes, STONY_FIELD);
    observer.log = None;
    observer.send(&select_right_skill(SKILL_TELEPORT));
    idle(observer, 6);
    for &leg in STONY_ROUTE {
        if assigned(observer) {
            break;
        }
        let mut attempt = 0;
        assert!(until(observer, SERIES_BUDGET, |seat| {
            if assigned(seat) || seat.position().is_some_and(|at| distance(at, leg) <= 4) {
                return true;
            }
            attempt += 1;
            if attempt % 35 == 0 {
                seat.send(&cast_right_at(leg));
            } else if attempt < 35 || attempt % 35 > 12 {
                return seat.approach(leg, 4);
            }
            false
        }), "Stony Field leg {leg:?}: {}", observer.summary());
    }
    assert!(until(observer, 50, |seat| assigned(seat)), "no clone at the Cairn Stones: {}", observer.summary());
}

struct SaleRealm {
    data: PathBuf,
    store: SocketAddr,
    redis: FixtureStore,
    nonce: u32,
    next_gsid: u32,
    next_game: u16,
    seqno: u32,
    scope: SaleScope,
}

impl SaleRealm {
    fn new(scope: SaleScope) -> Self {
        let data = PathBuf::from(env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
        let mut redis = FixtureStore::start();
        let store = redis.address();
        assert_eq!(redis.call(&[b"EXISTS", scope.ledger]), StoreReply::Number(0), "use a fresh SoJ ledger");
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos() as u32 ^ std::process::id();
        Self {
            data, store, redis, nonce, scope,
            next_gsid: (nonce & 0x3fff_fffe) + 0x4000_0000,
            next_game: 40_000 + ((nonce >> 8) % 10_000) as u16,
            seqno: (nonce.rotate_left(11) & 0xffff_ff00).max(256),
        }
    }

    fn account(&self, character: CharacterFixture) -> String {
        format!("j{:08x}{}", self.nonce, character.name.to_ascii_lowercase())
    }

    fn key(&self, character: CharacterFixture) -> String {
        format!("realmd:char:{}:{}", self.account(character), character.name)
    }

    fn version(&self, character: CharacterFixture) -> String {
        format!("realmd:charver:{}/{}", self.account(character), character.name)
    }

    /// Each process owns a separate queue and game range. Control replies share one sequence space.
    fn start_pool<const N: usize>(
        &mut self,
        seats_per_game: usize,
        mut players: [(CharacterFixture, u8, Vec<u8>); N],
    ) -> (Host, [Seat; N]) {
        assert_eq!(N % seats_per_game, 0);
        let games = N / seats_per_game;
        let gsid = self.next_gsid;
        self.next_gsid += 1;
        let first = self.next_game;
        self.next_game += games as u16;
        let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
        command
            .args(["serve-realm", "--data-dir"]).arg(&self.data)
            .args(["--listen", "127.0.0.1:0", "--store"]).arg(self.store.to_string())
            .arg("--gsid").arg(gsid.to_string())
            .arg("--game-id").arg(first.to_string())
            .arg("--game-count").arg(games.to_string())
            .arg("--game-slots").arg(games.to_string())
            .arg("--seats").arg(seats_per_game.to_string())
            .args(["--soj-threshold", "1"])
            .args(["--live-world", "--write-saves", "--exit-on-input-end", "--game-seed"])
            .arg(SERIES_SEED.to_string())
            .stdin(Stdio::piped());
        let (server, address) = Host::spawn(command);
        let server_key = format!("realmd:gs:{gsid:x}");
        await_realm("realm registration", || {
            (self.redis.get(&server_key)? == realm_heartbeat_with_capacity(address, games as u32, 0, false)).then_some(())
        });
        let queue = format!("realmd:gsq:{gsid:x}");
        let ladder = u8::from(self.scope.ladder);
        let hardcore = u8::from(self.scope.hardcore);
        let game_id = |index: usize| first + (index / seats_per_game) as u16;
        for (index, (character, difficulty, save)) in players.iter_mut().enumerate() {
            let game = game_id(index);
            let account = self.account(*character);
            let key = self.key(*character);
            let version = self.version(*character);
            save[0x24] |= (ladder << 6) | (hardcore << 2);
            finalize_character_save(save);
            self.redis.seed(&key, save);
            self.redis.seed(&version, b"7");
            let mut request = |packet_type, body| {
                self.seqno += 1;
                let seqno = self.seqno;
                let frame = encode_gs_control(&ControlPacket { packet_type, seqno, body });
                let reply = self.redis.request_frame(&queue, seqno, &frame);
                assert_realm_reply(&reply, packet_type, seqno, 0, game);
            };
            if index % seats_per_game == 0 {
                request(0x20, GsControl::CreateGameReq {
                    ladder, expansion: 1, difficulty: *difficulty, hardcore,
                    tail: Strings {
                        items: vec![format!("Soj{game}").into_bytes(), Vec::new(), Vec::new()],
                        terminated: true,
                    },
                });
            }
            request(0x21, GsControl::JoinGameReq {
                gameid: game.into(), token: game.into(),
                tail: Strings {
                    items: vec![character.name.as_bytes().to_vec(), account.into_bytes(), Vec::new()],
                    terminated: true,
                },
            });
        }
        let seats = std::array::from_fn(|index| {
            let (character, difficulty, _) = players[index];
            enter_game(address, game_id(index), character, difficulty, ladder)
        });
        (server, seats)
    }

    fn assert_head(&mut self, head: &[u8]) {
        assert_eq!(self.redis.call(&[b"HGET", self.scope.ledger, b"head"]), StoreReply::Bulk(Some(head.to_vec())));
    }

    fn assert_seller_save(&mut self, tables: &ItemSaveTables, revision: &[u8], gold: u32) {
        let version = self.version(SELLER);
        let key = self.key(SELLER);
        assert_eq!(self.redis.get(&version).as_deref(), Some(revision), "seller revision");
        let (stats, items) = saved_state(&self.redis.get(&key).unwrap(), tables);
        assert!(items.is_empty(), "sold ring in the seller save: {items:?}");
        assert_eq!(stats.get(&STAT_GOLD), Some(&gold), "saved sale proceeds");
    }
}

fn ready_for_sale(seats: &mut [&mut Seat]) {
    until_ready(seats);
    for seat in seats.iter_mut() {
        seat.wire.get_mut().set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
        assert!(notices(seat).is_empty(), "premature announcement for {}", seat.name);
    }
}

fn sell_once(seats: &mut [&mut Seat]) -> (u32, u32) {
    ready_for_sale(seats);
    let seller = &mut *seats[0];
    assert!(until(seller, STEP, |seat| owned(seat, b"rin ").is_some()), "missing Stone of Jordan");
    let ring_id = owned(seller, b"rin ").unwrap();
    let mut steps = Vec::new();
    let (kind, result, ring, gold) = sell_ring(seller, &mut steps)
        .unwrap_or_else(|| panic!("no sale: {steps:?}"));
    assert_eq!((kind, result, ring), (3, 1, ring_id), "{steps:?}");
    assert!(gold > 0, "{steps:?}");
    (ring, gold)
}

// Stop at the shop screen so the test controls the save fence and the command batch.
fn open_gheed<const N: usize>(seller: &mut Seat) -> (u32, [u32; N]) {
    let rings = |seat: &Seat| {
        seat.owned.iter().filter_map(|(&id, (code, _))| (code == b"rin ").then_some(id)).collect::<Vec<_>>()
    };
    assert!(until(seller, STEP, |seat| rings(seat).len() == N), "expected {N} Stones of Jordan");
    let rings = rings(seller).try_into().unwrap();
    idle(seller, 10);
    let mut steps = Vec::new();
    let gheed = find_town_npc(seller, GHEED, &mut steps).unwrap_or_else(|| panic!("{steps:?}"));
    assert!(talk(seller, gheed, &mut steps), "{steps:?}");
    let rows = seller.shop.len();
    seller.send(&ClientMessage::NpcTrade(c2s::NpcTrade {
        action: MENU_TRADE, npc_id: gheed, item_id: 0,
    }).encode());
    assert!(until(seller, STEP, |seat| seat.shop.len() > rows), "Gheed's stock: {steps:?}");
    idle(seller, 4);
    (gheed, rings)
}

fn sell_command(npc_id: u32, item_id: u32) -> Vec<u8> {
    ClientMessage::NpcSell(c2s::NpcSell {
        npc_id, item_id, item_mode: 0, zero_0b: 0, cost: 0,
    }).encode()
}

#[test]
#[ignore = "requires installed Legacy Diablo II data in D2_SERVER_TEST_DATA"]
fn realm_live_pool_soj_sale_stale_revision_disconnects_only_seller() {
    let mut realm = SaleRealm::new(HARDCORE);
    let tables = item_tables(&realm.data);
    let (server, [mut seller, mut observer]) = realm.start_pool(2, [
        (SELLER, 2, seller_save(&realm.data, &tables)),
        (OBSERVER, 2, observer_save(&tables, None)),
    ]);
    // Let the seller walk to the shop before starting the observer's ping exchanges.
    ready_for_sale(&mut [&mut seller]);
    let (gheed, [ring]) = open_gheed::<1>(&mut seller);
    ready_for_sale(&mut [&mut seller, &mut observer]);
    let key = realm.key(SELLER);
    let version = realm.version(SELLER);
    let original = realm.redis.get(&key).unwrap();
    let (stats, items) = saved_state(&original, &tables);
    assert_eq!(items, [(*b"rin ", MODE_STORED)]);
    assert_eq!(stats.get(&STAT_GOLD).copied().unwrap_or(0), 0);
    assert_eq!(realm.redis.get(&version).as_deref(), Some(b"7".as_slice()));
    realm.redis.replace(&version, b"12");

    // No leave or ping. A failed receipt must terminate the session before the idle watchdog.
    let deadline = Instant::now() + SOCKET_TIMEOUT;
    seller.send(&sell_command(gheed, ring));
    while let Some(frame) = next_frame(&mut seller.wire) {
        assert!(Instant::now() < deadline, "seller still connected after a stale sale");
        seller.handle(&frame);
    }
    assert!(Instant::now() < deadline, "seller did not close promptly");
    assert_eq!(seller.recent.back(), Some(&0xb0), "expected forced disconnect");

    observer.send(&ClientMessage::BindHotkey(c2s::BindHotkey {
        skill: SKILL_TELEPORT, left: false, hotkey: 0, item_id: u32::MAX,
    }).encode());
    idle(&mut observer, 25);
    leave(&mut observer);
    stop(server, "stale Stone of Jordan sale");
    for seat in [&seller, &observer] {
        assert!(notices(seat).is_empty(), "failed sale broadcast to {}", seat.name);
        assert!(!seat.transactions.iter().any(|&(kind, result, _, gold)| (kind, result) == (3, 1) || gold > 0),
            "unexpected transaction for {}: {:?}", seat.name, seat.transactions);
        assert!(!seat.attributes.iter().any(|&(stat, value)| u32::from(stat) == STAT_GOLD && value > 0),
            "failed sale paid {}", seat.name);
        assert!(!seat.ground.values().any(|(code, _)| code == b"gld "), "failed sale dropped gold");
    }
    assert_eq!(realm.redis.call(&[b"EXISTS", realm.scope.ledger]), StoreReply::Number(0));
    assert_eq!(realm.redis.get(&version).as_deref(), Some(b"12".as_slice()));
    assert!(realm.redis.get(&key).as_ref() == Some(&original), "stale sale changed the original ring or gold");
    let observer_key = realm.key(OBSERVER);
    let observer_version = realm.version(OBSERVER);
    assert_eq!(realm.redis.get(&observer_version).as_deref(), Some(b"8".as_slice()), "observer terminal save");
    let saved = realm.redis.get(&observer_key).unwrap();
    assert_eq!(&saved[0x38..0x3c], &u32::from(SKILL_TELEPORT).to_le_bytes(), "observer's post-sale hotkey");
    let (stats, items) = saved_state(&saved, &tables);
    assert!(items.is_empty() && stats.get(&STAT_GOLD).copied().unwrap_or(0) == 0, "observer received sale proceeds");
}

#[test]
#[ignore = "requires installed Legacy Diablo II data in D2_SERVER_TEST_DATA"]
fn realm_live_pool_soj_sale_successive_commands_commit_twice() {
    let mut realm = SaleRealm::new(HARDCORE_LADDER);
    let tables = item_tables(&realm.data);
    let row = unique_row(&realm.data, "The Stone of Jordan");
    let mut rings = [unique_ring(row, 2, 0), unique_ring(row, 3, 0)];
    rings[1].ext.as_mut().unwrap().seed += 1;
    let mut save = with_npc_intros(live_save(SELLER, SELLER_STATS, &rings, &tables), 0x14);
    save[0x2b] = 40;
    save[0x25] = 10;
    save[0xa8..0xab].copy_from_slice(&[0, 0, 0x80]);
    let (server, [mut seller]) = realm.start_pool(1, [(SELLER, 2, save)]);
    ready_for_sale(&mut [&mut seller]);
    let (gheed, [first, second]) = open_gheed::<2>(&mut seller);
    let deals = seller.transactions.len();
    // Queue both sales in one write, with no intermediate ping, checkpoint or leave.
    seller.send(&[sell_command(gheed, first), sell_command(gheed, second)].concat());
    assert!(until(&mut seller, STEP, |seat| seat.transactions.len() >= deals + 2 && notices(seat).len() >= 3),
        "missing replies or notices: {:?} / {:?}", &seller.transactions[deals..], notices(&seller));
    let gold = seller.transactions[deals].3;
    assert!(gold > 0);
    let sold = [(3, 1, first, gold), (3, 1, second, 2 * gold)];
    assert_eq!(&seller.transactions[deals..], &sold);
    realm.assert_head(b"2:2");
    realm.assert_seller_save(&tables, b"9", 2 * gold);
    leave(&mut seller);
    stop(server, "successive Stone of Jordan sales");
    assert_eq!(&seller.transactions[deals..], &sold);
    assert_eq!(notices(&seller), [WALK[0], WALK[1], (0x11, 4, 2)], "one walk per game");
    realm.assert_head(b"2:2");
    realm.assert_seller_save(&tables, b"9", 2 * gold);
}

#[test]
#[ignore = "requires installed Legacy Diablo II data in D2_SERVER_TEST_DATA"]
fn realm_live_pool_soj_sale_arms_both_hell_games() {
    let mut realm = SaleRealm::new(SOFTCORE);
    let tables = item_tables(&realm.data);
    let (ids, classes) = tcpip_worlds::waypoint_tables(&realm.data, &[STONY_FIELD]);
    let (server, [mut seller, mut observer]) = realm.start_pool(1, [
        (SELLER, 2, seller_save(&realm.data, &tables)),
        (OBSERVER, 2, observer_save(&tables, Some(ids[&STONY_FIELD]))),
    ]);
    let (ring, gold) = sell_once(&mut [&mut seller, &mut observer]);
    for _ in 0..200 {
        if notices(&seller).len() >= 2 && notices(&observer).len() >= 2 {
            break;
        }
        exchange(&mut [&mut seller, &mut observer]);
    }
    assert_eq!(notices(&seller), WALK, "sale game");
    assert_eq!(notices(&observer), WALK, "observer game");
    leave(&mut seller);
    find_clone(&mut observer, &classes);
    leave(&mut observer);
    stop(server, "intergame Stone of Jordan sale");

    // Include all frames through departure, and the final relay flush on shutdown.
    assert_eq!(notices(&seller), WALK, "sale game through leave");
    assert_eq!(notices(&observer), WALK, "observer game through leave");
    let removals = seller.item_messages.iter().filter(|frame| {
        matches!(ServerMessage::decode(frame), Ok(ServerMessage::ItemOwned(item))
            if item.item_id == ring && item.action == 5)
    }).count();
    assert_eq!(removals, 1, "the sold ring's 0x9D removal");
    realm.assert_head(b"1:1");
    realm.assert_seller_save(&tables, b"8", gold);
    let key = realm.key(OBSERVER);
    let (stats, items) = saved_state(&realm.redis.get(&key).unwrap(), &tables);
    assert!(items.is_empty() && stats.get(&STAT_GOLD).copied().unwrap_or(0) == 0, "sale leaked into the observer save");
}

#[test]
#[ignore = "requires installed Legacy Diablo II data in D2_SERVER_TEST_DATA"]
fn realm_live_pool_soj_sale_crosses_processes() {
    let mut realm = SaleRealm::new(SOFTCORE_LADDER);
    let tables = item_tables(&realm.data);
    let (ids, classes) = tcpip_worlds::waypoint_tables(&realm.data, &[STONY_FIELD]);
    let (source, [mut seller]) = realm.start_pool(1, [
        (SELLER, 2, seller_save(&realm.data, &tables)),
    ]);
    let (remote, [mut hell, mut normal]) = realm.start_pool(1, [
        (OBSERVER, 2, observer_save(&tables, Some(ids[&STONY_FIELD]))),
        (NORMAL, 0, live_save(NORMAL, ALPHA_STATS, &[], &tables)),
    ]);

    let (_, gold) = sell_once(&mut [&mut seller, &mut hell, &mut normal]);
    for _ in 0..200 {
        if notices(&seller).len() >= 2 && notices(&hell).len() >= 2 && !notices(&normal).is_empty() {
            break;
        }
        exchange(&mut [&mut seller, &mut hell, &mut normal]);
    }
    let check = |seller: &Seat, hell: &Seat, normal: &Seat| {
        assert_eq!(notices(seller), WALK, "selling Hell game");
        assert_eq!(notices(hell), WALK, "remote Hell game");
        assert_eq!(notices(normal), WALK[..1], "remote Normal game");
    };
    check(&seller, &hell, &normal);
    // The remote walk must already have a durable sale behind it, before any leave save.
    realm.assert_head(b"1:1");
    realm.assert_seller_save(&tables, b"8", gold);

    // Keep every game active across several idle polls, then include all departure frames.
    exchanges(&mut [&mut seller, &mut hell, &mut normal], 25);
    leave(&mut seller);
    leave(&mut normal);
    // Reveal a fresh SuperUnique on the other host after the seller has left.
    find_clone(&mut hell, &classes);
    leave(&mut hell);
    stop(source, "Stone of Jordan seller");
    stop(remote, "Stone of Jordan observers");
    check(&seller, &hell, &normal);
    realm.assert_head(b"1:1");
}
