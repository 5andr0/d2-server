//! Unit interactions use the same path as coordinate and entity orders. The
//! pending action can change independently of the unit the player is following.

use super::{Area, Destination, FrameState, Game, PathTarget, TargetRef, WalkRequest, Walker, live_world_cmds, pmode, start_path, sync_walker_position};
use crate::item::walk::{self, InteractionMove};

/// An accepted entity order clears the previous interaction even if the new
/// route has no points. Only a moving path needs to follow the target.
pub(super) fn start_entity(
    walker: &mut Walker,
    area: &mut Area,
    game: &mut Game,
    index: usize,
    mode: u32,
    entity: (u8, u32),
    target: PathTarget,
) {
    walk::cancel(&mut area.st, index);
    let unit = TargetRef { kind: live_world_cmds::unit_kind(entity.0), id: entity.1 };
    if start_path(walker, area, game, index, mode, Destination::Unit(unit, target)) {
        walker.entity_target = Some(entity);
    }
}

/// Both a click and an arrival go through the NPC reaction, range and offer checks.
pub(super) fn interact(state: &mut FrameState<'_>, area: &mut Area, game: &mut Game, request: WalkRequest) {
    let index = request.client;
    let expansion = area.st.rules.expansion;
    let (status, movement) = area.interact_or_approach(
        game, index, u32::from(request.unit_type), request.guid, request.to_cursor(),
        |class| state.npc.hire_list(state.npc_seed, expansion, class),
    );
    match movement {
        InteractionMove::Keep => {
            if u32::from(request.unit_type) != crate::monster::ai::UNIT_MONSTER
                && status == Some(crate::item::pickup::Status::Ok)
            {
                area.clear_arrival_protection(index);
            }
        }
        InteractionMove::Stop => {
            area.clear_arrival_protection(index);
            // Let the movement callback enter idle and publish the stop.
            if let Some(slot) = state.slots[index].as_mut() {
                slot.walker.path.zero_path_points_size();
            }
        }
        InteractionMove::Approach(order) => {
            let act = state.client_act(index);
            let world = &state.act_slot(act).world;
            if let Some(target) = live_world_cmds::resolve_entity_target(world, area, order.unit_type, order.guid)
                && area.interaction_move_gate(index)
            {
                area.clear_arrival_protection(index);
                // A teleport or knockback can have changed cells. Otherwise retain
                // the entire dynamic path, including the fractional origin.
                sync_walker_position(state, area, game, index);
                let Some(slot) = state.slots[index].as_mut() else { return };
                start_entity(&mut slot.walker, area, game, index, pmode::RUN, (order.unit_type, order.guid), target);
                // A retry can replace a stop already staged for this frame.
                if game.clients[index].mode_message.take().is_some() {
                    game.clients[index].mode_near_target = None;
                    if slot.walker.moving.is_some() {
                        let world = &state.acts[usize::from(act)].as_ref().expect("act slot loaded").world;
                        slot.walker.stage_mode(index, world, area, game);
                    }
                }
            }
            // Store the choice even if a cursor item or animation prevented the turn.
            area.st.pending_interacts.insert(index, order);
        }
    }
}
