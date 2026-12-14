//! Quest destinations and the Dark Wanderer's portal trigger.

use super::{AiView, UnitId};
use crate::quest::{a3q3, a3q7};

impl AiView<'_, '_> {
    pub(super) fn serpent_location(&self) -> (i32, [i32; 2]) {
        match self.st().quests.as_deref().and_then(a3q3::serpent_location) {
            Some((x, y)) => (1, [x, y]),
            None => (0, [0, 0]),
        }
    }

    pub(super) fn wanderer_destination(&mut self, unit: UnitId) -> Option<(i32, i32)> {
        let wanderer = self.st().quest_target(self.live(unit)?);
        self.ctx.st.with_quests(|quests, st| a3q7::spawn_coords(quests, wanderer, st))?
    }

    pub(super) fn start_wanderer_timer(&mut self, args: &[i32]) {
        let Some(unit) = self.arg_unit(args, 0) else { return };
        let wanderer = self.st().quest_target(unit);
        self.ctx.st.with_quests(|quests, _| a3q7::start_portal_timer(quests, wanderer));
    }
}
