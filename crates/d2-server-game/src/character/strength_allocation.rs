use super::{
    CharacterAdmission, CharacterSnapshot, ClientMessage, CountedCharacterSections,
    PreparedOwnerRoom, QueuedMessageBudget, STRENGTH_STAT, SavedStatSchema, ServerMessage,
    authored_reward_attribute, io, replace_parameterless_stat,
};

pub(super) const STAT_POINTS: u32 = 4;

impl PreparedOwnerRoom {
    pub(super) fn supports_strength_allocation(&self) -> bool {
        self.prepared.single_room_neighborhood
            && self.prepared.act.is_some()
            && self.encounter_spec.is_none()
            && self.owner_alignment.is_none()
            && self.level_link.is_none()
            && self.idle_experience.is_none()
            && self.idle_status_delay.is_none()
            && self.life_recurrence.is_none()
            && !self.prepared_equipped_root
    }
}

impl CharacterAdmission {
    pub(crate) fn configure_prepared_strength_allocation(&mut self) -> io::Result<()> {
        if self.initialized_from_template {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "strength allocation requires an existing character save",
            ));
        }
        let writable = self
            .snapshot
            .as_ref()
            .is_some_and(CharacterSnapshot::accepts_changes);
        let room = self.owner_room.as_mut().filter(|room| {
            writable && self.slot.player.is_none() && room.supports_strength_allocation()
        });
        let Some(room) = room else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "strength allocation requires an unloaded scalar character, writable snapshot, and a plain prepared single room with act",
            ));
        };
        room.strength_allocation_enabled = true;
        Ok(())
    }
}

/// The two authoritative layer-zero words owned by this loaded placement.
#[derive(Clone, Copy)]
pub(super) struct StrengthAllocation {
    points: u32,
    strength: u32,
    maximum: u32,
    changed: bool,
}

impl StrengthAllocation {
    pub(super) fn from_save(
        sections: &CountedCharacterSections<'_>,
        schema: &SavedStatSchema,
    ) -> Option<Self> {
        if !schema.can_allocate_authored_strength() {
            return None;
        }
        let [first, second] = sections.stats.as_slice() else {
            return None;
        };
        let strength_id = u32::from(STRENGTH_STAT);
        let (strength, points) = if first.id == strength_id {
            (first, second)
        } else {
            (second, first)
        };
        if strength.id != strength_id
            || points.id != STAT_POINTS
            || strength.param != 0
            || points.param != 0
        {
            return None;
        }
        // Both admitted widths are in 1..=31. Keep the two existing save slots representable.
        let (bits, _) = schema.widths(strength_id)?;
        Some(Self {
            points: points.value,
            strength: strength.value,
            maximum: (1u32 << bits) - 1,
            changed: false,
        })
    }

    pub(super) fn changed(&self) -> bool {
        self.changed
    }

    pub(super) fn advance(&mut self, commands: &[ClientMessage], replies: &mut Vec<ServerMessage>) {
        let mut next = *self;
        for command in commands {
            if next.points == 0 || next.strength == next.maximum {
                break;
            }
            // Low byte selects strength. High byte is the requested count minus one.
            if matches!(command, ClientMessage::StatPoint(point) if point.stat == 0) {
                next.points -= 1;
                next.strength += 1;
            }
        }
        if next.points == self.points {
            return;
        }

        // Changed layer-zero keys are deduplicated and flushed in ascending stat ID.
        let updates = [
            authored_reward_attribute(STRENGTH_STAT, next.strength),
            authored_reward_attribute(STAT_POINTS as u8, next.points),
        ];
        if QueuedMessageBudget::default()
            .try_append(replies.iter().chain(&updates))
            .is_ok()
        {
            next.changed = true;
            *self = next;
            replies.extend(updates);
        }
    }

    pub(super) fn write(self, draft: &mut [u8], schema: &SavedStatSchema) -> io::Result<()> {
        for (id, value) in [
            (STAT_POINTS, self.points),
            (u32::from(STRENGTH_STAT), self.strength),
        ] {
            replace_parameterless_stat(draft, id, value, |id| schema.widths(id))
                .map_err(|detail| io::Error::new(io::ErrorKind::InvalidData, detail))?;
        }
        Ok(())
    }
}
