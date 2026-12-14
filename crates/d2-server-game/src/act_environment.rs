//! Act day/night environment and the per-frame 0x53 producer.
//!
//! Each frame starts by advancing the loaded acts. Lighting affects only client rendering and
//! is omitted.

/// Ticks per unit of base time, indexed by cycle rate.
pub const TIME_RATES: [i32; 3] = [0x80, 0x4, 0x8];

/// Phase threshold in base-time units and the corresponding period of day.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PhaseRow {
    pub length: i32,
    pub period: i32,
}

const fn row(length: i32, period: i32) -> PhaseRow {
    PhaseRow { length, period }
}

/// Ordinary day and night cycle.
pub const ORDINARY: [PhaseRow; 6] = [
    row(0x140, 3),
    row(0x154, 3),
    row(0, 0),
    row(0xA0, 1),
    row(0xB4, 1),
    row(0xC8, 2),
];
/// Eclipse phases and default thresholds.
pub const ECLIPSE: [PhaseRow; 6] = [
    row(0x12C, 3),
    row(0, 0),
    row(0x3C, 1),
    row(0x78, 2),
    row(0xB4, 2),
    row(0xF0, 2),
];
/// Alternate eclipse thresholds for act index 3.
pub const ECLIPSE_ACT_FOUR: [PhaseRow; 6] = [
    row(0x154, 3),
    row(0x15E, 3),
    row(0, 0),
    row(0xB4, 1),
    row(0xBE, 1),
    row(0xC8, 2),
];

/// Cycle state and the last base time saved by the drift check.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ActEnvironment {
    pub time_index: i32,
    pub period: i32,
    pub ticks: i32,
    pub time_rate: i32,
    pub time_rate_index: i32,
    pub eclipse: bool,
    pub last_base_time: i32,
}

/// Cycle fields sent in 0x53.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TimeOfDay {
    pub cycle_index: i32,
    pub ticks: i32,
    pub eclipse: bool,
}

impl Default for ActEnvironment {
    fn default() -> Self {
        Self::new()
    }
}

impl ActEnvironment {
    /// Start at ordinary phase 2 with zero elapsed base time.
    pub fn new() -> Self {
        let rate = TIME_RATES[0];
        let start = ORDINARY[2];
        Self {
            time_index: 2,
            period: start.period,
            ticks: rate.wrapping_mul(start.length),
            time_rate: rate,
            time_rate_index: 0,
            eclipse: false,
            last_base_time: 0,
        }
    }

    /// Restore the cycle from a 0x53 report. The eclipse flag selects the rate and phase table.
    /// The initial report (phase 2, zero ticks, no eclipse) reproduces [`ActEnvironment::new`].
    ///
    /// The report omits the last saved base time. Assume the drift check triggered the report
    /// and saved `ticks / rate` at that point.
    pub fn from_report(time_of_day: TimeOfDay) -> Option<Self> {
        let index = usize::try_from(time_of_day.cycle_index)
            .ok()
            .filter(|&index| index < 6)?;
        let (rate_index, entered) = if time_of_day.eclipse {
            (1, ECLIPSE[index])
        } else {
            (0, ORDINARY[index])
        };
        let time_rate = TIME_RATES[rate_index];
        Some(Self {
            time_index: time_of_day.cycle_index,
            period: entered.period,
            ticks: time_of_day.ticks,
            time_rate,
            time_rate_index: rate_index as i32,
            eclipse: time_of_day.eclipse,
            last_base_time: time_of_day.ticks / time_rate,
        })
    }

    fn advance_cycle(&mut self, act: u8) {
        self.ticks = self.ticks.wrapping_add(1);
        if !self.eclipse {
            if act == 3 {
                self.ticks = self.ticks.wrapping_add(0xF);
            } else if ORDINARY[self.time_index as usize].period == 2 {
                self.ticks = self.ticks.wrapping_add(1);
                if act == 2 {
                    self.ticks = self.ticks.wrapping_add(8);
                }
            }
        }
        let rate = self.time_rate;
        if self.ticks >= rate.wrapping_mul(0x168) {
            self.ticks = 0;
        }
        let next = if self.time_index + 1 >= 6 {
            0
        } else {
            self.time_index + 1
        } as usize;
        let threshold = if !self.eclipse {
            ORDINARY[next]
        } else if act == 3 {
            ECLIPSE_ACT_FOUR[next]
        } else {
            ECLIPSE[next]
        };
        if self.ticks <= threshold.length.wrapping_mul(rate) {
            return;
        }
        self.time_index += 1;
        if self.time_index >= 6 {
            self.time_index = 0;
        }
        let entered = if self.eclipse {
            ECLIPSE[self.time_index as usize]
        } else {
            ORDINARY[self.time_index as usize]
        };
        self.period = entered.period;
        self.ticks = entered.length.wrapping_mul(rate);
    }

    /// Advance the zero-based act's cycle. Request 0x53 if the base time drifts by more than 16
    /// or the period or phase changes. Only drift updates the saved base time.
    pub fn update_cycle_index(&mut self, act: u8) -> bool {
        let old_index = self.time_index;
        let old_period = self.period;
        self.advance_cycle(act);
        if self.time_rate != 0 {
            let base = self.ticks / self.time_rate;
            let drift = base.wrapping_sub(self.last_base_time).wrapping_abs();
            if drift > 0x10 {
                self.last_base_time = base;
                return true;
            }
        }
        old_period != self.period || old_index != self.time_index
    }

    pub fn time_of_day(&self) -> TimeOfDay {
        TimeOfDay {
            cycle_index: self.time_index,
            ticks: self.ticks,
            eclipse: self.eclipse,
        }
    }

    /// Switch to the eclipse rate and enter phase 0.
    pub fn tainted_sun_begin(&mut self) {
        self.time_rate_index = 1;
        self.time_rate = TIME_RATES[1];
        self.time_index = 0;
        self.ticks = 0;
        self.eclipse = true;
        let entered = ECLIPSE[0];
        self.period = entered.period;
        self.ticks = self.time_rate.wrapping_mul(entered.length);
    }

    /// Resume the ordinary cycle at phase 2 with zero ticks.
    pub fn tainted_sun_end(&mut self) {
        self.time_rate_index = 0;
        self.time_rate = TIME_RATES[0];
        self.time_index = 2;
        self.ticks = 0;
        self.period = ORDINARY[2].period;
        self.eclipse = false;
    }
}

/// One client in game list order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EnvironmentClient<P> {
    pub peer: P,
    /// The client has a controlled unit.
    pub controlled: bool,
    pub connection_state: u8,
    pub act: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EnvironmentEffect<P> {
    /// Refresh item state for a controlled client in any act.
    RefreshItemState { act: u8, peer: P },
    /// Queue 0x53 to a state-4 controlled client in the changed act.
    SendTimeOfDay {
        act: u8,
        peer: P,
        time_of_day: TimeOfDay,
    },
}

/// Advance all loaded acts in order even if no client qualifies. Visit clients in list order
/// for each changed act.
pub fn update_act_environments<P: Copy>(
    acts: &mut [Option<ActEnvironment>; 5],
    clients: &[EnvironmentClient<P>],
    mut apply: impl FnMut(EnvironmentEffect<P>),
) {
    for (index, act) in acts.iter_mut().enumerate() {
        let Some(environment) = act else {
            continue;
        };
        let act = index as u8;
        if !environment.update_cycle_index(act) {
            continue;
        }
        let time_of_day = environment.time_of_day();
        for client in clients {
            if !client.controlled {
                continue;
            }
            apply(EnvironmentEffect::RefreshItemState {
                act,
                peer: client.peer,
            });
            if client.connection_state == 4 && client.act == act {
                apply(EnvironmentEffect::SendTimeOfDay {
                    act,
                    peer: client.peer,
                    time_of_day,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(environment: &mut ActEnvironment, act: u8, frames: u32) -> Vec<(u32, TimeOfDay)> {
        let mut changes = Vec::new();
        for frame in 1..=frames {
            if environment.update_cycle_index(act) {
                changes.push((frame, environment.time_of_day()));
            }
        }
        changes
    }

    #[test]
    fn report_snapshot_reproduces_the_allocation_and_keeps_its_base() {
        let fresh = ActEnvironment::new();
        assert_eq!(ActEnvironment::from_report(fresh.time_of_day()), Some(fresh));
        let eclipsed = ActEnvironment::from_report(TimeOfDay {
            cycle_index: 3,
            ticks: 670,
            eclipse: true,
        })
        .unwrap();
        assert_eq!((eclipsed.period, eclipsed.time_rate), (2, 4));
        assert_eq!(eclipsed.last_base_time, 167);
        // ECLIPSE[4] begins above 0xB4 * 4 = 720: the 51st update enters index 4.
        let mut environment = eclipsed;
        let changes = run(&mut environment, 0, 60);
        let entered = TimeOfDay {
            cycle_index: 4,
            ticks: 720,
            eclipse: true,
        };
        assert_eq!(changes, vec![(51, entered)]);
        let invalid = TimeOfDay {
            cycle_index: 6,
            ticks: 0,
            eclipse: false,
        };
        assert_eq!(ActEnvironment::from_report(invalid), None);
    }

    #[test]
    fn allocation_starts_at_index_two_with_zero_ticks() {
        let environment = ActEnvironment::new();
        assert_eq!(
            environment.time_of_day(),
            TimeOfDay {
                cycle_index: 2,
                ticks: 0,
                eclipse: false
            }
        );
        assert_eq!(environment.time_rate, 128);
        assert_eq!(environment.period, 0);
    }

    #[test]
    fn base_drift_above_sixteen_requests_output_every_seventeen_rate_units() {
        // Ordinary index 2 adds one tick per frame. Base ticks/128 first exceeds the
        // saved zero by more than 16 at 17 * 128 frames, then every further 17 units.
        let mut environment = ActEnvironment::new();
        let changes = run(&mut environment, 0, 17 * 128 * 2);
        assert_eq!(
            changes,
            vec![
                (
                    2176,
                    TimeOfDay {
                        cycle_index: 2,
                        ticks: 2176,
                        eclipse: false
                    }
                ),
                (
                    4352,
                    TimeOfDay {
                        cycle_index: 2,
                        ticks: 4352,
                        eclipse: false
                    }
                ),
            ]
        );
        assert_eq!(environment.last_base_time, 34);
    }

    #[test]
    fn phase_change_requests_output_and_jumps_to_its_row_start() {
        // Index 2 ends when ticks exceed 160 * 128. The phase change returns true even
        // though the drift rule fires on other frames.
        let mut environment = ActEnvironment::new();
        environment.ticks = 0xA0 * 128 - 1;
        environment.last_base_time = 0xA0 - 1;
        assert!(!environment.update_cycle_index(0));
        assert_eq!((environment.time_index, environment.ticks), (2, 0xA0 * 128));
        assert!(environment.update_cycle_index(0));
        assert_eq!(environment.time_index, 3);
        assert_eq!(environment.period, 1);
        assert_eq!(environment.ticks, 0xA0 * 128);
    }

    #[test]
    fn act_specific_tick_bias() {
        // Act index 3 adds 16 per frame outside an eclipse.
        let mut act_four = ActEnvironment::new();
        act_four.update_cycle_index(3);
        assert_eq!(act_four.ticks, 16);

        // Period-2 rows add one extra tick, and act index 2 adds eight more.
        let mut dusk = ActEnvironment {
            time_index: 5,
            period: 2,
            ticks: 0xC8 * 128,
            last_base_time: 0xC8,
            ..ActEnvironment::new()
        };
        let mut act_three = dusk;
        dusk.update_cycle_index(0);
        assert_eq!(dusk.ticks, 0xC8 * 128 + 2);
        act_three.update_cycle_index(2);
        assert_eq!(act_three.ticks, 0xC8 * 128 + 10);

        // An eclipse suppresses all bias.
        let mut eclipse = ActEnvironment::new();
        eclipse.eclipse = true;
        eclipse.update_cycle_index(3);
        assert_eq!(eclipse.ticks, 1);
    }

    #[test]
    fn ticks_wrap_at_three_hundred_sixty_units_into_index_two() {
        let mut environment = ActEnvironment {
            time_index: 1,
            period: 3,
            ticks: 0x168 * 128 - 1,
            last_base_time: 0x168,
            ..ActEnvironment::new()
        };
        // The wrap to zero passes the zero-length index-2 threshold on the same frame
        // only when ticks exceed zero. At exactly zero the phase stays.
        assert!(environment.update_cycle_index(0));
        assert_eq!((environment.time_index, environment.ticks), (1, 0));
        assert_eq!(environment.last_base_time, 0);
        assert!(environment.update_cycle_index(0));
        assert_eq!(
            (environment.time_index, environment.period, environment.ticks),
            (2, 0, 0)
        );
    }

    #[test]
    fn tainted_sun_begin_and_end() {
        let mut environment = ActEnvironment::new();
        environment.tainted_sun_begin();
        assert_eq!(environment.time_rate, 4);
        assert!(environment.eclipse);
        assert_eq!(
            (environment.time_index, environment.period, environment.ticks),
            (0, 3, 0x12C * 4)
        );
        environment.tainted_sun_end();
        assert_eq!(environment.time_rate, 128);
        assert!(!environment.eclipse);
        assert_eq!(
            (environment.time_index, environment.period, environment.ticks),
            (2, 0, 0)
        );
    }

    #[test]
    fn act_four_eclipse_uses_its_own_threshold_table_but_the_shared_entry_rows() {
        // Index 0 -> 1: ECLIPSE_ACT_FOUR[1] is 0x15E while ECLIPSE[1] is zero.
        let mut environment = ActEnvironment {
            time_index: 0,
            period: 3,
            ticks: 0x15E * 4 - 1,
            time_rate: 4,
            time_rate_index: 1,
            eclipse: true,
            last_base_time: 0x15E,
        };
        let mut other_act = environment;
        assert!(!environment.update_cycle_index(3));
        assert_eq!(environment.time_index, 0);
        assert!(environment.update_cycle_index(3));
        assert_eq!(
            (environment.time_index, environment.period, environment.ticks),
            (1, 0, 0)
        );
        assert!(other_act.update_cycle_index(0));
        assert_eq!(other_act.time_index, 1);
    }

    #[test]
    fn producer_visits_loaded_acts_and_filters_recipients() {
        let near = ActEnvironment {
            ticks: 17 * 128 - 1,
            ..ActEnvironment::new()
        };
        let mut acts = [Some(near), None, Some(ActEnvironment::new()), None, Some(near)];
        let clients = [
            EnvironmentClient {
                peer: 'a',
                controlled: true,
                connection_state: 4,
                act: 0,
            },
            EnvironmentClient {
                peer: 'b',
                controlled: true,
                connection_state: 3,
                act: 0,
            },
            EnvironmentClient {
                peer: 'c',
                controlled: false,
                connection_state: 4,
                act: 0,
            },
            EnvironmentClient {
                peer: 'd',
                controlled: true,
                connection_state: 4,
                act: 4,
            },
        ];
        let mut effects = Vec::new();
        update_act_environments(&mut acts, &clients, |effect| effects.push(effect));
        let time_of_day = TimeOfDay {
            cycle_index: 2,
            ticks: 17 * 128,
            eclipse: false,
        };
        use EnvironmentEffect::*;
        assert_eq!(
            effects,
            vec![
                RefreshItemState { act: 0, peer: 'a' },
                SendTimeOfDay {
                    act: 0,
                    peer: 'a',
                    time_of_day
                },
                RefreshItemState { act: 0, peer: 'b' },
                RefreshItemState { act: 0, peer: 'd' },
                RefreshItemState { act: 4, peer: 'a' },
                RefreshItemState { act: 4, peer: 'b' },
                RefreshItemState { act: 4, peer: 'd' },
                SendTimeOfDay {
                    act: 4,
                    peer: 'd',
                    time_of_day
                },
            ]
        );
        // The unchanged loaded act still advanced.
        assert_eq!(acts[2].unwrap().ticks, 1);
    }
}
