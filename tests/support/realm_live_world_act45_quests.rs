//! Act IV and V quest updates with an observer in each town. A refresh (0x40)
//! returns the quest record (0x28) and log (0x52). Both players receive 0x5D
//! when the traveller talks to Tyrael or Larzuk and when quest progress changes.
//!
//! At the Hellforge, place the Soulstone and strike three times with the hammer.
//! Check anvil mode 3, quest updates and gem and rune drops. In Chaos Sanctuary,
//! seals 0x189 and 0x188 change mode and spawn the glow and Infector of Souls.
//!
//! In Harrogath, check Larzuk and Nihlathak, open the gate to Bloody Foothills,
//! then approach the Frigid Highlands prison to reveal the captive barbarians
//! and trigger Rescue on Mount Arreat.

use d2_items::item_codec::{Extended, F_COMPACT, ItemSaveData, NormalData, Quality};

use super::*;

const INT_FALLEN_ANGEL: u8 = 22;
pub(super) const INT_FORGE: u8 = 24;
const INT_SIEGE: u8 = 31;
const INT_RESCUE: u8 = 32;

const TRAVELLER: CharacterFixture = CharacterFixture {
    name: "Act45Quest",
    class_id: 1, // Sorceress (for Teleport skill 54)
    ..PRIMARY_CHARACTER
};
const OBSERVER: CharacterFixture = CharacterFixture {
    name: "Act45QWatch",
    ..SECONDARY_CHARACTER
};

pub(super) const SORC_STATS: &[(u32, u32)] = &[
    (0, 60),
    (1, 15),
    (2, 25),
    (3, 25),
    (6, 8000 << 8),
    (7, 8000 << 8),
    (8, 4000 << 8),
    (9, 4000 << 8),
    (10, 400 << 8),
    (11, 400 << 8),
    (12, 20),
];

const WAYPOINT_NORMAL_BITS: usize = 643;
const ROGUE_ENCAMPMENT: u8 = 0x01;
pub(super) const PANDEMONIUM_FORTRESS: u8 = 0x67;
pub(super) const RIVER_OF_FLAME: u8 = 0x6b;
const CHAOS_SANCTUARY: u8 = 0x6c;
const HARROGATH: u8 = 0x6d;
const BLOODY_FOOTHILLS: u8 = 0x6e;
const FRIGID_HIGHLANDS: u8 = 0x6f;

const TYRAEL_CLASS: u16 = 0x16f;
const LARZUK_CLASS: u16 = 0x1ff;
const CAPTIVE_BARB_CLASS: u16 = 0x216;
const VENOM_LORD_CLASS: u16 = 0x16a;

pub(super) const HELLFORGE_CLASS: u16 = 0x178;
// Leave the opening animation time to finish without sending any hammer strikes.
pub(super) const FORGE_OPEN_BUDGET: u32 = 45;
const SEAL_0_CLASS: u16 = 0x188; // Glow seal for Infector of Souls.
const SEAL_1_CLASS: u16 = 0x189; // Chaos seal.
const SEAL_GLOW_CLASS: u16 = 0x83;
const HARROGATH_GATE_CLASS: u16 = 0x1c1;

pub(super) const SKILL_TELEPORT: u16 = 54;
pub(super) const SORC_TELEPORT_INDEX: usize = 18; // skill 54 - Sorceress base skill 36

const BUDGET: u32 = 350;

/// Verified open routes on `COMMITTED_MAP_SEED = 3` (`world::act45_quest_tests::act45_quest_tcp_routes_are_open`).
pub(super) const ROF_WP_TO_HELLFORGE: &[[i32; 2]] = &[
    [7803, 5930], [7803, 5942], [7803, 5954], [7803, 5966],
    [7794, 5978], [7782, 5990], [7770, 6002], [7758, 6011],
    [7746, 6014], [7734, 6014], [7722, 6014], [7710, 6014],
    [7698, 6015], [7686, 6015], [7674, 6017], [7666, 6016],
];
const ROF_WP_TO_BRIDGE: &[[i32; 2]] = &[
    [7803, 5904], [7803, 5890], [7803, 5876], [7802, 5862],
    [7802, 5848], [7802, 5834], [7799, 5820], [7785, 5814],
    [7782, 5800], [7770, 5790], [7762, 5780], [7762, 5766],
    [7762, 5752], [7766, 5741], [7780, 5734], [7794, 5726],
    [7795, 5712], [7796, 5698], [7783, 5692], [7782, 5678],
    [7768, 5670], [7762, 5658], [7762, 5644], [7762, 5630],
    [7768, 5621], [7782, 5612], [7795, 5605],
];
const CS_ENTRANCE_TO_SEALS: &[[i32; 2]] = &[
    [7793, 5571], [7793, 5557], [7793, 5543], [7793, 5529],
    [7795, 5515], [7795, 5501], [7803, 5487], [7817, 5473],
    [7819, 5459], [7819, 5445], [7819, 5431], [7819, 5417],
    [7819, 5403], [7819, 5389], [7819, 5375], [7819, 5361],
    [7819, 5347], [7819, 5333], [7828, 5322], [7842, 5321],
    [7856, 5311], [7870, 5297], [7884, 5283], [7898, 5281],
    [7912, 5281],
];
const HARROGATH_START_TO_LARZUK: &[[i32; 2]] = &[
    [5103, 5035], [5115, 5041], [5127, 5041], [5139, 5039], [5140, 5034],
];
const HARROGATH_START_TO_WP: &[[i32; 2]] = &[
    [5102, 5027], [5104, 5033], [5105, 5040], [5105, 5048], [5109, 5052], [5111, 5058],
    [5111, 5065],
];
const HARROGATH_WP_TO_GATE: &[[i32; 2]] = &[
    [5102, 5074], [5090, 5074], [5078, 5074], [5066, 5074],
    [5054, 5083], [5042, 5092], [5030, 5092], [5028, 5092],
];
const FH_WP_TO_CAGE0: &[[i32; 2]] = &[
    [3766, 5097], [3754, 5085], [3742, 5073], [3740, 5061],
    [3733, 5049], [3730, 5037], [3720, 5025], [3708, 5013],
    [3700, 5001], [3691, 4989], [3687, 4977], [3683, 4965],
    [3687, 4953], [3682, 4952],
];

pub(super) fn quest_item(
    tables: &ItemSaveTables,
    code: &[u8; 4],
    compact: bool,
    mode: u32,
    body_loc: u32,
    page: u32,
    x: u32,
    y: u32,
    qty: Option<u32>,
    durability: Option<i64>,
) -> Item {
    let code_str = std::str::from_utf8(code).unwrap().trim();
    let layout = tables.item_layout(code_str).unwrap_or_else(|| panic!("missing layout for {code_str}"));
    let quest_diff = (layout.quest && layout.quest_diff_check).then_some(0);
    Item {
        flags: F_IDENTIFIED | F_JUSTSAVED | if compact { F_COMPACT } else { 0 },
        format: 101,
        mode,
        ground: None,
        body_loc,
        x,
        y,
        page,
        ear: None,
        code: *code,
        gold: None,
        quest_diff,
        name: None,
        realm: None,
        ext: (!compact).then(|| Extended {
            n_socketed: 0,
            seed: 0x0a45_1001 ^ (x << 4) ^ y ^ u32::from_le_bytes(*code),
            ilvl: 20,
            quality: Quality::Normal(NormalData {
                charm: None,
                body_part: None,
                scroll: (code == b"tbk ").then_some(0),
            }),
            gfx: None,
            auto_affix: None,
            runeword: None,
            defense: None,
            max_dur: durability,
            cur_dur: durability,
            gold: None,
            quantity: qty,
            sockets: None,
            set_mask: None,
            lists: vec![Vec::new()],
        }),
        socketed: Vec::new(),
    }
}

fn wp_tables(data: &Path) -> (BTreeMap<u8, u8>, BTreeSet<u16>) {
    let mut archives = LegacyArchives::open(data, true).unwrap();
    let levels_bytes = archives.read(r"data\global\excel\levels.bin").unwrap().unwrap().bytes;
    let mut wp_ids = BTreeMap::new();
    for level in [
        ROGUE_ENCAMPMENT,
        PANDEMONIUM_FORTRESS,
        RIVER_OF_FLAME,
        HARROGATH,
        FRIGID_HIGHLANDS,
    ] {
        wp_ids.insert(level, levels_bytes[4 + usize::from(level) * 0x220 + 0xe4]);
    }
    let objects_bytes = archives.read(r"data\global\excel\objects.bin").unwrap().unwrap().bytes;
    let obj_count = u32::from_le_bytes(objects_bytes[..4].try_into().unwrap()) as usize;
    let mut wp_classes = BTreeSet::new();
    for class in 0..obj_count {
        if objects_bytes[4 + class * 0x1c0 + 0x1b3] == 23 {
            wp_classes.insert(class as u16);
        }
    }
    (wp_ids, wp_classes)
}

fn logged_exchange(seat: &mut Seat, log: &mut Vec<Vec<u8>>) {
    seat.ping_sent = Instant::now();
    seat.send(&ADMISSION_PING);
    let before = seat.position();
    loop {
        let frame = next_frame(&mut seat.wire)
            .unwrap_or_else(|| panic!("{}: server closed the stream", seat.name));
        log.push(frame.clone());
        if seat.handle(&frame) {
            break;
        }
    }
    seat.exchanges += 1;
    if seat.position() == before {
        seat.idle += 1;
    }
}

fn logged_pair_exchange(
    a: &mut Seat,
    a_log: &mut Vec<Vec<u8>>,
    b: &mut Seat,
    b_log: &mut Vec<Vec<u8>>,
) {
    a.ping_sent = Instant::now();
    b.ping_sent = Instant::now();
    a.send(&ADMISSION_PING);
    b.send(&ADMISSION_PING);
    for (seat, log) in [(a, a_log), (b, b_log)] {
        let before = seat.position();
        loop {
            let frame = next_frame(&mut seat.wire)
                .unwrap_or_else(|| panic!("{}: server closed the stream", seat.name));
            log.push(frame.clone());
            if seat.handle(&frame) {
                break;
            }
        }
        seat.exchanges += 1;
        if seat.position() == before {
            seat.idle += 1;
        }
    }
}

fn npc_cmd(opcode: u8, guid: u32) -> Vec<u8> {
    let mut p = vec![opcode];
    p.extend_from_slice(&UNIT_MONSTER.to_le_bytes());
    p.extend_from_slice(&guid.to_le_bytes());
    p
}

fn gossip_cmd(npc_guid: u32, message: u16) -> Vec<u8> {
    let mut p = vec![0x31];
    p.extend_from_slice(&npc_guid.to_le_bytes());
    p.extend_from_slice(&message.to_le_bytes());
    p.extend_from_slice(&0u16.to_le_bytes());
    p
}

pub(super) fn select_right_skill(skill: u16) -> Vec<u8> {
    let mut p = vec![0x3C];
    p.extend_from_slice(&skill.to_le_bytes());
    p.extend_from_slice(&0u16.to_le_bytes());
    p.extend_from_slice(&u32::MAX.to_le_bytes());
    p
}

pub(super) fn cast_right_at(at: [i32; 2]) -> Vec<u8> {
    let mut p = vec![0x0C];
    p.extend_from_slice(&(at[0] as u16).to_le_bytes());
    p.extend_from_slice(&(at[1] as u16).to_le_bytes());
    p
}

fn walk_solo(seat: &mut Seat, log: &mut Vec<Vec<u8>>, route: &[[i32; 2]], tol: i32, allow_tp: bool) {
    for &step in route {
        let mut ok = false;
        let mut tp_cooldown = 0u32;
        for attempt in 0..BUDGET {
            if seat.position().is_some_and(|at| distance(at, step) <= tol) {
                ok = true;
                break;
            }
            if tp_cooldown > 0 {
                tp_cooldown -= 1;
            } else if allow_tp && attempt > 0 && attempt % 35 == 0 {
                seat.send(&cast_right_at(step));
                tp_cooldown = 12;
            } else if seat.approach(step, tol) {
                ok = true;
                break;
            }
            logged_exchange(seat, log);
        }
        assert!(ok, "solo step {step:?} not reached: {}", seat.summary());
    }
}

fn take_wp_solo(
    seat: &mut Seat,
    log: &mut Vec<Vec<u8>>,
    wp_classes: &BTreeSet<u16>,
    dest: u8,
) -> usize {
    let wp_guid = open_wp_solo(seat, log, wp_classes);
    let warp_from = log.len();
    seat.wire.get_mut().set_read_timeout(Some(HOST_STARTUP_TIMEOUT)).unwrap();
    let mut cmd = vec![0x49];
    cmd.extend_from_slice(&wp_guid.to_le_bytes());
    cmd.extend_from_slice(&u32::from(dest).to_le_bytes());
    seat.send(&cmd);
    let guid = seat.guid.expect("traveller guid");
    let mut arrived = false;
    for _ in 0..BUDGET {
        if log[warp_from..].iter().any(|f| {
            matches!(ServerMessage::decode(f), Ok(ServerMessage::RoomAdd(r)) if r.area == dest)
        }) && log[warp_from..].iter().any(|f| {
            matches!(ServerMessage::decode(f), Ok(ServerMessage::Reassign(r)) if r.unit_type == 0 && r.unit_id == guid && r.reassign == 1)
        }) {
            arrived = true;
            break;
        }
        logged_exchange(seat, log);
    }
    seat.wire.get_mut().set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
    assert!(arrived, "solo waypoint to {dest:#x} did not finish: {}", seat.summary());
    warp_from
}

fn talk_gossip_solo(seat: &mut Seat, log: &mut Vec<Vec<u8>>, npc_guid: u32, message: u16) {
    let infos = seat.npc_infos.len();
    let mut got_info = false;
    for attempt in 0..BUDGET {
        if seat.npc_infos[infos..].iter().any(|&(_, g, _)| g == npc_guid) {
            got_info = true;
            break;
        }
        if attempt % 12 == 0 {
            if let Some(at) = seat.monsters.get(&npc_guid).map(|m| m.at) {
                seat.approach(at, 3);
            }
            seat.send(&npc_cmd(0x13, npc_guid));
        }
        logged_exchange(seat, log);
    }
    assert!(got_info, "no 0x27 from NPC {npc_guid}");
    seat.send(&npc_cmd(0x2F, npc_guid));
    logged_exchange(seat, log);
    seat.send(&gossip_cmd(npc_guid, message));
    logged_exchange(seat, log);
    seat.send(&npc_cmd(0x30, npc_guid));
    for _ in 0..4 {
        logged_exchange(seat, log);
    }
}

pub(super) fn walk_with_idle_observer(
    seat: &mut Seat,
    log: &mut Vec<Vec<u8>>,
    obs: &mut Seat,
    obs_log: &mut Vec<Vec<u8>>,
    route: &[[i32; 2]],
    tol: i32,
    allow_tp: bool,
) {
    for &step in route {
        let mut ok = false;
        let mut tp_cooldown = 0u32;
        for attempt in 0..BUDGET {
            if seat.position().is_some_and(|at| distance(at, step) <= tol) {
                ok = true;
                break;
            }
            if tp_cooldown > 0 {
                tp_cooldown -= 1;
            } else if allow_tp && attempt > 0 && attempt % 35 == 0 {
                seat.send(&cast_right_at(step));
                tp_cooldown = 12;
            } else if seat.approach(step, tol) {
                ok = true;
                break;
            }
            logged_pair_exchange(seat, log, obs, obs_log);
        }
        assert!(ok, "pair step {step:?} not reached: {}", seat.summary());
    }
}

fn open_wp_solo(seat: &mut Seat, log: &mut Vec<Vec<u8>>, wp_classes: &BTreeSet<u16>) -> u32 {
    let from = log.len();
    for attempt in 0..BUDGET {
        if let Some(menu) = log[from..].iter().find(|f| f.len() == 21 && f[0] == 0x63) {
            return u32::from_le_bytes(menu[1..5].try_into().unwrap());
        }
        let pos = seat.position().expect("placed");
        if let Some((guid, at)) = seat
            .objects
            .iter()
            .filter(|(_, (c, _))| wp_classes.contains(c))
            .min_by_key(|(_, (_, at))| distance(pos, *at))
            .map(|(&g, &(_, at))| (g, at))
            && seat.approach(at, 4)
            && attempt % 10 == 0
        {
            seat.send(&interact_object(guid));
        }
        logged_exchange(seat, log);
    }
    panic!("no 0x63 waypoint menu (solo): {}", seat.summary());
}

fn wait_act_warp(seat: &mut Seat, log: &mut Vec<Vec<u8>>, from: usize) -> usize {
    seat.wire.get_mut().set_read_timeout(Some(Duration::from_secs(90))).unwrap();
    let mut loaded = None;
    for _ in 0..BUDGET {
        if let Some(rel) = log[from..].iter().position(|f| f.first() == Some(&0x03))
            && log[from + rel..].iter().any(|f| f.first() == Some(&0x04))
        {
            loaded = Some(from + rel);
            break;
        }
        logged_exchange(seat, log);
    }
    seat.wire.get_mut().set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
    loaded.unwrap_or_else(|| panic!("act warp did not reach 0x03..0x04: {}", seat.summary()))
}

fn take_wp_pair(
    seat: &mut Seat,
    log: &mut Vec<Vec<u8>>,
    obs: &mut Seat,
    obs_log: &mut Vec<Vec<u8>>,
    wp_classes: &BTreeSet<u16>,
    dest: u8,
) -> usize {
    let from = log.len();
    let wp_guid = {
        let mut found = None;
        for attempt in 0..BUDGET {
            if let Some(menu) = log[from..].iter().find(|f| f.len() == 21 && f[0] == 0x63) {
                found = Some(u32::from_le_bytes(menu[1..5].try_into().unwrap()));
                break;
            }
            let pos = seat.position().expect("placed");
            if let Some((guid, at)) = seat
                .objects
                .iter()
                .filter(|(_, (c, _))| wp_classes.contains(c))
                .min_by_key(|(_, (_, at))| distance(pos, *at))
                .map(|(&g, &(_, at))| (g, at))
                && seat.approach(at, 4)
                && attempt % 10 == 0
            {
                seat.send(&interact_object(guid));
            }
            logged_pair_exchange(seat, log, obs, obs_log);
        }
        found.unwrap_or_else(|| panic!("no 0x63 waypoint menu (pair): {}", seat.summary()))
    };
    let warp_from = log.len();
    seat.wire.get_mut().set_read_timeout(Some(HOST_STARTUP_TIMEOUT)).unwrap();
    obs.wire.get_mut().set_read_timeout(Some(HOST_STARTUP_TIMEOUT)).unwrap();
    let mut cmd = vec![0x49];
    cmd.extend_from_slice(&wp_guid.to_le_bytes());
    cmd.extend_from_slice(&u32::from(dest).to_le_bytes());
    seat.send(&cmd);
    let guid = seat.guid.expect("traveller guid");
    let mut arrived = false;
    for _ in 0..BUDGET {
        if log[warp_from..].iter().any(|f| {
            matches!(ServerMessage::decode(f), Ok(ServerMessage::RoomAdd(r)) if r.area == dest)
        }) && log[warp_from..].iter().any(|f| {
            matches!(ServerMessage::decode(f), Ok(ServerMessage::Reassign(r)) if r.unit_type == 0 && r.unit_id == guid && r.reassign == 1)
        }) {
            arrived = true;
            break;
        }
        logged_pair_exchange(seat, log, obs, obs_log);
    }
    seat.wire.get_mut().set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
    obs.wire.get_mut().set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
    assert!(arrived, "waypoint to {dest:#x} did not finish: {}", seat.summary());
    warp_from
}

fn join_observer(
    address: SocketAddr,
    traveller: &mut Seat,
    t_log: &mut Vec<Vec<u8>>,
    expected_act: u8,
    expected_town: u8,
) -> (Seat, Vec<Vec<u8>>) {
    let mut obs = Seat::new(OBSERVER.name, ready_saved_character(address, false, false, OBSERVER));
    traveller.wire.get_mut().set_read_timeout(Some(HOST_STARTUP_TIMEOUT)).unwrap();
    obs.wire.get_mut().set_read_timeout(Some(HOST_STARTUP_TIMEOUT)).unwrap();
    send_join_act(&mut obs.wire);
    let mut obs_log = Vec::new();
    for _ in 0..BUDGET {
        logged_pair_exchange(traveller, t_log, &mut obs, &mut obs_log);
        if obs.ready && obs.position().is_some() {
            break;
        }
    }
    traveller.wire.get_mut().set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
    obs.wire.get_mut().set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
    assert!(obs.ready && obs.position().is_some(), "observer did not reach 0x04 in {expected_town:#x}");
    let load = obs_log.iter().find_map(|f| match ServerMessage::decode(f) {
        Ok(ServerMessage::LoadAct(a)) => Some((a.act, a.town_area)),
        _ => None,
    });
    assert_eq!(load, Some((expected_act, u16::from(expected_town))));
    (obs, obs_log)
}

fn has_0x5d(log: &[Vec<u8>], quest: u8) -> bool {
    log.iter().any(|f| f.len() == 6 && f[0] == 0x5D && f[1] == quest)
}

fn has_0x52(log: &[Vec<u8>]) -> bool {
    log.iter().any(|f| f.len() == 42 && f[0] == 0x52)
}

/// The exchanges a Chaos Sanctuary seal gets to answer its operate, re-sent every `SEAL_RETRY`.
const SEAL_BUDGET: u32 = 120;
const SEAL_RETRY: u32 = 20;

/// Where the actor stands against a seal, and the living monsters around it.
fn seal_scene(seat: &Seat, guid: u32) -> String {
    let seal = seat.objects.get(&guid).map(|&(_, at)| at);
    let near: Vec<(u32, u16, [i32; 2])> = seal.map_or_else(Vec::new, |at| {
        seat.monsters.iter().filter(|(_, m)| m.alive && distance(m.at, at) <= 12).map(|(&g, m)| (g, m.class, m.at)).collect()
    });
    format!("actor {:?}, dead {}, seal at {seal:?}, monsters near it {near:?}", seat.position(), seat.dead())
}

pub(super) fn has_obj_mode(log: &[Vec<u8>], guid: u32, mode: u8) -> bool {
    log.iter().any(|f| {
        f.len() == 12
            && f[0] == 0x0E
            && u32::from(f[1]) == UNIT_OBJECT
            && u32::from_le_bytes(f[2..6].try_into().unwrap()) == guid
            && u32::from_le_bytes(f[8..12].try_into().unwrap()) == u32::from(mode)
    })
}

pub(super) fn soulstone_guid(seat: &Seat) -> u32 {
    seat.owned.iter().find_map(|(&guid, &(code, _))| (code == *b"mss ").then_some(guid)).expect("carried Soulstone")
}

/// Placement broadcasts quest progress throughout Act IV. Only the owner loses a
/// stone, and only nearby players see the operating mode. Opening itself is silent.
pub(super) fn check_forge_placement(log: &[Vec<u8>], forge: u32, stones: &[u32], owner: Option<u32>) {
    use d2_gs::skill_casts::CastPacket;

    let updates: Vec<_> = log.iter().filter_map(|frame| ServerMessage::decode(frame).ok()).filter(|m| match m {
        ServerMessage::QuestItemState(q) => q.quest == INT_FORGE,
        ServerMessage::ItemOwned(item) => stones.contains(&item.item_id),
        ServerMessage::Cast(CastPacket::ObjectState { unit_type: 2, unit_id, .. }) => *unit_id == forge,
        _ => false,
    }).collect();
    assert!(matches!(updates.first(), Some(ServerMessage::QuestItemState(q))
        if (q.flags, q.state, q.value) == (0, 3, 0)), "placement quest update: {updates:?}");
    if let Some(owner) = owner {
        assert!(matches!(&updates[1..], [
            ServerMessage::ItemOwned(item),
            ServerMessage::Cast(CastPacket::ObjectState { message: 3, targetable: true, anim_mode: 1, .. }),
        ] if (item.owner_id, item.item_id, item.action) == (owner, stones[0], 5)), "stone removal and forge animation: {updates:?}");
    } else {
        assert_eq!(updates.len(), 1, "town observer: {updates:?}");
    }
}

fn talk_gossip_pair(
    seat: &mut Seat,
    log: &mut Vec<Vec<u8>>,
    obs: &mut Seat,
    obs_log: &mut Vec<Vec<u8>>,
    npc_guid: u32,
    message: u16,
) {
    let infos = seat.npc_infos.len();
    let mut got_info = false;
    for attempt in 0..BUDGET {
        if seat.npc_infos[infos..].iter().any(|&(_, g, _)| g == npc_guid) {
            got_info = true;
            break;
        }
        if attempt % 12 == 0 {
            if let Some(at) = seat.monsters.get(&npc_guid).map(|m| m.at) {
                seat.approach(at, 3);
            }
            seat.send(&npc_cmd(0x13, npc_guid));
        }
        logged_pair_exchange(seat, log, obs, obs_log);
    }
    assert!(got_info, "no 0x27 from NPC {npc_guid}");
    seat.send(&npc_cmd(0x2F, npc_guid));
    logged_pair_exchange(seat, log, obs, obs_log);
    seat.send(&gossip_cmd(npc_guid, message));
    logged_pair_exchange(seat, log, obs, obs_log);
    seat.send(&npc_cmd(0x30, npc_guid));
    for _ in 0..4 {
        logged_pair_exchange(seat, log, obs, obs_log);
    }
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn character_live_world_act45_quests_beside_an_observer() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let data_path = Path::new(&data);
    let tables = item_tables(data_path);
    let (wp_ids, wp_classes) = wp_tables(data_path);
    let dir = tempfile::tempdir().unwrap();
    let save_path = dir.path().join("Act45Quest.d2s");
    let peer_path = dir.path().join("Act45QWatch.d2s");

    // Arm slots follow other items in the save.
    let items = [
        quest_item(&tables, b"mss ", true, MODE_STORED, 0, 1, 0, 0, None, None),
        quest_item(&tables, b"tbk ", false, MODE_STORED, 0, 1, 1, 0, Some(10), None),
        quest_item(&tables, b"hfh ", false, MODE_EQUIP, 4, 0, 0, 0, None, Some(55)),
    ];
    let mut save = live_save(TRAVELLER, SORC_STATS, &items, &tables);
    save[0x2b] = 20;
    let if_pos = save.windows(2).position(|w| w == b"if").expect("skill header");
    save[if_pos + 2 + SORC_TELEPORT_INDEX] = 1; // Teleport rank 1
    for level in [PANDEMONIUM_FORTRESS, RIVER_OF_FLAME, HARROGATH, FRIGID_HIGHLANDS] {
        let id = wp_ids[&level];
        save[WAYPOINT_NORMAL_BITS + usize::from(id / 8)] |= 1 << (id % 8);
    }
    finalize_character_save(&mut save);
    {
        let mut cursor = save.windows(2).position(|w| w == b"JM").expect("save JM");
        let parsed = read_item_list(&save, &mut cursor, &tables).expect("save items roundtrip");
        assert_eq!(parsed.len(), 3, "expected 3 quest items in save");
    }
    fs::write(&save_path, save).unwrap();
    // The observer joins Harrogath based on the saved act.
    let mut observer_save = live_save(OBSERVER, ALPHA_STATS, &[], &tables);
    observer_save[0xa8] = 0x80 | 4;
    finalize_character_save(&mut observer_save);
    fs::write(&peer_path, observer_save).unwrap();

    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-character", "--live-world", "--data-dir"])
        .arg(&data)
        .arg("--save")
        .arg(&save_path)
        .arg("--peer-save")
        .arg(&peer_path)
        .arg("--game-hash")
        .arg(GAME_HASH.to_string())
        .arg("--game-token")
        .arg(GAME_TOKEN.to_string())
        .args(["--listen", "127.0.0.1:0", "--exit-on-input-end", "--game-seed"])
        .arg(live_game_seed().to_string())
        .stdin(Stdio::piped());
    let (server, address) = Host::spawn(command);

    let mut seat = Seat::new(TRAVELLER.name, ready_saved_character(address, false, false, TRAVELLER));
    seat.wire.get_mut().set_read_timeout(Some(HOST_STARTUP_TIMEOUT)).unwrap();
    send_join_act(&mut seat.wire);
    until_ready(&mut [&mut seat]);
    seat.wire.get_mut().set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
    assert_eq!(seat.owned.len(), 3, "expected hfh/mss/tbk loaded on join: {:?}", seat.owned);
    let traveller_guid = seat.guid.expect("traveller guid");
    let mut log = Vec::new();
    let mut fails = Vec::new();

    // --- 1. Warp Rogue Encampment -> Pandemonium Fortress (Act IV) ---
    walk_solo(&mut seat, &mut log, &[[4494, 4628], [4499, 4618]], 3, false);
    let re_wp = open_wp_solo(&mut seat, &mut log, &wp_classes);
    let a4_from = log.len();
    let mut wp_cmd = vec![0x49];
    wp_cmd.extend_from_slice(&re_wp.to_le_bytes());
    wp_cmd.extend_from_slice(&u32::from(PANDEMONIUM_FORTRESS).to_le_bytes());
    seat.send(&wp_cmd);
    let _ = wait_act_warp(&mut seat, &mut log, a4_from);
    for _ in 0..4 {
        logged_exchange(&mut seat, &mut log);
    }

    // Quest refresh (0x40) returns the record (0x28) and log (0x52).
    let q40_from = log.len();
    seat.send(&[0x40]);
    for _ in 0..4 {
        logged_exchange(&mut seat, &mut log);
    }
    if !has_0x52(&log[q40_from..]) {
        fails.push("Act IV Command40 missing 0x52 QuestLog".into());
    }

    // Talking to Tyrael (0x16f) updates The Fallen Angel (quest 22) via 0x5D.
    let tyrael = seat
        .monsters
        .iter()
        .find(|(_, m)| m.class == TYRAEL_CLASS && m.alive)
        .map(|(&g, m)| (g, m.at))
        .expect("Tyrael in Pandemonium Fortress");
    walk_solo(&mut seat, &mut log, &[tyrael.1], 3, false);
    let a4q1_t_from = log.len();
    talk_gossip_solo(&mut seat, &mut log, tyrael.0, 0x29E);
    if !has_0x5d(&log[a4q1_t_from..], INT_FALLEN_ANGEL) {
        fails.push("Act IV Tyrael gossip missing 0x5D (A4Q1 int::FALLEN_ANGEL) to actor".into());
    }

    // --- 2. River of Flame (0x6b): Hellforge smash -> 0x0E mode 3, 0x5D update, 0x9C drops ---
    let _ = take_wp_solo(&mut seat, &mut log, &wp_classes, RIVER_OF_FLAME);
    seat.send(&select_right_skill(SKILL_TELEPORT));
    for _ in 0..6 {
        logged_exchange(&mut seat, &mut log);
    }
    walk_solo(&mut seat, &mut log, ROF_WP_TO_HELLFORGE, 4, true);
    let (forge_guid, forge_at) = seat
        .objects
        .iter()
        .find(|(_, (c, _))| *c == HELLFORGE_CLASS)
        .map(|(&g, &(_, at))| (g, at))
        .expect("Hellforge (0x178) visible in River of Flame");
    for attempt in 0..50 {
        if seat.approach(forge_at, 3) {
            break;
        }
        if attempt == 20 {
            seat.send(&cast_right_at([forge_at[0] + 2, forge_at[1]]));
        }
        logged_exchange(&mut seat, &mut log);
    }
    let hf_t_from = log.len();
    let ground_before = seat.ground.len();
    let stone = soulstone_guid(&seat);
    seat.send(&interact_object(forge_guid));
    for _ in 0..FORGE_OPEN_BUDGET {
        logged_exchange(&mut seat, &mut log);
    }
    check_forge_placement(&log[hf_t_from..], forge_guid, &[stone], Some(traveller_guid));
    let strikes_from = log.len();
    for attempt in 0..60 {
        if has_obj_mode(&log[strikes_from..], forge_guid, 3) {
            break;
        }
        if attempt % 6 == 0 {
            seat.send(&interact_object(forge_guid));
        }
        logged_exchange(&mut seat, &mut log);
    }
    // Let Hellforge event-7 gem/rune drop stages run (~85 frames), exiting early once all 5 drop.
    for _ in 0..110 {
        if seat.ground.len().saturating_sub(ground_before) >= 5 {
            break;
        }
        logged_exchange(&mut seat, &mut log);
    }
    if !has_obj_mode(&log[strikes_from..], forge_guid, 3) {
        fails.push("Hellforge did not reach 0x0E mode 3 after 3 hammer strikes".into());
    }
    if !has_0x5d(&log[strikes_from..], INT_FORGE) {
        fails.push("Hellforge smash missing 0x5D (A4Q3 int::FORGE) to actor".into());
    }
    let hf_drops = seat.ground.len().saturating_sub(ground_before);
    if hf_drops < 5 {
        fails.push(format!("Hellforge expected >= 5 ground 0x9C gem/rune drops, saw {hf_drops}"));
    }
    // --- 3. Chaos Sanctuary (0x6c): Teleport across bridge, operate Seals 0x189 & 0x188 ---
    let mut back_to_wp: Vec<[i32; 2]> = ROF_WP_TO_HELLFORGE.iter().rev().copied().collect();
    back_to_wp.push([7803, 5918]);
    walk_solo(&mut seat, &mut log, &back_to_wp, 5, true);
    walk_solo(&mut seat, &mut log, ROF_WP_TO_BRIDGE, 5, true);

    // Cast Sorceress Teleport (54) across y=5599..5600 seam into Chaos Sanctuary.
    let tp_from = log.len();
    seat.wire.get_mut().set_read_timeout(Some(HOST_STARTUP_TIMEOUT)).unwrap();
    seat.send(&cast_right_at([7795, 5585]));
    let mut in_cs = false;
    for attempt in 0..45 {
        if attempt == 20 {
            seat.send(&cast_right_at([7795, 5585]));
        }
        logged_exchange(&mut seat, &mut log);
        if seat.position().is_some_and(|p| p[1] < 5599)
            && log[tp_from..].iter().any(|f| {
                matches!(ServerMessage::decode(f), Ok(ServerMessage::RoomAdd(r)) if r.area == CHAOS_SANCTUARY)
            })
        {
            in_cs = true;
            break;
        }
    }
    seat.wire.get_mut().set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
    assert!(in_cs, "Teleport did not enter Chaos Sanctuary (0x6c): pos={:?}", seat.position());

    walk_solo(&mut seat, &mut log, CS_ENTRANCE_TO_SEALS, 5, true);
    let seal1_guid = seat
        .objects
        .iter()
        .find(|(_, (c, _))| *c == SEAL_1_CLASS)
        .map(|(&g, _)| g)
        .expect("Chaos Sanctuary Seal 1 (0x189) visible");
    let seal_from = log.len();
    // A monster can interrupt the walk, so retry until the seal responds.
    let operated = |log: &[Vec<u8>], guid: u32| has_obj_mode(log, guid, 1) || has_obj_mode(log, guid, 2);
    for attempt in 0..SEAL_BUDGET {
        if attempt % SEAL_RETRY == 0 {
            seat.send(&interact_object(seal1_guid));
        }
        logged_exchange(&mut seat, &mut log);
        if operated(&log[seal_from..], seal1_guid) {
            break;
        }
    }
    for _ in 0..4 {
        logged_exchange(&mut seat, &mut log);
    }
    if !operated(&log[seal_from..], seal1_guid) {
        fails.push(format!("Chaos Sanctuary Seal 1 (0x189) missing 0x0E mode 1/2 ({})", seal_scene(&seat, seal1_guid)));
    }

    // Seal 0 (0x188) spawns the glow (0x83) and Infector of Souls.
    walk_solo(&mut seat, &mut log, &[[7923, 5285], [7928, 5299], [7920, 5310]], 4, true);
    let seal0_guid = seat
        .objects
        .iter()
        .find(|(_, (c, _))| *c == SEAL_0_CLASS)
        .map(|(&g, _)| g)
        .expect("Chaos Sanctuary Seal 0 (0x188) visible");
    let seal0_from = log.len();
    let monsters_before = seat.monsters.len();
    let mut spawned_venom_lord = false;
    for attempt in 0..90 + SEAL_BUDGET {
        if attempt % SEAL_RETRY == 0 && !operated(&log[seal0_from..], seal0_guid) {
            seat.send(&interact_object(seal0_guid));
        }
        logged_exchange(&mut seat, &mut log);
        if attempt == 25
            && let Some(&(_, glow_at)) = seat.objects.values().find(|&&(c, _)| c == SEAL_GLOW_CLASS)
        {
            seat.approach(glow_at, 12);
        }
        spawned_venom_lord = log[seal0_from..].iter().any(|f| {
            f.first() == Some(&0xAC)
                && matches!(monsters::decode(f), Ok(Some((MonsterPacket::Assign(a), _))) if a.class.0 == VENOM_LORD_CLASS)
        });
        if spawned_venom_lord && seat.objects.values().any(|&(c, _)| c == SEAL_GLOW_CLASS) {
            break;
        }
    }
    if !operated(&log[seal0_from..], seal0_guid) {
        fails.push(format!("Chaos Sanctuary Seal 0 (0x188) missing 0x0E mode 1/2 ({})", seal_scene(&seat, seal0_guid)));
    }
    if !seat.objects.values().any(|&(c, _)| c == SEAL_GLOW_CLASS) {
        fails.push("Chaos Sanctuary Seal 0 missing 0x51 Seal Glow (0x83)".into());
    }
    if !spawned_venom_lord && seat.monsters.len() <= monsters_before {
        fails.push("Chaos Sanctuary Seal 0 did not spawn Infector of Souls (0xAC venom lord)".into());
    }
    let q40_cs = log.len();
    seat.send(&[0x40]);
    for _ in 0..4 {
        logged_exchange(&mut seat, &mut log);
    }
    if !has_0x52(&log[q40_cs..]) {
        fails.push("Chaos Sanctuary Command40 missing 0x52 QuestLog".into());
    }
    // Cast Town Portal from Tome (tbk ) and return to Pandemonium Fortress (0x67).
    let tbk_guid = seat
        .owned
        .iter()
        .find(|(_, (c, _))| c == b"tbk ")
        .map(|(&g, _)| g)
        .expect("Tome of Town Portal in inventory");
    let pos = seat.position().expect("placed");
    let tp_obj_from = log.len();
    seat.send(&use_item_at(tbk_guid, pos));
    let mut blue_portal = None;
    for _ in 0..40 {
        logged_exchange(&mut seat, &mut log);
        if let Some((&g, &(_, at))) = seat.objects.iter().find(|(_, (c, _))| *c == TOWN_PORTAL) {
            blue_portal = Some((g, at));
            break;
        }
    }
    let (tp_guid, tp_at) = blue_portal.expect("Town Portal (0x3B) spawned in Chaos Sanctuary");
    let mut back_town = false;
    for attempt in 0..BUDGET {
        if log[tp_obj_from..].iter().any(|f| {
            matches!(ServerMessage::decode(f), Ok(ServerMessage::RoomAdd(r)) if r.area == PANDEMONIUM_FORTRESS)
        }) && log[tp_obj_from..].iter().any(|f| {
            matches!(ServerMessage::decode(f), Ok(ServerMessage::Reassign(r)) if r.unit_type == 0 && r.unit_id == traveller_guid && r.reassign == 1)
        }) {
            back_town = true;
            break;
        }
        if seat.approach(tp_at, 4) && attempt % 10 == 0 {
            seat.send(&interact_object(tp_guid));
        }
        logged_exchange(&mut seat, &mut log);
    }
    assert!(back_town, "Town Portal did not return to Pandemonium Fortress");

    // --- 4. Warp Pandemonium Fortress -> Harrogath (0x6d, Act V) via Waypoint ---
    let a4_wp = open_wp_solo(&mut seat, &mut log, &wp_classes);
    let a5_from = log.len();
    let mut wp5 = vec![0x49];
    wp5.extend_from_slice(&a4_wp.to_le_bytes());
    wp5.extend_from_slice(&u32::from(HARROGATH).to_le_bytes());
    seat.send(&wp5);
    let _ = wait_act_warp(&mut seat, &mut log, a5_from);
    for _ in 0..6 {
        logged_exchange(&mut seat, &mut log);
    }

    // Observer joins in Harrogath (0x6d) and stays in town while traveller runs Act V quests.
    let (mut obs5, mut obs5_log) = join_observer(address, &mut seat, &mut log, 4, HARROGATH);

    // Traveller arrived at Harrogath WP [5113, 5068]: walk to Harrogath Gate (0x1c1), operate it,
    // and step into Bloody Foothills (0x6e).
    walk_with_idle_observer(&mut seat, &mut log, &mut obs5, &mut obs5_log, HARROGATH_WP_TO_GATE, 3, false);
    let gate_guid = seat
        .objects
        .iter()
        .find(|(_, (c, _))| *c == HARROGATH_GATE_CLASS)
        .map(|(&g, _)| g)
        .expect("Harrogath Gate (0x1c1) visible");
    let gate_from = log.len();
    seat.send(&interact_object(gate_guid));
    for _ in 0..16 {
        logged_pair_exchange(&mut seat, &mut log, &mut obs5, &mut obs5_log);
    }
    if !(has_obj_mode(&log[gate_from..], gate_guid, 1) || has_obj_mode(&log[gate_from..], gate_guid, 2)) {
        fails.push("Harrogath Gate (0x1c1) missing 0x0E mode 1/2 after operate".into());
    }
    walk_with_idle_observer(&mut seat, &mut log, &mut obs5, &mut obs5_log, &[[5014, 5094], [5005, 5094]], 3, false);
    if !seat.areas.contains(&BLOODY_FOOTHILLS) {
        fails.push("Stepping past Harrogath Gate did not reveal Bloody Foothills (0x6e) 0x07".into());
    }

    // Walk back to Harrogath WP -> Harrogath start -> Larzuk (0x1ff, spawned by InitFn 71).
    let mut back_har_wp: Vec<[i32; 2]> = vec![[5018, 5094]];
    back_har_wp.extend(HARROGATH_WP_TO_GATE.iter().rev().copied());
    walk_with_idle_observer(&mut seat, &mut log, &mut obs5, &mut obs5_log, &back_har_wp, 3, false);
    let wp_to_start: Vec<[i32; 2]> = HARROGATH_START_TO_WP.iter().rev().copied().collect();
    walk_with_idle_observer(&mut seat, &mut log, &mut obs5, &mut obs5_log, &wp_to_start, 3, false);
    walk_with_idle_observer(&mut seat, &mut log, &mut obs5, &mut obs5_log, HARROGATH_START_TO_LARZUK, 3, false);
    let larzuk_guid = seat
        .monsters
        .iter()
        .find(|(_, m)| m.class == LARZUK_CLASS && m.alive)
        .map(|(&g, _)| g)
        .expect("Larzuk (0x1ff, InitFn 71) visible in Harrogath");
    let a5q1_t_from = log.len();
    let a5q1_o_from = obs5_log.len();
    talk_gossip_pair(&mut seat, &mut log, &mut obs5, &mut obs5_log, larzuk_guid, 0x4E6D);
    if !has_0x5d(&log[a5q1_t_from..], INT_SIEGE) {
        fails.push("Act V Larzuk gossip (0x4E6D) missing 0x5D (A5Q1 int::SIEGE) to actor".into());
    }
    if !has_0x5d(&obs5_log[a5q1_o_from..], INT_SIEGE) {
        fails.push("Act V Larzuk gossip (0x4E6D) missing 0x5D (A5Q1 int::SIEGE) broadcast to observer".into());
    }
    // --- 5. Frigid Highlands (0x6f): walk to Barbarian prison pen (InitFn 62 -> 0x216 + 0x5D A5Q2) ---
    let back_start: Vec<[i32; 2]> = HARROGATH_START_TO_LARZUK.iter().rev().copied().collect();
    walk_with_idle_observer(&mut seat, &mut log, &mut obs5, &mut obs5_log, &back_start, 3, false);
    walk_with_idle_observer(&mut seat, &mut log, &mut obs5, &mut obs5_log, HARROGATH_START_TO_WP, 3, false);
    let fh_t_from = log.len();
    let fh_o_from = obs5_log.len();
    let _ = take_wp_pair(&mut seat, &mut log, &mut obs5, &mut obs5_log, &wp_classes, FRIGID_HIGHLANDS);
    seat.send(&select_right_skill(SKILL_TELEPORT));
    for _ in 0..6 {
        logged_pair_exchange(&mut seat, &mut log, &mut obs5, &mut obs5_log);
    }
    walk_with_idle_observer(&mut seat, &mut log, &mut obs5, &mut obs5_log, FH_WP_TO_CAGE0, 4, true);
    for _ in 0..8 {
        logged_pair_exchange(&mut seat, &mut log, &mut obs5, &mut obs5_log);
    }
    let captive_barbs = seat
        .monsters
        .values()
        .filter(|m| m.class == CAPTIVE_BARB_CLASS && m.alive)
        .count();
    if captive_barbs == 0 {
        fails.push("Frigid Highlands CagedWussie (InitFn 62) missing 0xAC captive barbarians (0x216)".into());
    }
    if !has_0x5d(&log[fh_t_from..], INT_RESCUE) {
        fails.push("Frigid Highlands missing 0x5D (A5Q2 int::RESCUE) to actor".into());
    }
    if !has_0x5d(&obs5_log[fh_o_from..], INT_RESCUE) {
        fails.push("Frigid Highlands missing 0x5D (A5Q2 int::RESCUE) broadcast to observer".into());
    }
    let q40_fh = log.len();
    seat.send(&[0x40]);
    for _ in 0..4 {
        logged_pair_exchange(&mut seat, &mut log, &mut obs5, &mut obs5_log);
    }
    if !has_0x52(&log[q40_fh..]) {
        fails.push("Frigid Highlands Command40 missing 0x52 QuestLog".into());
    }
    if obs5.areas != BTreeSet::from([HARROGATH]) {
        fails.push(format!("Act V observer drifted: {:?}", obs5.areas));
    }
    seat.assert_no_jumps("act45 quests");
    obs5.assert_no_jumps("act5 observer");

    leave(&mut obs5);
    leave(&mut seat);
    stop(server, "act45 quests live world");
    assert!(fails.is_empty(), "{fails:#?}");
}
