// SPDX-License-Identifier: AGPL-3.0-or-later
//! Admission in two steps: a joiner is staged in the world, and only a committed joiner exists for the others.

use std::{collections::BTreeMap, io, sync::Arc};

use d2_save::d2r::D2rSave;
use d2_tables::TxtSaveTables;

use super::{LiveWorld, shared_stash};
use crate::{
    egress::queue::PacketQueue,
    multi_peer::Peer,
    quest::{Quests, Request},
};

/// A staged joiner: what the commit still owes, and what the others had before.
pub(super) struct Joining {
    peer: Peer,
    index: usize,
    pub(super) enters: (i32, u8),
    pub(super) hireling: Option<u32>,
    pub(super) golem: Option<u32>,
    pub(super) requests: Vec<Request>,
    pub(super) oversized_item: bool,
    pub(super) stash_source: Option<(Arc<TxtSaveTables>, Arc<D2rSave>)>,
    /// The act that was installed for this joiner.
    pub(super) installed_act: Option<u8>,
    queues: Vec<PacketQueue>,
    direct: Vec<(usize, Vec<u8>)>,
    deleted: Vec<(Option<u32>, u8, u32)>,
    replenish_timers: BTreeMap<u32, u32>,
    quests: Option<Quests>,
}

impl LiveWorld {
    /// Note the state a rejection goes back to. Nothing is sent between staging and its end.
    pub(super) fn begin_joining(&mut self, peer: Peer) {
        let loot = self.area.st.loot.as_ref().expect("the live area has items");
        self.joining = Some(Joining {
            peer,
            index: self.game.clients.len(),
            enters: (0, 0),
            hireling: None,
            golem: None,
            requests: Vec::new(),
            oversized_item: false,
            stash_source: None,
            installed_act: None,
            queues: self.game.clients.iter().map(|client| client.queue.clone()).collect(),
            direct: self.area.st.combat.direct.clone(),
            deleted: loot.deleted.clone(),
            replenish_timers: loot.replenish_timers.clone(),
            quests: self.area.quests().cloned(),
        });
    }

    pub(super) fn staged(&mut self) -> &mut Joining {
        self.joining.as_mut().expect("a joiner is staged")
    }

    /// Let a staged joiner into the game: everything the other players or the shared game notice.
    pub fn commit_admit(&mut self, peer: Peer) -> io::Result<()> {
        let index = self.index(peer);
        let (Some(joining), Some(index)) = (self.joining.take_if(|joining| joining.peer == peer), index) else {
            return Err(io::Error::other("live world committed a player it did not stage"));
        };
        let (level, act) = joining.enters;
        crate::mod_hooks::dispatch_world_enter(level as u32, act, self.difficulty);
        // Other clients first see the player during the next frame's room pass, if the new unit is
        // visible to them.
        let applied = self.apply_quest_requests(joining.requests);
        if joining.oversized_item {
            self.kick(index, "a carried item of its save exceeds the item message size");
        }
        applied?;
        // Wait for successful placement before a creator can unlock the game. Room
        // population runs during the next frame, after this initial selection.
        self.refresh_terror_zone(Some(index))?;
        self.notify_difficulty_scaling_on_join(index);
        // Only a new admission can reset a fight in progress. Returning to
        // the summit through a portal or joining a finished game preserves it.
        if self.area.st.rules.native_d2r && !self.area.st.colossal.living.is_empty()
            && let Some(act) = self.acts[4].as_mut()
            && self.area.with_ctx(|ctx| ctx.reset_colossal_fight())
        {
            act.world.reset_colossal_objects(&mut self.area, &mut self.game);
        }
        if let Some((tables, save)) = joining.stash_source {
            let source = shared_stash::Source { tables, save, original: self.save_state(peer) };
            self.slots[index].as_mut().expect("admitted player").stash_source = Some(Box::new(source));
        }
        self.bind_host_seat(self.game.clients[index].guid);
        Ok(())
    }

    /// Take back a staged joiner whose save was refused. Nobody else notices; a committed player is left alone.
    pub fn turn_away(&mut self, peer: Peer) {
        let Some(joining) = self.joining.take_if(|joining| joining.peer == peer) else { return };
        let index = joining.index;
        if self.index(peer).is_some() {
            self.area.discard_joining_pets(index, joining.hireling);
            self.vacate(index);
        }
        let loot = self.area.st.loot.as_mut().expect("the live area has items");
        loot.forget_owner(index);
        if let Some(golem) = joining.golem {
            loot.discard_unplaced_item(golem);
        }
        loot.deleted = joining.deleted;
        loot.replenish_timers = joining.replenish_timers;
        self.area.st.combat.direct = joining.direct;
        for (client, queue) in self.game.clients.iter_mut().zip(joining.queues) {
            client.queue = queue;
        }
        if let (Some(quests), Some(before)) = (self.area.quests_mut(), joining.quests) {
            quests.take_back_join(before);
        }
        if let Some(act) = joining.installed_act {
            self.restart_environment(act);
        }
    }
}
