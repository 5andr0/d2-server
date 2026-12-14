//! One already-saved ordinary object for the prepared hosted room. The host
//! supplies room realization, admitted frame labels, exact viewers and egress.
//! Population consumes the record and uses the same slot-5 callback as the
//! unhosted retirement world.

use d2_gs::d2gs_messages::ServerMessage;

use super::{
    ACT, CLASS, Error, ObjectRecord, ObjectState, ObjectTimer, Seed,
    object::{DO_UPDATE, LINKED_UPDATE, Objects, SEED_SET},
    restore_object, visibility,
};

pub struct PreparedHealthShrine {
    objects: Objects,
    room_start: [i32; 2],
}

impl PreparedHealthShrine {
    /// Start with the used-mode archive of a plain class-77 object. Room starts
    /// are world subtiles. A zero archived deadline has no reset registration.
    pub fn from_archive(
        level: u8,
        room_start: [i32; 2],
        position: [u16; 2],
        previous_guid: u32,
        seed: Seed,
        saved_frame: i32,
        deadline: i32,
    ) -> Option<Self> {
        if saved_frame <= 0 || deadline < 0 || (deadline != 0 && deadline <= saved_frame) {
            return None;
        }
        let mut objects = Objects::new(previous_guid, seed, level);
        let deadline = deadline as u32;
        objects.records.insert(
            (ACT, room_start),
            ObjectRecord {
                class_id: CLASS,
                position: position.map(i32::from),
                mode: 2,
                flags: 0x0300_0002,
                flags_ex: 0x0600_0000,
                saved_frame,
                identity_or_high: deadline >> 16,
                spark_or_low: deadline & 0xffff,
                shrine_id: 2,
                drop_code: 0,
            },
        );
        Some(Self {
            objects,
            room_start,
        })
    }

    /// Populate as soon as the saved object has a realized neighborhood.
    /// Once live, its timer advances independently of room visibility.
    pub fn begin_frame(&mut self, frame: i32, realized: bool) -> Result<bool, Error> {
        if frame == self.objects.frame {
            return Ok(false);
        }
        if frame < self.objects.frame {
            return Err(Error::InvalidFrame);
        }
        let restore = self
            .record()
            .is_some_and(|r| realized && frame > r.saved_frame);
        if restore
            && frame == i32::MAX
            && self
                .record()
                .is_some_and(|r| r.identity_or_high != 0 || r.spark_or_low != 0)
        {
            return Err(Error::Timer(crate::unit_timers::TimerError::FrameOverflow));
        }
        self.objects.frame = frame;
        if restore {
            let record = self
                .objects
                .records
                .remove(&(ACT, self.room_start))
                .unwrap();
            restore_object(record, frame, &mut self.objects);
        }
        {
            let (queue, invoke) = self.objects.dispatch_parts(frame);
            queue.dispatch(frame, invoke).map_err(Error::Timer)?;
        }
        Ok(self
            .live()
            .is_some_and(|s| s.flags & (LINKED_UPDATE | DO_UPDATE) == (LINKED_UPDATE | DO_UPDATE)))
    }

    /// The caller has visited both ready seats and retained any output still
    /// owed to exact connections. All viewers use the same dirty-act latch.
    pub fn finish_clients(&mut self) {
        self.objects.clear_update_flags();
    }

    pub fn live(&self) -> Option<&ObjectState> {
        self.objects.live.as_ref().map(|s| &s.state)
    }

    pub fn record(&self) -> Option<&ObjectRecord> {
        self.objects.records.get(&(ACT, self.room_start))
    }

    pub fn timers(&self, guid: u32) -> Vec<ObjectTimer> {
        self.objects.timers_for(guid)
    }
    pub fn last_reset(&self) -> Option<(u32, i32)> {
        self.objects.last_reset
    }
    pub fn reset_count(&self) -> u32 {
        self.objects.reset_count
    }
    pub fn activator(&self) -> Option<u32> {
        self.objects.live.as_ref()?.activator
    }

    pub fn assignment(&self) -> Option<ServerMessage> {
        self.live().map(visibility::assignment)
    }

    pub fn newly_linked(&self) -> bool {
        self.live()
            .is_some_and(|s| s.flags & SEED_SET != 0 && s.flags & LINKED_UPDATE != 0)
    }

    pub fn state_message(&self) -> Option<ServerMessage> {
        self.live().map(visibility::state_message)
    }
}
