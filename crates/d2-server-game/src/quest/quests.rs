//! Route initialization, events, NPC prompts, log states, sequence checks and timers to each quest
//! module.

use super::{Args, Kind, QuestData, Quests, Seeds, a1q2, a1q3, a1q4, a1q5, a1q6, a2q0, a2q1, a2q2, a2q4, a2q5, a2q6, a2q7, a2q8, a3q0, a3q1, a3q2, a3q3, a3q4, a3q5, a3q6, a3q7, a4q0, a4q1, a4q3, a4q4, a5q1, a5q2, a5q3, a5q4, a5q5, a5q6};

/// The handler bitmask of a set of event slots.
pub fn handlers(events: &[u8]) -> u16 {
    events.iter().fold(0, |mask, &event| mask | 1 << event)
}

/// Initialize handlers and state for one quest.
pub fn init(quest: &mut QuestData, kind: Kind) {
    quest.kind = kind;
    match kind {
        Kind::Burial => a1q2::init(quest),
        Kind::Tools => a1q3::init(quest),
        Kind::Cain => a1q4::init(quest),
        Kind::Tower => a1q5::init(quest),
        Kind::Andariel => a1q6::init(quest),
        Kind::Jerhyn => a2q0::init(quest),
        Kind::Radament => a2q1::init(quest),
        Kind::Guard4 => a2q7::init(quest),
        Kind::Guard5 => a2q8::init(quest),
        Kind::Staff => a2q2::init(quest),
        Kind::Arcane => a2q4::init(quest),
        Kind::Summoner => a2q5::init(quest),
        Kind::Tombs => a2q6::init(quest),
        Kind::Hratli => a3q0::init(quest),
        Kind::LamEsen => a3q1::init(quest),
        Kind::Khalim => a3q2::init(quest),
        Kind::Blade => a3q3::init(quest),
        Kind::GoldenBird => a3q4::init(quest),
        Kind::Temple => a3q5::init(quest),
        Kind::Guardian => a3q6::init(quest),
        Kind::DarkWanderer => a3q7::init(quest),
        Kind::Tyrael => a4q0::init(quest),
        Kind::FallenAngel => a4q1::init(quest),
        Kind::Forge => a4q3::init(quest),
        Kind::Malachai => a4q4::init(quest),
        Kind::Siege => a5q1::init(quest),
        Kind::Rescue => a5q2::init(quest),
        Kind::PrisonOfIce => a5q3::init(quest),
        Kind::Betrayal => a5q4::init(quest),
        Kind::Rite => a5q5::init(quest),
        Kind::Eve => a5q6::init(quest),
        _ => {}
    }
}

/// Dispatch one event to its quest handler.
pub fn call(q: &mut Quests, index: usize, event: u8, args: &Args, seeds: &mut dyn Seeds) {
    match q.list[index].kind {
        Kind::Burial => a1q2::call(q, index, event, args, seeds),
        Kind::Tools => a1q3::call(q, index, event, args, seeds),
        Kind::Cain => a1q4::call(q, index, event, args, seeds),
        Kind::Tower => a1q5::call(q, index, event, args, seeds),
        Kind::Andariel => a1q6::call(q, index, event, args, seeds),
        Kind::Jerhyn => a2q0::call(q, index, event, args, seeds),
        Kind::Radament => a2q1::call(q, index, event, args, seeds),
        Kind::Guard4 => a2q7::call(q, index, event, args, seeds),
        Kind::Guard5 => a2q8::call(q, index, event, args, seeds),
        Kind::Staff => a2q2::call(q, index, event, args, seeds),
        Kind::Arcane => a2q4::call(q, index, event, args, seeds),
        Kind::Summoner => a2q5::call(q, index, event, args, seeds),
        Kind::Tombs => a2q6::call(q, index, event, args, seeds),
        Kind::Hratli => a3q0::call(q, index, event, args, seeds),
        Kind::LamEsen => a3q1::call(q, index, event, args, seeds),
        Kind::Khalim => a3q2::call(q, index, event, args, seeds),
        Kind::Blade => a3q3::call(q, index, event, args, seeds),
        Kind::GoldenBird => a3q4::call(q, index, event, args, seeds),
        Kind::Temple => a3q5::call(q, index, event, args, seeds),
        Kind::Guardian => a3q6::call(q, index, event, args, seeds),
        Kind::DarkWanderer => a3q7::call(q, index, event, args, seeds),
        Kind::Tyrael => a4q0::call(q, index, event, args, seeds),
        Kind::FallenAngel => a4q1::call(q, index, event, args, seeds),
        Kind::Forge => a4q3::call(q, index, event, args, seeds),
        Kind::Malachai => a4q4::call(q, index, event, args, seeds),
        Kind::Siege => a5q1::call(q, index, event, args, seeds),
        Kind::Rescue => a5q2::call(q, index, event, args, seeds),
        Kind::PrisonOfIce => a5q3::call(q, index, event, args, seeds),
        Kind::Betrayal => a5q4::call(q, index, event, args, seeds),
        Kind::Rite => a5q5::call(q, index, event, args, seeds),
        Kind::Eve => a5q6::call(q, index, event, args, seeds),
        kind => q.note(format!("callback {event:#x} of {kind:?}")),
    }
}

/// Check whether the player should see a quest prompt on this NPC.
pub fn active(q: &Quests, index: usize, class: i32, player: usize) -> Option<bool> {
    Some(match q.list[index].kind {
        Kind::Burial => a1q2::active(q, index, class, player),
        Kind::Tools => a1q3::active(q, index, class, player),
        Kind::Cain => a1q4::active(q, index, class, player),
        Kind::Tower => a1q5::active(q, index, class, player),
        Kind::Andariel => a1q6::active(q, index, class, player),
        Kind::Jerhyn => a2q0::active(q, index, class, player),
        Kind::Radament => a2q1::active(q, index, class, player),
        Kind::Guard4 => a2q7::active(q, index, class, player),
        Kind::Guard5 => a2q8::active(q, index, class, player),
        Kind::Staff => a2q2::active(q, index, class, player),
        Kind::Arcane => a2q4::active(q, index, class, player),
        Kind::Summoner => a2q5::active(q, index, class, player),
        Kind::Tombs => a2q6::active(q, index, class, player),
        Kind::Hratli => a3q0::active(q, index, class, player),
        Kind::LamEsen => a3q1::active(q, index, class, player),
        Kind::Khalim => a3q2::active(q, index, class, player),
        Kind::Blade => a3q3::active(q, index, class, player),
        Kind::GoldenBird => a3q4::active(q, index, class, player),
        Kind::Temple => a3q5::active(q, index, class, player),
        Kind::Guardian => a3q6::active(q, index, class, player),
        Kind::DarkWanderer => a3q7::active(q, index, class, player),
        Kind::Tyrael => a4q0::active(q, index, class, player),
        Kind::FallenAngel => a4q1::active(q, index, class, player),
        Kind::Forge => a4q3::active(q, index, class, player),
        Kind::Malachai => a4q4::active(q, index, class, player),
        Kind::Siege => a5q1::active(q, index, class, player),
        Kind::Rescue => a5q2::active(q, index, class, player),
        Kind::PrisonOfIce => a5q3::active(q, index, class, player),
        Kind::Betrayal => a5q4::active(q, index, class, player),
        Kind::Rite => a5q5::active(q, index, class, player),
        Kind::Eve => a5q6::active(q, index, class, player),
        _ => return None,
    })
}

/// Return a custom quest log state when the filter supplies one.
pub fn status(q: &mut Quests, index: usize, player: usize) -> Option<u8> {
    match q.list[index].kind {
        Kind::Tools => a1q3::status(q, index, player),
        Kind::Staff => a2q2::status(q, index, player),
        Kind::Tombs => a2q6::status(q, index, player),
        Kind::LamEsen => a3q1::status(q, index, player),
        Kind::Khalim => a3q2::status(q, index, player),
        Kind::Blade => a3q3::status(q, index, player),
        Kind::GoldenBird => a3q4::status(q, index, player),
        Kind::Siege => a5q1::status(q, index, player),
        Kind::PrisonOfIce => a5q3::status(q, index, player),
        Kind::Betrayal => a5q4::status(q, index, player),
        kind => {
            q.note(format!("status filter of {kind:?}"));
            None
        }
    }
}

/// Check whether this quest allows the sequence to advance.
pub fn seq(q: &mut Quests, index: usize) -> bool {
    match q.list[index].kind {
        Kind::Tools => a1q3::seq(q, index),
        Kind::Cain => a1q4::seq(q, index),
        Kind::Tower => a1q5::seq(q, index),
        Kind::Andariel => a1q6::seq(q, index),
        Kind::Radament => a2q1::seq(q, index),
        Kind::Arcane => a2q4::seq(q, index),
        Kind::Tombs => a2q6::seq(q, index),
        Kind::Khalim => a3q2::seq(q, index),
        Kind::Blade => a3q3::seq(q, index),
        Kind::GoldenBird => a3q4::seq(q, index),
        Kind::Temple => a3q5::seq(q, index),
        Kind::Guardian => a3q6::seq(q, index),
        Kind::Forge => a4q3::seq(q, index),
        Kind::Rescue => a5q2::seq(q, index),
        Kind::PrisonOfIce => a5q3::seq(q, index),
        Kind::Betrayal => a5q4::seq(q, index),
        Kind::Rite => a5q5::seq(q, index),
        Kind::Eve => a5q6::seq(q, index),
        kind => {
            q.note(format!("sequence filter of {kind:?}"));
            false
        }
    }
}

/// Run a quest timer callback and remove the timer when it returns true.
pub fn timer(q: &mut Quests, index: usize, tag: u8, seeds: &mut dyn Seeds) -> bool {
    match q.list[index].kind {
        Kind::Burial => a1q2::timer(q, index, tag),
        Kind::Cain => a1q4::timer(q, index, tag, seeds),
        Kind::Tower => a1q5::timer(q, index, tag),
        Kind::Andariel => a1q6::timer(q, index, tag, seeds),
        Kind::Radament => a2q1::timer(q, index, tag),
        Kind::TaintedSun => super::acts::tainted_sun_timer(q, index, tag),
        Kind::Summoner => a2q5::timer(q, index, tag),
        Kind::Tombs => a2q6::timer(q, index, tag, seeds),
        Kind::Blade => a3q3::timer(q, index, tag, seeds),
        Kind::Guardian => a3q6::timer(q, index, tag),
        Kind::DarkWanderer => a3q7::timer(q, index, tag, seeds),
        Kind::FallenAngel => a4q1::timer(q, index, tag, seeds),
        Kind::PrisonOfIce => a5q3::timer(q, index, tag, seeds),
        Kind::Betrayal => a5q4::timer(q, index, tag, seeds),
        Kind::Rite => a5q5::timer(q, index, tag, seeds),
        kind => {
            q.note(format!("timer {tag} of {kind:?}"));
            true
        }
    }
}
