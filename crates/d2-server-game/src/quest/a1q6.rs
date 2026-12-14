//! A1Q6 Sisters to the Slaughter. Cain (0x109, message 0xA6) offers the quest. The Catacombs
//! (0x22..=0x25) advance it. Andariel's death credits the killer and players on level 4, drops
//! three gems and starts the return portal timer. Warriv (0x9B, message 0xB7) closes the quest.

use super::quests::handlers;
use super::{Args, Kind, QuestData, Quests, Request, Seeds, SeqFilter, Spawn, StatusFilter, TimerFn, code, ev, gossip, guid_add, guid_remove, int, qs, real};

const CAIN: i32 = 0x109;
const WARRIV: i32 = 0x9B;
const AKARA: i32 = 0x94;
const KASHYA: i32 = 0x96;
const CATACOMBS_4: i32 = 0x25;
const ROGUE_ENCAMPMENT: i32 = 1;
const TIMER_PORTAL: u8 = 0;
const TIMER_UPDATE: u8 = 1;
/// The first two drops are chipped gems or skulls.
const DROPS_A: [u32; 7] = [code(b"gcv "), code(b"gcr "), code(b"gcb "), code(b"gcy "), code(b"gcg "), code(b"gcw "), code(b"skc ")];
/// The third drop is a flawed gem or skull.
const DROPS_B: [u32; 7] = [code(b"gsv "), code(b"gsr "), code(b"gsb "), code(b"gsy "), code(b"gsg "), code(b"gsw "), code(b"sku ")];

/// Andariel kill credit and return portal timing.
#[derive(Clone, Debug, Default)]
pub struct Data {
    pub cain: Vec<u32>,
    pub akara: Vec<u32>,
    pub kashya: Vec<u32>,
    pub andariel_guid: u32,
    pub death_counter: i32,
    pub andariel_killed: bool,
    pub accepted: bool,
}

/// Set up the quest handlers and initial state.
pub fn init(quest: &mut QuestData) {
    quest.handlers = handlers(&[ev::LEVEL_CHANGE, ev::MONSTER_KILLED, ev::NPC_ACTIVATE, ev::NPC_MESSAGE, ev::NPC_DEACTIVATE, ev::STARTED_GAME]);
    quest.seq = SeqFilter::Quest;
    quest.real = real::ANDARIEL;
    quest.gossip = gossip::A1Q6;
    quest.active = true;
    quest.prev = 0;
    quest.state = 0;
    quest.init_no = 4;
    quest.status = StatusFilter::None;
    quest.kind = Kind::Andariel;
}

pub fn call(q: &mut Quests, index: usize, event: u8, args: &Args, seeds: &mut dyn Seeds) {
    match event {
        ev::LEVEL_CHANGE => level_change(q, index, args),
        ev::MONSTER_KILLED => monster_killed(q, index, args, seeds),
        ev::NPC_ACTIVATE => npc_activate(q, index, args),
        ev::NPC_MESSAGE => message(q, index, args, seeds),
        ev::NPC_DEACTIVATE => npc_deactivate(q, index, args),
        ev::STARTED_GAME => started_game(q, index, args),
        ev::PLAYER_LEFT => player_left(q, index, args),
        _ => {}
    }
}

/// Send a quest update to the player.
fn notify_player(q: &mut Quests, _index: usize, player: usize) {
    q.notify_update(player, real::ANDARIEL, int::ANDARIEL);
}

/// Apply pending quest changes when the conversation ends.
fn npc_deactivate(q: &mut Quests, index: usize, args: &Args) {
    if args.target.map(|t| t.class) != Some(CAIN) || !q.list[index].sp.a1q6.accepted {
        return;
    }
    q.notify_with(index, 1, notify_player);
    q.list[index].sp.a1q6.accepted = false;
    q.list[index].clear(ev::NPC_DEACTIVATE);
}

/// Copy the current step to the player's quest record.
fn sync(q: &mut Quests, index: usize, player: usize) {
    if q.done(player, real::ANDARIEL) {
        return;
    }
    let step = match (q.list[index].state, q.list[index].prev) {
        (2, _) => qs::STEP2,
        (3, 1) => qs::STEP3,
        (3, _) => qs::STEP4,
        _ => return,
    };
    q.qset(player, real::ANDARIEL, step);
}

/// Advance the quest for the selected dialogue message.
fn message(q: &mut Quests, index: usize, args: &Args, seeds: &mut dyn Seeds) {
    let Some(player) = args.player else { return };
    let guid = q.players[player].guid;
    match (args.old, args.new) {
        (CAIN, 0xA6) => {
            q.list[index].state = 2;
            q.list[index].sp.a1q6.accepted = true;
            q.for_players(index, sync);
            q.send_npc_gossip(player, args.target, seeds);
        }
        (CAIN, 0xB8) => {
            guid_remove(&mut q.list[index].sp.a1q6.cain, guid);
        }
        (WARRIV, 0xB7) => {
            q.send_npc_gossip(player, args.target, seeds);
            if !q.qget(player, real::ANDARIEL, qs::REWARD_AWAITS) {
                return;
            }
            if q.qget(player, real::ANDARIEL, qs::JUST_COMPLETED) {
                q.notify_with(index, 0xD, |_, _, _| {});
                q.list[index].state = 5;
                q.set_game_flag(real::ANDARIEL, qs::JUST_COMPLETED);
            }
            q.qunset(player, real::ANDARIEL, qs::REWARD_AWAITS);
            q.qset(player, real::ANDARIEL, qs::COMPLETED);
            guid_add(&mut q.list[index].guids, guid);
            q.send_quest_info(player);
        }
        (AKARA, 0xB3) => {
            guid_remove(&mut q.list[index].sp.a1q6.akara, guid);
        }
        (KASHYA, 0xB5) => {
            guid_remove(&mut q.list[index].sp.a1q6.kashya, guid);
        }
        _ => {}
    }
}

/// Choose dialogue for the current NPC and quest state.
fn npc_activate(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    let completed = q.qget(player, real::ANDARIEL, qs::COMPLETED);
    let participated = q.qget(player, real::ANDARIEL, qs::JUST_COMPLETED);
    let awaits = q.qget(player, real::ANDARIEL, qs::REWARD_AWAITS);
    let class = args.target.map_or(-1, |t| t.class);
    let guid = q.players[player].guid;
    let data = &q.list[index].sp.a1q6;
    let listed = match class {
        AKARA => data.akara.contains(&guid),
        KASHYA => data.kashya.contains(&guid),
        CAIN => data.cain.contains(&guid),
        _ => false,
    };
    if listed {
        q.add_gossip(index, class, 3);
        return;
    }
    if awaits {
        let line = if matches!(class, CAIN | AKARA | KASHYA) { 4 } else { 3 };
        q.add_gossip(index, class, line);
        return;
    }
    if q.has_participated(index, player) {
        q.add_gossip(index, class, 4);
        return;
    }
    let state = q.list[index].state;
    if state == 1 && class == CAIN && !completed {
        q.add_gossip(index, CAIN, 0);
        return;
    }
    if !(state != 0 && (!completed || participated) && (state < 4 || participated) && !(completed && participated)) {
        return;
    }
    const TABLE: [i32; 7] = [-1, 0, 1, 2, 3, 4, 0];
    let Some(&line) = TABLE.get(state as usize) else { return };
    if (0..6).contains(&line) {
        q.add_gossip(index, class, line as usize);
    }
}

/// Update quest progress when the player changes areas.
fn level_change(q: &mut Quests, index: usize, args: &Args) {
    let (old, new) = (args.old, args.new);
    if (0x22..=0x25).contains(&new) && q.list[index].not_intro {
        let mut advanced = false;
        if q.list[index].state < 3 {
            q.list[index].state = 3;
            advanced = true;
        }
        if new == CATACOMBS_4 {
            if q.list[index].prev < 2 {
                q.notify_with(index, 2, notify_player);
                q.for_players(index, sync);
            } else if advanced {
                q.for_players(index, sync);
            }
        } else if q.list[index].prev == 0 {
            // Broadcast state 1 without forcing an update.
            q.list[index].packet_flags = 0;
            q.list[index].prev = 1;
            q.for_players(index, sync);
        } else if advanced {
            q.for_players(index, sync);
        }
        return;
    }
    if q.list[index].state == 4 && new == 0x28 {
        q.list[index].state = 5;
        return;
    }
    if old != ROGUE_ENCAMPMENT {
        return;
    }
    q.remove_player_from_quest(index, args);
    if q.list[index].state != 2 {
        return;
    }
    let Some(player) = args.player else { return };
    let real = q.list[index].real;
    if q.qget(player, real, qs::COMPLETED) || q.qget(player, real, qs::REWARD_AWAITS) {
        return;
    }
    q.list[index].state = 3;
    q.for_players(index, sync);
}

/// Play the completion sound for eligible players.
fn completion_sound(q: &mut Quests, _index: usize, player: usize) {
    if q.qget(player, real::ANDARIEL, qs::REWARD_AWAITS) && q.qget(player, real::ANDARIEL, qs::JUST_COMPLETED) {
        q.sound(player, 0x21);
    }
}

/// Stop tracking players who leave after the kill.
fn player_left(q: &mut Quests, index: usize, args: &Args) {
    if let Some(player) = args.player {
        q.set_reward_and_finish_flags(index, player);
    }
    let guid = q.arg_guid(args);
    let data = &mut q.list[index].sp.a1q6;
    guid_remove(&mut data.cain, guid);
    guid_remove(&mut data.akara, guid);
    guid_remove(&mut data.kashya, guid);
}

/// Set JustCompleted, RewardAwaits and client status 1.
fn complete_and_reward(q: &mut Quests, player: usize) {
    q.qset(player, real::ANDARIEL, qs::JUST_COMPLETED);
    q.qset(player, real::ANDARIEL, qs::REWARD_AWAITS);
    let client = q.players[player].client;
    q.request(Request::SetClientStatus { client, status: 1 });
}

fn list_everywhere(q: &mut Quests, index: usize, player: usize) {
    let guid = q.players[player].guid;
    let data = &mut q.list[index].sp.a1q6;
    guid_add(&mut data.cain, guid);
    guid_add(&mut data.akara, guid);
    guid_add(&mut data.kashya, guid);
}

/// Check for credit on Catacombs Level 4.
fn on_catacombs4(q: &mut Quests, index: usize, player: usize) {
    if q.qget(player, real::ANDARIEL, qs::COMPLETED) || q.qget(player, real::ANDARIEL, qs::FINISHED_PREVIOUS) {
        return;
    }
    if q.players[player].room.is_none() || q.players[player].level != Some(CATACOMBS_4) {
        return;
    }
    list_everywhere(q, index, player);
    complete_and_reward(q, player);
}

/// Register eligible Act I players for completion.
fn register_act1_player(q: &mut Quests, index: usize, member: usize) {
    if q.done(member, real::ANDARIEL) || q.player_act(member) != Some(0) {
        return;
    }
    list_everywhere(q, index, member);
    complete_and_reward(q, member);
}

/// Share quest credit with eligible party members.
fn propagate_to_party(q: &mut Quests, index: usize, player: usize) {
    if !q.qget(player, real::ANDARIEL, qs::JUST_COMPLETED) {
        return;
    }
    let party = q.players[player].party;
    if party == u16::MAX {
        return;
    }
    for member in q.party_members(party) {
        register_act1_player(q, index, member);
    }
}

/// Mark players who can no longer finish in this game.
fn cannot_complete(q: &mut Quests, _index: usize, player: usize) {
    if q.done(player, real::ANDARIEL) {
        return;
    }
    q.qset(player, real::ANDARIEL, qs::CANNOT_COMPLETE);
    q.send_quest_state_packet(player, int::ANDARIEL, 0);
}

/// At counter 10, try once at the first player on Catacombs Level 4, even if placement fails.
/// At counter 12, finish the timer and send any pending completion notice.
fn timer_portal(q: &mut Quests, index: usize, seeds: &mut dyn Seeds) -> bool {
    q.list[index].sp.a1q6.death_counter += 1;
    match q.list[index].sp.a1q6.death_counter {
        10 => {
            for player in q.player_order() {
                let p = &q.players[player];
                if p.room.is_some() && p.level == Some(CATACOMBS_4) {
                    let portal = Spawn::Portal { class: 0x3B, room: p.room, x: p.x, y: p.y, level: ROGUE_ENCAMPMENT, mode: 0 };
                    q.spawn_now(&portal, seeds);
                    break;
                }
            }
            false
        }
        0xC => {
            let prev = q.list[index].prev;
            if prev != 3 && prev != 0xD {
                q.notify_with(index, 3, notify_player);
            }
            true
        }
        _ => false,
    }
}

/// Advance an idle quest from state 0 to 1 and stop the timer.
fn timer_update(q: &mut Quests, index: usize) -> bool {
    if q.list[index].state == 0 {
        q.list[index].state = 1;
    }
    true
}

/// Roll the killer's three drops from the quest seed modulo seven.
fn monster_killed(q: &mut Quests, index: usize, args: &Args, seeds: &mut dyn Seeds) {
    q.list[index].clear(ev::NPC_DEACTIVATE);
    let target = args.target;
    if q.list[index].not_intro {
        if let Some(player) = args.player {
            if !q.qget(player, real::ANDARIEL, qs::COMPLETED) && !q.qget(player, real::ANDARIEL, qs::REWARD_AWAITS) {
                complete_and_reward(q, player);
                let at = target.map(|t| t.unit()).unwrap_or_default();
                // Keep Andariel's current level even if placement is deferred to the world.
                let level = seeds.boss_drop_level(at).unwrap_or(-1);
                for _ in 0..2 {
                    let item = DROPS_A[(q.seed.draw() % 7) as usize];
                    q.spawn(Spawn::ItemDrop { at, code: item, level, quality: 2 }, seeds);
                }
                let item = DROPS_B[(q.seed.draw() % 7) as usize];
                q.spawn(Spawn::ItemDrop { at, code: item, level, quality: 2 }, seeds);
            }
        }
        q.for_players(index, on_catacombs4);
        q.for_players(index, propagate_to_party);
        q.for_players(index, cannot_complete);
    }
    let data = &mut q.list[index].sp.a1q6;
    data.andariel_guid = target.map_or(u32::MAX, |t| t.guid);
    data.death_counter = 1;
    if q.list[index].not_intro {
        q.add_timer(int::ANDARIEL, TimerFn::Quest(TIMER_PORTAL), 1);
        q.for_players(index, completion_sound);
    }
    q.list[index].sp.a1q6.andariel_killed = true;
    q.list[index].state = 4;
    q.list[index].handlers |= 1 << ev::PLAYER_LEFT;
    q.list[index].clear(ev::MONSTER_KILLED);
}

/// Check Cain's offer, Warriv's reward and the player's pending town conversations.
pub fn active(q: &Quests, index: usize, class: i32, player: usize) -> bool {
    let guid = q.players[player].guid;
    let data = &q.list[index].sp.a1q6;
    let completed = q.qget(player, real::ANDARIEL, qs::COMPLETED);
    let awaits = q.qget(player, real::ANDARIEL, qs::REWARD_AWAITS);
    match class {
        CAIN => data.cain.contains(&guid) || (!completed && q.list[index].state == 1 && !awaits),
        WARRIV => !completed && awaits,
        AKARA => data.akara.contains(&guid),
        KASHYA => data.kashya.contains(&guid),
        _ => false,
    }
}

/// Read the quest-specific progress flag.
pub fn andariel_killed(q: &Quests) -> bool {
    q.find(int::ANDARIEL).is_none_or(|index| !q.list[index].not_intro || q.list[index].sp.a1q6.andariel_killed)
}

/// Check whether the quest sequence can advance.
pub fn seq(q: &mut Quests, index: usize) -> bool {
    if q.list[index].state == 0 && q.list[index].not_intro {
        q.add_timer(int::ANDARIEL, TimerFn::Quest(TIMER_UPDATE), 0x14);
    }
    true
}

/// Restore quest progress from the starting player's record.
fn started_game(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    let real = q.list[index].real;
    if q.qget(player, real, qs::COMPLETED) || q.qget(player, real, qs::FINISHED_PREVIOUS) {
        return;
    }
    let (state, prev) = if q.qget(player, real::ANDARIEL, qs::STEP4) {
        (3, 2)
    } else if q.qget(player, real::ANDARIEL, qs::STEP3) {
        (3, 1)
    } else if q.qget(player, real::ANDARIEL, qs::STEP2) {
        (2, 1)
    } else {
        return;
    };
    q.list[index].state = state;
    q.list[index].prev = prev;
}

/// Dispatch the portal timer or the initial quest update.
pub fn timer(q: &mut Quests, index: usize, tag: u8, seeds: &mut dyn Seeds) -> bool {
    match tag {
        TIMER_PORTAL => timer_portal(q, index, seeds),
        _ => timer_update(q, index),
    }
}

