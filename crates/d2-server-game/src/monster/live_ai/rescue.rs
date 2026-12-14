//! Rescue on Mount Arreat prisoner decisions.

use super::{AiView, B, LiveObject, OBJECT_BASE, UnitId};
use crate::quest::{a5q2, int};

impl AiView<'_, '_> {
    /// The quest table owns the world object. Give the group one shared AI handle for it.
    pub(super) fn barricade_portal(&mut self, args: &[i32]) -> Option<UnitId> {
        let man = self.arg_unit(args, 0)?;
        let portal = a5q2::find_barricade_portal(self.st().quests.as_deref()?, self.ctx.u(man).guid)?;
        let objects = &mut self.ctx.st.ai.objects;
        let slot = objects.iter().position(|o| o.guid == portal.guid).unwrap_or(objects.len());
        let object = LiveObject {
            guid: portal.guid,
            class: portal.class,
            pos: (portal.x, portal.y),
            size_x: 0,
            footprint: None,
            room: portal.room,
            mode: u32::from(portal.mode),
            is_door: false,
            monster_ok: false,
        };
        if slot == objects.len() {
            objects.push(object);
        } else {
            objects[slot] = object;
        }
        Some(OBJECT_BASE + slot as UnitId)
    }

    pub(super) fn rescue_quest(&mut self, b: B, args: &[i32]) -> i32 {
        let Some(q) = self.ctx.st.quests.as_deref() else { return 0 };
        match b {
            B::Quest32CheckWussieBarricade => {
                let Some(man) = self.arg_unit(args, 0) else { return 0 };
                return i32::from(a5q2::check_wussie_barricade(q, self.ctx.u(man).guid));
            }
            B::Quest32IncrementWussieKillCount => {
                let Some(man) = self.arg_unit(args, 0) else { return 0 };
                let guid = self.ctx.u(man).guid;
                self.ctx.st.with_quests(|q, _| a5q2::increment_wussie_kill_count(q, guid));
            }
            B::Quest32OnBarricadeDestroyed => {
                let (Some(player), Some(man)) = (self.arg_unit(args, 0), self.arg_unit(args, 1)) else { return 0 };
                let Some(index) = q.find(int::RESCUE) else { return 0 };
                let data = &q.list[index].sp.a5q2;
                let man = self.st().quest_target(man);
                if a5q2::find_group(data, man.guid).is_some_and(|group| !data.group_complete[group]) {
                    let player = self.ctx.u(player).guid;
                    self.ctx.st.ai.barricade_checks.push((player, man));
                }
            }
            B::Quest32OnWussieAllPrisonersFreed => {
                self.ctx.st.with_quests(|q, _| a5q2::on_all_prisoners_freed(q));
            }
            _ => unreachable!(),
        }
        0
    }
}
