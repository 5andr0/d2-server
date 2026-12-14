use std::{
    fmt,
    num::{NonZeroU32, NonZeroU64},
};

use d2_gs::monsters::Life128;

mod unit_timers;

use unit_timers::UnitTimers;

/// A challenge actor and its initially bound target.
#[derive(Clone, Copy, Debug)]
pub(super) struct EncounterConfig {
    pub(super) actor_position: [i32; 2],
    pub(super) target_position: [i32; 2],
    pub(super) actor_health: NonZeroU32,
    pub(super) first_action_frame: u64,
    pub(super) action_period: NonZeroU64,
    pub(super) action_radius: u32,
    pub(super) seed: u64,
}

/// Authored damage, reach and recovery for the bound owner's melee strike.
#[derive(Clone, Copy, Debug)]
pub(super) struct OwnerStrikeConfig {
    pub(super) damage: NonZeroU32,
    pub(super) radius: u32,
    pub(super) recovery: NonZeroU64,
}

/// Commands accepted by the owning room for the actor's current target.
#[derive(Clone, Copy, Debug)]
pub(super) enum EncounterCommand {
    MoveTarget([i32; 2]),
    /// Intent from the bound owner. The room submits any committed movement first.
    StrikeActor,
    #[cfg(test)]
    DamageActor(NonZeroU32),
    TargetLeft,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct EncounterStep {
    pub(super) actor_health: u32,
    /// The room applies this damage to its bound target and owns that target's health.
    pub(super) damage_to_target: Option<u32>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum EncounterAdvanceError {
    NonIncreasingFrame,
    DeadlineOverflow,
}

impl fmt::Display for EncounterAdvanceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NonIncreasingFrame => formatter.write_str("encounter frames must increase"),
            Self::DeadlineOverflow => {
                formatter.write_str("encounter action deadline exceeds the frame range")
            }
        }
    }
}

impl std::error::Error for EncounterAdvanceError {}

#[derive(Debug, PartialEq, Eq)]
enum ActorTimer {
    Action,
}

#[derive(Debug)]
pub(super) struct Encounter {
    actor_position: [i32; 2],
    target_position: [i32; 2],
    actor_health: u32,
    actor_max_health: NonZeroU32,
    action_period: NonZeroU64,
    action_radius: u32,
    seed: u64,
    last_frame: Option<u64>,
    timers: UnitTimers<ActorTimer>,
    owner_strike: Option<OwnerStrikeConfig>,
    last_owner_strike: Option<u64>,
}

impl Encounter {
    pub(super) fn new(config: EncounterConfig) -> Self {
        let mut timers = UnitTimers::new();
        timers.schedule(config.first_action_frame, ActorTimer::Action);
        Self {
            actor_position: config.actor_position,
            target_position: config.target_position,
            actor_health: config.actor_health.get(),
            actor_max_health: config.actor_health,
            action_period: config.action_period,
            action_radius: config.action_radius,
            seed: config.seed,
            last_frame: None,
            timers,
            owner_strike: None,
            last_owner_strike: None,
        }
    }

    pub(super) fn new_with_owner_strike(
        config: EncounterConfig,
        strike: OwnerStrikeConfig,
    ) -> Self {
        Self {
            owner_strike: Some(strike),
            ..Self::new(config)
        }
    }

    pub(super) fn set_actor_position(&mut self, position: [i32; 2]) {
        self.actor_position = position;
    }

    pub(super) fn actor_health(&self) -> u32 {
        self.actor_health
    }

    /// Project committed authored health onto the wire scale. A living actor has at
    /// least one unit on the wire, even when integer scaling would round down to zero.
    pub(super) fn actor_life(&self) -> Life128 {
        let maximum = self.actor_max_health.get();
        let remaining = self.actor_health.min(maximum);
        if remaining == 0 {
            return Life128(0);
        }
        let scaled = u64::from(remaining) * 128 / u64::from(maximum);
        Life128(scaled.max(1) as u8)
    }

    /// The room submits accepted commands in order for one increasing game frame.
    /// Defeat or departure ends the encounter and discards later commands.
    /// A due attempt re-arms from this frame, including when the target is out of range.
    /// Skipped frames produce at most one attempt. Rejected frames leave state intact.
    pub(super) fn advance(
        &mut self,
        frame: u64,
        commands: &[EncounterCommand],
    ) -> Result<EncounterStep, EncounterAdvanceError> {
        if self
            .last_frame
            .is_some_and(|last_frame| frame <= last_frame)
        {
            return Err(EncounterAdvanceError::NonIncreasingFrame);
        }

        let mut target_position = self.target_position;
        let mut actor_health = self.actor_health;
        let mut action_deadline = self.timers.next_deadline();
        let mut last_owner_strike = self.last_owner_strike;
        for &command in commands {
            if action_deadline.is_none() {
                break;
            }
            let damage_to_actor = match command {
                EncounterCommand::MoveTarget(position) => {
                    target_position = position;
                    None
                }
                EncounterCommand::StrikeActor => match self.owner_strike {
                    Some(strike)
                        if last_owner_strike
                            .is_none_or(|last| frame - last >= strike.recovery.get())
                            && subtile_distance(self.actor_position, target_position)
                                <= u64::from(strike.radius) =>
                    {
                        last_owner_strike = Some(frame);
                        Some(strike.damage)
                    }
                    _ => None,
                },
                #[cfg(test)]
                EncounterCommand::DamageActor(damage) => Some(damage),
                EncounterCommand::TargetLeft => {
                    action_deadline = None;
                    None
                }
            };
            if let Some(damage) = damage_to_actor {
                actor_health = actor_health.saturating_sub(damage.get());
                if actor_health == 0 {
                    action_deadline = None;
                }
            }
        }

        let mut damage_to_target = None;
        if action_deadline.is_none() {
            self.timers.cancel(&ActorTimer::Action);
        } else if action_deadline.is_some_and(|deadline| frame >= deadline) {
            let next_action = frame
                .checked_add(self.action_period.get())
                .ok_or(EncounterAdvanceError::DeadlineOverflow)?;
            let Some(ActorTimer::Action) = self.timers.pop_due(frame) else {
                unreachable!("the actor action deadline is due");
            };
            self.timers.schedule(next_action, ActorTimer::Action);
            if subtile_distance(self.actor_position, target_position)
                <= u64::from(self.action_radius)
            {
                // A fixed wrapping generator chooses between the two damage values.
                self.seed = self
                    .seed
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                damage_to_target = Some(1 + (self.seed >> 63) as u32);
            }
        }

        self.target_position = target_position;
        self.actor_health = actor_health;
        self.last_frame = Some(frame);
        self.last_owner_strike = last_owner_strike;
        Ok(EncounterStep {
            actor_health,
            damage_to_target,
        })
    }
}

fn subtile_distance([a_x, a_y]: [i32; 2], [b_x, b_y]: [i32; 2]) -> u64 {
    u64::from(a_x.abs_diff(b_x)) + u64::from(a_y.abs_diff(b_y))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(seed: u64) -> EncounterConfig {
        EncounterConfig {
            actor_position: [-2, 1],
            target_position: [1, 1],
            actor_health: NonZeroU32::new(7).unwrap(),
            first_action_frame: 5,
            action_period: NonZeroU64::new(3).unwrap(),
            action_radius: 3,
            seed,
        }
    }

    #[test]
    fn actor_life_projects_committed_health_without_overflow_or_false_zero() {
        for (maximum, damage, expected) in [
            (4, 2, 64),
            (3, 2, 42),
            (u32::MAX, 1, 127),
            (u32::MAX, u32::MAX - 1, 1),
            (4, 4, 0),
        ] {
            let mut actor = Encounter::new(EncounterConfig {
                actor_health: NonZeroU32::new(maximum).unwrap(),
                ..config(0)
            });
            assert_eq!(actor.actor_life(), Life128(128));
            actor
                .advance(
                    0,
                    &[EncounterCommand::DamageActor(
                        NonZeroU32::new(damage).unwrap(),
                    )],
                )
                .unwrap();
            assert_eq!(actor.actor_life(), Life128(expected));
        }
    }

    #[test]
    fn decisions_follow_due_frames_with_fixed_seed_outputs() {
        let mut encounter = Encounter::new(config(0));
        assert_eq!(encounter.advance(4, &[]).unwrap().damage_to_target, None);
        let expected = [(5, 1), (8, 1), (11, 2), (14, 1), (17, 1), (20, 2)];
        for frame in 5..=20 {
            let damage = expected
                .iter()
                .find_map(|&(due, damage)| (frame == due).then_some(damage));
            assert_eq!(
                encounter.advance(frame, &[]).unwrap(),
                EncounterStep {
                    actor_health: 7,
                    damage_to_target: damage,
                }
            );
        }

        let mut different_seed = Encounter::new(config(42));
        assert_eq!(
            different_seed.advance(5, &[]).unwrap().damage_to_target,
            Some(2)
        );
        assert_eq!(
            different_seed.advance(8, &[]).unwrap().damage_to_target,
            Some(1)
        );
    }

    #[test]
    fn commands_take_effect_before_the_same_frame_action() {
        let mut encounter = Encounter::new(config(0));
        let moved_out = EncounterCommand::MoveTarget([i32::MIN, i32::MAX]);
        assert_eq!(
            encounter.advance(5, &[moved_out]).unwrap().damage_to_target,
            None
        );
        assert_eq!(encounter.seed, 0);
        assert_eq!(encounter.timers.next_deadline(), Some(8));

        let hit_actor = EncounterCommand::DamageActor(NonZeroU32::new(1).unwrap());
        let moved_to_edge = EncounterCommand::MoveTarget([0, 2]);
        assert_eq!(
            encounter.advance(8, &[hit_actor, moved_to_edge]).unwrap(),
            EncounterStep {
                actor_health: 6,
                damage_to_target: Some(1),
            }
        );

        let lethal = EncounterCommand::DamageActor(NonZeroU32::new(9).unwrap());
        assert_eq!(
            encounter.advance(11, &[lethal]).unwrap(),
            EncounterStep {
                actor_health: 0,
                damage_to_target: None,
            }
        );
        assert_eq!(encounter.timers.next_deadline(), None);
        assert_eq!(encounter.advance(14, &[]).unwrap().damage_to_target, None);
    }

    #[test]
    fn departure_cancels_the_action_and_a_new_encounter_resets_state() {
        let mut encounter = Encounter::new(config(42));
        let before_leave = EncounterCommand::DamageActor(NonZeroU32::new(2).unwrap());
        let after_leave = EncounterCommand::DamageActor(NonZeroU32::new(9).unwrap());
        assert_eq!(
            encounter
                .advance(
                    5,
                    &[before_leave, EncounterCommand::TargetLeft, after_leave]
                )
                .unwrap(),
            EncounterStep {
                actor_health: 5,
                damage_to_target: None,
            }
        );
        assert_eq!(encounter.timers.next_deadline(), None);
        assert_eq!(encounter.seed, 42);

        let move_after_leave = EncounterCommand::MoveTarget([-2, 1]);
        assert_eq!(
            encounter
                .advance(8, &[move_after_leave, after_leave])
                .unwrap(),
            EncounterStep {
                actor_health: 5,
                damage_to_target: None,
            }
        );

        let mut restarted = Encounter::new(config(42));
        assert_eq!(
            restarted.advance(5, &[]).unwrap(),
            EncounterStep {
                actor_health: 7,
                damage_to_target: Some(2),
            }
        );
    }

    #[test]
    fn owner_strike_obeys_current_range_and_exact_recovery_boundary() {
        let strike = OwnerStrikeConfig {
            damage: NonZeroU32::new(2).unwrap(),
            radius: 2,
            recovery: NonZeroU64::new(2).unwrap(),
        };
        let mut encounter = Encounter::new_with_owner_strike(config(0), strike);
        let hit = EncounterCommand::StrikeActor;
        let far = EncounterCommand::MoveTarget([i32::MIN, i32::MAX]);
        let at_radius = EncounterCommand::MoveTarget([0, 1]);

        assert_eq!(encounter.advance(1, &[far, hit]).unwrap().actor_health, 7);
        // The out-of-range attempt left the strike ready. Two valid intents share one frame.
        assert_eq!(
            encounter
                .advance(2, &[at_radius, hit, hit])
                .unwrap()
                .actor_health,
            5
        );
        assert_eq!(encounter.advance(3, &[hit]).unwrap().actor_health, 5);
        assert_eq!(encounter.advance(4, &[hit]).unwrap().actor_health, 3);

        assert_eq!(
            encounter.advance(5, &[hit]).unwrap(),
            EncounterStep {
                actor_health: 3,
                damage_to_target: Some(1),
            }
        );
    }

    #[test]
    fn committed_actor_position_controls_strike_and_action_range() {
        let mut settings = config(0);
        settings.action_radius = 2;
        let strike = OwnerStrikeConfig {
            damage: NonZeroU32::new(2).unwrap(),
            radius: 2,
            recovery: NonZeroU64::new(1).unwrap(),
        };
        let mut encounter = Encounter::new_with_owner_strike(settings, strike);
        let hit = EncounterCommand::StrikeActor;

        assert_eq!(
            encounter.advance(5, &[hit]).unwrap(),
            EncounterStep {
                actor_health: 7,
                damage_to_target: None,
            }
        );
        encounter.set_actor_position([-1, 1]);
        assert_eq!(encounter.seed, settings.seed);
        assert_eq!(encounter.timers.next_deadline(), Some(8));
        assert_eq!(
            encounter.advance(8, &[hit]).unwrap(),
            EncounterStep {
                actor_health: 5,
                damage_to_target: Some(1),
            }
        );
    }

    #[test]
    fn lethal_owner_strike_cancels_the_same_frame_action_once() {
        let strike = OwnerStrikeConfig {
            damage: NonZeroU32::new(7).unwrap(),
            radius: 3,
            recovery: NonZeroU64::new(1).unwrap(),
        };
        let hit = EncounterCommand::StrikeActor;
        let defeated = EncounterStep {
            actor_health: 0,
            damage_to_target: None,
        };
        let mut encounter = Encounter::new_with_owner_strike(config(42), strike);
        assert_eq!(encounter.advance(5, &[hit, hit]).unwrap(), defeated);
        assert_eq!(encounter.advance(8, &[hit]).unwrap(), defeated);
        assert_eq!(encounter.seed, 42);

        let mut departed = Encounter::new_with_owner_strike(config(42), strike);
        assert_eq!(
            departed
                .advance(5, &[EncounterCommand::TargetLeft, hit])
                .unwrap(),
            EncounterStep {
                actor_health: 7,
                damage_to_target: None,
            }
        );
        assert_eq!(departed.last_owner_strike, None);
    }

    #[test]
    fn a_late_frame_runs_one_attempt_and_rearms_from_that_frame() {
        let mut encounter = Encounter::new(config(0));
        let frame = 700_000_000_005;
        assert_eq!(
            encounter.advance(frame, &[]).unwrap().damage_to_target,
            Some(1)
        );
        assert_eq!(encounter.timers.next_deadline(), Some(frame + 3));

        let lethal = EncounterCommand::DamageActor(NonZeroU32::new(7).unwrap());
        assert_eq!(
            encounter.advance(frame, &[lethal]),
            Err(EncounterAdvanceError::NonIncreasingFrame)
        );
        assert_eq!(
            encounter.advance(frame - 1, &[lethal]),
            Err(EncounterAdvanceError::NonIncreasingFrame)
        );
        assert_eq!(
            encounter.advance(frame + 2, &[]).unwrap().damage_to_target,
            None
        );
        assert_eq!(
            encounter.advance(frame + 3, &[]).unwrap(),
            EncounterStep {
                actor_health: 7,
                damage_to_target: Some(1),
            }
        );
    }

    #[test]
    fn deadline_overflow_preserves_state_and_allows_departure() {
        let mut settings = config(42);
        settings.first_action_frame = u64::MAX;
        let mut encounter = Encounter::new(settings);
        encounter.advance(u64::MAX - 1, &[]).unwrap();
        let damage = EncounterCommand::DamageActor(NonZeroU32::new(1).unwrap());
        let move_target = EncounterCommand::MoveTarget([2, 2]);
        assert_eq!(
            encounter.advance(u64::MAX, &[damage, move_target]),
            Err(EncounterAdvanceError::DeadlineOverflow)
        );
        assert_eq!(encounter.last_frame, Some(u64::MAX - 1));
        assert_eq!(encounter.timers.next_deadline(), Some(u64::MAX));
        assert_eq!(encounter.target_position, settings.target_position);
        assert_eq!(encounter.seed, settings.seed);
        assert_eq!(
            encounter
                .advance(u64::MAX, &[EncounterCommand::TargetLeft])
                .unwrap(),
            EncounterStep {
                actor_health: 7,
                damage_to_target: None,
            }
        );
        assert_eq!(encounter.timers.next_deadline(), None);
    }
}
