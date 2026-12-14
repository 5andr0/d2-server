//! Advance one admitted owner's world in frame order. Update act environments, initialize rooms,
//! dispatch object timers, send room updates and clear unit update flags.
//!
//! Each connection starts a fresh game from the act bootstrap (0x03) and its environment report
//! (0x53). The game ends when its only owner leaves.

use crate::{
    act_environment::{ActEnvironment, TimeOfDay},
    object_timers::hosted::{HostedObjects, ObjectClass, RoomPlayer},
};
use d2_gs::d2gs_messages::{ServerMessage, s2c};

use crate::seed::Seed;

/// Player width in subtiles.
const PLAYER_SIZE_X: i32 = 2;
/// The hosted owner remains alive and in neutral mode.
const PLAYER_NEUTRAL: i32 = 1;

/// An authored preset object in the owner's prepared town room.
#[derive(Clone, Copy, Debug)]
pub(super) struct PreparedObjectSpec {
    pub(super) position: [i32; 2],
    pub(super) unit_id: u32,
    pub(super) class: ObjectClass,
    pub(super) mode: i32,
}

pub(super) struct HostedWorld {
    /// Act occupied by the client.
    act: u8,
    environments: [Option<ActEnvironment>; 5],
    objects: HostedObjects<Seed>,
    unit_ids: Vec<u32>,
}

impl HostedWorld {
    /// Start the world from the bootstrap's 0x03 and 0x53. The object-control stream is the
    /// 0x03 object seed's `(seed, 666)` fork. Returns `None` without an act bootstrap.
    pub(super) fn from_bootstrap(
        packets: &[ServerMessage],
        objects: &[PreparedObjectSpec],
    ) -> Option<Self> {
        let load = packets.iter().find_map(|message| match message {
            ServerMessage::LoadAct(load) => Some(load),
            _ => None,
        })?;
        let report = packets.iter().find_map(|message| match message {
            ServerMessage::ActTimer(timer) => Some(timer),
            _ => None,
        })?;
        let environment = ActEnvironment::from_report(TimeOfDay {
            cycle_index: report.index,
            ticks: report.ticks,
            eclipse: report.eclipse != 0,
        })?;
        let act = load.act;
        let mut environments = [None; 5];
        *environments.get_mut(usize::from(act))? = Some(environment);
        // Prepared rooms are the starting town, where counter-attack damage returns early.
        let mut hosted = HostedObjects::new(Seed::from_initial(load.object_seed), true);
        for spec in objects {
            hosted
                .place(spec.class, spec.position, spec.mode)
                .expect("configuration validated the prepared object");
        }
        Some(Self {
            act,
            environments,
            objects: hosted,
            unit_ids: objects.iter().rev().map(|spec| spec.unit_id).collect(),
        })
    }

    /// One frame. `owner_ready` is the client's state 4 at frame start; the returned
    /// packets go to the client after this frame's LoadComplete, if any.
    pub(super) fn advance(
        &mut self,
        frame: u32,
        owner_ready: bool,
        owner: Option<(u32, [i32; 2])>,
    ) -> Vec<ServerMessage> {
        let mut out = Vec::new();
        let act = self.act;
        crate::act_environment::update_act_environments(
            &mut self.environments,
            &[crate::act_environment::EnvironmentClient {
                peer: (),
                controlled: owner.is_some(),
                connection_state: if owner_ready { 4 } else { 3 },
                act,
            }],
            |effect| {
                // Item-state changes refresh stats. This host omits the corresponding inventory
                // messages.
                if let crate::act_environment::EnvironmentEffect::SendTimeOfDay {
                    time_of_day,
                    ..
                } = effect
                {
                    out.push(ServerMessage::ActTimer(s2c::ActTimer {
                        index: time_of_day.cycle_index,
                        ticks: time_of_day.ticks,
                        eclipse: u8::from(time_of_day.eclipse),
                    }));
                }
            },
        );
        let frame = frame as i32;
        if self.objects.has_pending() {
            let unit_ids = &mut self.unit_ids;
            self.objects
                .create_pending(frame, || unit_ids.pop().expect("one id per object"))
                .expect("hosted object deadlines stay in the signed frame range");
        }
        let period = self.environments[0].map_or(0, |environment| environment.period);
        let players: Vec<RoomPlayer> = owner
            .map(|(guid, position)| RoomPlayer {
                guid,
                position,
                size_x: PLAYER_SIZE_X,
                mode: PLAYER_NEUTRAL,
            })
            .into_iter()
            .collect();
        self.objects
            .dispatch(frame, period, &players)
            .expect("hosted object deadlines stay in the signed frame range");
        // The single prepared room is always in the client's view.
        self.objects.egress(&mut out);
        self.objects.clear_update_data();
        out
    }
}
