//! Quest NPC movement and scripted removal during a live AI decision.

use super::{AiView, B, LiveObject, State, UNIT_MONSTER};
use crate::egress::frame::Game;
use crate::monster::{ai_act5::OBJECT_BAAL_PORTAL, live::Area};
use crate::quest::{Request, Spawn, Target, hooks, session::take_requests};
use crate::world::{act45_live::run_with_world_seeds, generated::World};

impl State {
    pub(crate) fn begin_cain_rescue(&mut self) {
        if self.quests.as_deref_mut().is_some_and(hooks::begin_tristram_rescue) {
            self.ai.initialize_tristram = true;
        }
    }
}

impl Area {
    /// Link the cage during Cain's decision. Leave other acts' requests in queue order.
    pub(crate) fn resolve_cain_cage(&mut self, world: &mut World<'_>, game: &mut Game) {
        let Some(room) = self.st.ai.cain_cage_room.take() else { return };
        let Some(q) = self.quests_mut() else { return };
        let Some(index) = q.requests.iter().rposition(|request| matches!(
            request, Request::Spawn(Spawn::Object { class: 0xBD, room: Some(r), .. }) if *r == room
        )) else { return };
        let request = q.requests.remove(index);
        if !crate::world::act45_live::apply_act45_quest_request(world, self, game, &request).unwrap_or(false)
            && let Some(q) = self.quests_mut()
        {
            q.requests.insert(index, request);
        }
    }

    /// Population carries the persistence flag. Give the live NPC both unit flags before
    /// the quest records his ID and looks up the cell for his cage.
    pub(crate) fn initialize_town_cain(&mut self, guid: u32) -> Option<Target> {
        const INITIALIZED: u32 = 0x0100_0000;
        const RESURRECT: u32 = 0x0200_0000;
        let id = self.with_ctx(|ctx| ctx.find_monster(guid))?;
        super::set_unit_flag_bits(&mut self.st, id, INITIALIZED | RESURRECT);
        Some(self.st.quest_target(id))
    }

    /// Finish the rescue before quest timers. Both the town spawn and the cage need their
    /// actual GUIDs in the same callback. Keep unrelated requests for their own acts.
    pub(crate) fn resolve_cain_rescue(&mut self, world: &mut World<'_>, game: &mut Game) {
        if !std::mem::take(&mut self.st.ai.initialize_tristram) {
            return;
        }
        let Some(mut pending) = self.quests_mut().map(take_requests) else { return };
        run_with_world_seeds(world, self, game, |q, seeds| hooks::place_town_cain_and_cage(q, seeds));
        if let Some(q) = self.quests_mut() {
            pending.append(&mut q.requests);
            q.requests = pending;
        }
    }

    /// Replace the Act V portal snapshot when rooms change, including when the Throne unloads.
    pub(crate) fn sync_baal_portals(&mut self, world: &World<'_>) {
        self.st.ai.objects.retain(|o| o.class != OBJECT_BAAL_PORTAL);
        for object in world.objects.iter().filter(|o| o.class == OBJECT_BAAL_PORTAL) {
            self.add_object(LiveObject {
                guid: object.guid,
                class: object.class,
                pos: (object.position[0], object.position[1]),
                size_x: object.shape.size[0],
                footprint: object.path_footprint(),
                room: Some(world.global_room(object.room) as u32),
                mode: u32::from(object.mode),
                is_door: false,
                monster_ok: false,
            });
        }
    }
}

impl AiView<'_, '_> {
    pub(super) fn departure(&mut self, b: B, args: &[i32]) {
        // The room delete names the thinking monster by type and GUID, before it unlinks.
        if b == B::AllocDrlgDelete {
            let u = self.ctx.u(self.unit);
            if let Some(room) = u.room
                && u.kind == UNIT_MONSTER
                && args == [room as i32, UNIT_MONSTER as i32, u.guid as i32]
            {
                self.ctx.alloc_drlg_delete(self.unit);
            }
            return;
        }
        let Some(id) = self.arg_unit(args, 0) else { return };
        let st = &mut *self.ctx.st;
        let u = &st.units[id as usize];
        if u.kind != UNIT_MONSTER {
            return;
        }
        match b {
            B::ZeroPathPointsSize => {
                // Dialogue also stops a walk without releasing the path.
                if let Some(path) = st.units[id as usize].path.dynamic.as_mut() {
                    path.zero_path_points_size();
                }
            }
            B::RemoveCollisionVector => {
                if let Some(path) = u.path.dynamic.as_ref() {
                    let class = &st.rules_for(u).class;
                    let (sx, sy) = (u32::from(class.size_x), u32::from(class.size_y));
                    st.map.remove_vector(path.room, u.pos.0, u.pos.1, sx, sy, path.collision_flag);
                }
            }
            B::RemoveUnitFromRoom => {
                // The departure already cleared its collision rectangle. Unlink the
                // path too so freeing the unit cannot clear a second footprint.
                let unit = &mut st.units[id as usize];
                unit.room = None;
                if let Some(path) = unit.path.dynamic.as_mut() {
                    path.room = None;
                }
            }
            B::FreeServerUnit => {
                let key = st.quest_target(id).unit();
                if let Some(q) = st.quests.as_mut() {
                    q.units.remove(&key);
                    q.attached.remove(&key);
                }
                self.ctx.free_unit_nodes(id);
                // The shared room delete already handles visibility. No death or pet packets.
                self.ctx.free_server_unit(id);
            }
            _ => unreachable!(),
        }
    }
}
