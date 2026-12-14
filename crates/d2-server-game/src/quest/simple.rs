//! Introduction quests 38..=40 let each town NPC greet a player once with a class-specific line.
//! The selected reply marks the NPC as spoken to.

use super::quests::handlers;
use super::{Args, Kind, QuestData, Quests, StatusFilter, ev, gossip, int, real, spoken_bit};

/// Initialize the three introductions with quest log status zero.
pub fn init(quest: &mut QuestData, kind: Kind) {
    quest.kind = kind;
    quest.handlers = handlers(&[ev::NPC_ACTIVATE, ev::NPC_MESSAGE]);
    quest.gossip = match kind {
        Kind::Simple38 => gossip::QUEST38,
        Kind::Simple39 => gossip::QUEST39,
        _ => gossip::QUEST40,
    };
    quest.active = true;
    quest.state = 0;
    quest.prev = 0;
    quest.real = real::ACT_INTRODUCED;
    quest.status = StatusFilter::False;
}

fn spoken(q: &Quests, player: usize, npc: i32) -> bool {
    q.players[player].spoken >> spoken_bit(npc) & 1 != 0
}

/// Quest 38 has no active prompt. Quests 39 and 40 prompt for Cain (0xF5) and Malah (0x201)
/// respectively until the player speaks to them.
pub fn active(q: &Quests, kind: Kind, class: i32, player: usize) -> bool {
    match kind {
        Kind::Simple39 => class == 0xF5 && !spoken(q, player, 0xF5),
        Kind::Simple40 => class == 0x201 && !spoken(q, player, 0x201),
        _ => false,
    }
}

/// Each row lists an NPC and the classes that hear lines 1 and 2. Other classes hear line 0. Class
/// 7 matches no player.
fn greeters(kind: Kind) -> &'static [(i32, i32, i32)] {
    match kind {
        // Act II greetings for Warriv, Greiz, Lysander, Elzix, Geglash, Meshif, Fara and Drognan.
        Kind::Simple38 => &[(0xAF, 7, 7), (0xC6, 7, 7), (0xCA, 7, 7), (0xC7, 2, 7), (0xC8, 4, 7), (0xD2, 0, 7), (0xB2, 3, 7), (0xB1, 1, 7)],
        // Act III greetings for Cain, Natalya, Alkor, Meshif, Asheara and Ormus.
        Kind::Simple39 => &[(0xF5, 7, 7), (0x129, 7, 7), (0xFE, 2, 7), (0x108, 4, 7), (0xFC, 0, 7), (0xFF, 3, 7)],
        // Act V greetings for Anya, Cain, Malah, Nihlathak and Qual-Kehk.
        _ => &[(0x200, 7, 7), (0x208, 7, 7), (0x201, 4, 1), (0x202, 6, 2), (0x203, 5, 3)],
    }
}

/// Messages that mark each NPC as spoken to.
fn answers(kind: Kind, npc: i32) -> &'static [u16] {
    match (kind, npc) {
        (Kind::Simple38, 0xC7) => &[0xCC, 0xCB],
        (Kind::Simple38, 0xC8) => &[0xE7, 0xE6],
        (Kind::Simple38, 0xD2) => &[0xF2, 0xF1],
        (Kind::Simple38, 0xB2) => &[0x108, 0x107],
        (Kind::Simple38, 0xB1) => &[0x11E, 0x11D],
        (Kind::Simple38, 0xC6) => &[0xBE],
        (Kind::Simple38, 0xAF) => &[0xD7],
        (Kind::Simple38, 0xCA) => &[0x112],
        (Kind::Simple39, 0xFE) => &[0x1F6, 0x1F5],
        (Kind::Simple39, 0x108) => &[0x1DF, 0x1DE],
        (Kind::Simple39, 0xFC) => &[0x1EB, 0x1EA],
        (Kind::Simple39, 0xFF) => &[0x203, 0x202],
        (Kind::Simple39, 0x129) => &[0x1C5],
        (Kind::Simple39, 0xF5) => &[0x1CA],
        (Kind::Simple40, 0x208) => &[0x4E23],
        (Kind::Simple40, 0x200) => &[0x4E2E],
        (Kind::Simple40, 0x201) => &[0x4E47, 0x4E46, 0x4E45],
        (Kind::Simple40, 0x202) => &[0x4E56, 0x4E55, 0x4E57],
        (Kind::Simple40, 0x203) => &[0x4E63, 0x4E62, 0x4E61],
        _ => &[],
    }
}

/// Choose the first greeting or record its reply.
pub fn call(q: &mut Quests, index: usize, event: u8, args: &Args) {
    let Some(player) = args.player else { return };
    let kind = q.list[index].kind;
    match event {
        ev::NPC_ACTIVATE => {
            let npc = args.target.map_or(-1, |t| t.class);
            let Some(&(_, first, second)) = greeters(kind).iter().find(|g| g.0 == npc) else { return };
            if spoken(q, player, npc) {
                return;
            }
            let class = i32::from(q.players[player].class);
            let line = if class == first {
                1
            } else if class == second {
                2
            } else {
                0
            };
            q.add_gossip(index, npc, line);
        }
        ev::NPC_MESSAGE => {
            let npc = args.old;
            if !answers(kind, npc).contains(&(args.new as u16)) {
                return;
            }
            // Remember this introduction for the current difficulty.
            q.players[player].spoken |= 1 << spoken_bit(npc);
            if kind == Kind::Simple40 && npc == 0x201 {
                // Malah opens The Siege on Harrogath in an introduced game.
                if let Some(siege) = q.find(int::SIEGE) {
                    let quest = &mut q.list[siege];
                    if quest.state == 0 && quest.not_intro {
                        quest.state = 1;
                    }
                }
            }
        }
        _ => {}
    }
}
