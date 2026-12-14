//! Act II quest checks that need live room or player information.

use super::{AiHost, AiView, B, UNIT_PLAYER, UnitId, ai_id, collision_distance, room_level, size_x};
use crate::quest::{a2q1, a2q4, a2q6, int};
use crate::quest::a2q4::JerhynAction;

const STATE_PLAYERBODY: u32 = 7;

impl AiView<'_, '_> {
    pub(super) fn jerhyn_movement(&mut self, args: &[i32]) -> [i32; 2] {
        let Some(npc) = self.arg_unit(args, 0) else { return [1, 0] };
        let st = &mut *self.ctx.st;
        let Some(quests) = st.quests.as_deref_mut() else { return [1, 0] };
        let action = a2q4::jerhyn_action(quests, st.units[npc as usize].pos, |guid| {
            st.units.iter()
                .find(|u| u.kind == UNIT_PLAYER && u.guid == guid && !u.state(STATE_PLAYERBODY))
                .map(|u| u.pos)
        });
        let blocker = match action {
            JerhynAction::Default => return [1, 0],
            JerhynAction::Wait => return [0, 1],
            JerhynAction::Walk => return [0, 0],
            JerhynAction::Relocate(blocker) => blocker,
        };
        let Some(room) = blocker.room.map(|r| r as i32) else { return [0, 1] };
        // The preliminary search and relocation each apply their own footprint and mask.
        let landing = (1..=3).find_map(|size| self.free_coordinates(room, blocker.x + 4, blocker.y, size, 0x3C01, 0));
        if let Some((_, x, y)) = landing
            && self.call(B::ServerUnitRelocateUnit, &[ai_id(npc) as i32, room, x, y, 0, 0]) != 0
        {
            let quests = self.ctx.st.quests.as_deref_mut().unwrap();
            let index = quests.find(int::ARCANE).unwrap();
            let data = &mut quests.list[index].sp.a2q4;
            data.jerhyn_initial = true;
            data.jerhyn_relocated = true;
        }
        [0, 1]
    }

    pub(super) fn radament_ai(&mut self, unit: UnitId) {
        self.ctx.st.with_quests(|quests, st| {
            let level = st.units[unit as usize].room.and_then(|room| {
                room_level(st, room).or_else(|| quests.room_levels.get(&room).copied())
            });
            a2q1::greater_mummy_ai(quests, level);
        });
    }

    pub(super) fn tyrael_stationary(&mut self, npc: UnitId) -> bool {
        self.ctx.st.with_quests(|quests, st| {
            let anchor = &st.units[npc as usize];
            let width = size_x(st, anchor);
            // The portal check visits players across rooms, independently of NPC interaction range.
            let nearest = st.units.iter()
                .filter(|u| u.kind == UNIT_PLAYER && u.client.is_some() && !u.state(STATE_PLAYERBODY))
                .map(|u| collision_distance(u.pos, size_x(st, u), anchor.pos, width))
                .min()
                .unwrap_or(i32::MAX);
            a2q6::is_npc_stationary(quests, st.quest_target(npc), nearest)
        }).unwrap_or(false)
    }
}
