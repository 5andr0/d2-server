//! Anya's rescue and Nihlathak's quest updates during monster AI.

use super::{AiView, B, UnitId};
use crate::egress::frame::Game;
use crate::monster::{ai_npc::CMD_QUEST_PHASE, live::Area};
use crate::quest::{Target, a5q3, a5q4, int};
use crate::world::{act45_live::run_with_world_seeds, generated::World};

/// Monster decisions have the area but no world. Keep the position from the think and
/// resolve creations with the Act V world in the same frame, before quest timers run.
pub(super) enum Action {
    RiverPortal { unit: UnitId, near: Target, attempts: i32 },
    Rescue,
    TemplePortal(Target),
}

impl AiView<'_, '_> {
    pub(super) fn anya_coords(&self, args: &[i32]) -> (i32, [i32; 2]) {
        if let Some(unit) = self.arg_unit(args, 0)
            && let Some(q) = self.st().quests.as_deref()
            && let Some((x, y)) = a5q3::anya_or_portal_coords(q, self.st().quest_target(unit))
        {
            return (1, [x, y]);
        }
        (0, [0, 0])
    }

    pub(super) fn anya_quest(&mut self, b: B, args: &[i32]) -> i32 {
        let Some(q) = self.st().quests.as_deref() else { return 0 };
        match b {
            B::Quest33IsFrozenAnyaAlive => return i32::from(a5q3::is_frozen_anya_alive(q)),
            B::Quest33OnNpcNotifyPlayers => {
                self.ctx.st.with_quests(|q, _| a5q3::on_npc_notify_players(q));
            }
            B::Quest34OnNihlathakAI => {
                self.ctx.st.with_quests(|q, _| a5q4::on_nihlathak_ai(q));
            }
            B::Quest33StoreAnyaPosition => {
                let Some(unit) = self.arg_unit(args, 0) else { return 0 };
                let anya = self.st().quest_target(unit);
                return self.ctx.st.with_quests(|q, _| i32::from(a5q3::store_anya_position(q, anya))).unwrap_or(0);
            }
            B::Quest33SpawnPortalNearAnya => {
                let Some(unit) = self.arg_unit(args, 0) else { return 0 };
                let Some(index) = q.find(int::PRISON_OF_ICE) else { return 0 };
                let data = &q.list[index].sp.a5q3;
                if data.anya_portal_created {
                    return 1;
                }
                if data.anya_state == 0 {
                    return 0;
                }
                let mut near = self.st().quest_target(unit);
                let (x, y) = data.anya_position;
                near.room = self.st().map.find_better_nearby_room(near.room.map(|r| r as usize), x, y).map(|r| r as u32);
                let ai = &mut self.ctx.st.ai;
                let attempts = ai.find_cmd_index(unit, CMD_QUEST_PHASE).map_or(0, |i| ai.cmds[&unit].0[i][4]);
                ai.anya_actions.push(Action::RiverPortal { unit, near, attempts });
            }
            B::Quest33StartAnyaRescuePhase => self.ctx.st.ai.anya_actions.push(Action::Rescue),
            B::Quest34NpcSpawnPortalInAct5 => {
                if q.find(int::BETRAYAL).is_some_and(|i| q.list[i].sp.a5q4.halls_of_pain_waypoint)
                    && let Some(unit) = self.arg_unit(args, 0)
                {
                    let anya = self.st().quest_target(unit);
                    self.ctx.st.ai.anya_actions.push(Action::TemplePortal(anya));
                }
            }
            _ => unreachable!(),
        }
        0
    }
}

impl Area {
    pub(in crate::monster::live) fn anya_river_portal_pending(&self) -> bool {
        self.st.ai.anya_actions.iter().any(|a| matches!(a, Action::RiverPortal { .. }))
    }

    /// Only the river portal uses the world's object queue alone. Creating the town
    /// NPC needs the unit timers back from the monster dispatcher.
    pub(crate) fn resolve_anya_river_portal(&mut self, world: &mut World<'_>, game: &mut Game) {
        let actions = self.st.ai.anya_actions.extract_if(.., |a| matches!(a, Action::RiverPortal { .. })).collect();
        self.apply_anya_actions(world, game, actions);
    }

    pub(crate) fn resolve_anya_actions(&mut self, world: &mut World<'_>, game: &mut Game) {
        let actions = std::mem::take(&mut self.st.ai.anya_actions);
        self.apply_anya_actions(world, game, actions);
    }

    fn apply_anya_actions(&mut self, world: &mut World<'_>, game: &mut Game, actions: Vec<Action>) {
        if actions.is_empty() {
            return;
        }
        // Earlier requests may belong to another act. Only apply the new ones here.
        let Some(mut pending) = self.quests_mut().map(crate::quest::session::take_requests) else { return };
        run_with_world_seeds(world, self, game, |q, seeds| {
            for action in actions {
                match action {
                    Action::RiverPortal { unit, near, attempts } => {
                        // Success and failure both wait 20 frames. The think took the retry
                        // branch while waiting for the GUID. Only success changes its phase.
                        if seeds.area.st.units.get(unit as usize).is_some_and(|u| u.guid == near.guid)
                            && a5q3::spawn_portal_near_anya(q, near, seeds)
                            && let Some(i) = seeds.area.st.ai.find_cmd_index(unit, CMD_QUEST_PHASE)
                        {
                            let phase = &mut seeds.area.st.ai.cmds.get_mut(&unit).expect("quest command").0[i];
                            phase[3] = 2;
                            phase[4] = attempts;
                        }
                    }
                    Action::Rescue => a5q3::start_anya_rescue_phase(q, seeds),
                    Action::TemplePortal(anya) => a5q4::npc_spawn_portal_in_act5(q, anya, seeds),
                }
            }
        });
        if let Some(q) = self.quests_mut() {
            pending.append(&mut q.requests);
            q.requests = pending;
        }
    }
}
