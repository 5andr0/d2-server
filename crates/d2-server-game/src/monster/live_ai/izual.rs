use super::{AiView, UNIT_PLAYER, collision_distance, size_x};
use crate::quest::a4q1;

impl AiView<'_, '_> {
    /// Even players who no longer need dialogue can keep the spirit nearby. Departed players
    /// retain a unit slot without a client, and player corpses live in a separate list.
    pub(super) fn izual_can_leave(&self, args: &[i32]) -> bool {
        let st = self.st();
        let (Some(quests), Some(unit)) = (st.quests.as_deref(), self.arg_unit(args, 0)) else { return false };
        let spirit = &st.units[unit as usize];
        let width = size_x(st, spirit);
        let near = st.units.iter().any(|player| {
            player.kind == UNIT_PLAYER && player.client.is_some() && collision_distance(player.pos, size_x(st, player), spirit.pos, width) < 5
        });
        a4q1::check_izual_near_player(quests, near)
    }
}
