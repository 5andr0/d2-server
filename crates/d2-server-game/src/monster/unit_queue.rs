//! Per-unit messages are sent to each client in queue order after unit assignment or during
//! updates. Clear the queue at frame end. Unit casts (0x99) carry a 16-bit skill and point casts
//! (0x9A) a 32-bit skill. Preloads (0xA4) carry a 16-bit class. Progressive skill updates (0xA3)
//! occupy 24 bytes.

/// One queued unit message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum QueuedMsg {
    /// 0x99: a cast on a unit.
    CastOnUnit { skill: u16, level: u8, target_type: u8, target_guid: u32, item_effect: u8 },
    /// 0x9A: a cast at a point.
    CastAtPoint { skill: u32, level: u8, x: u16, y: u16, item_effect: u8 },
    /// 0xA4: a monster class the client preloads.
    Precache { class_id: i32 },
    /// 0xA5: stop the moving skill using the identity captured when movement ended.
    SkillStop { unit_type: u8, guid: u32, skill: u16 },
    /// 0xAB: the unit's own health percent.
    Health { unit_type: u8, guid: u32, hp128: u8 },
    /// Send the queued caster and target to every recipient in 0xA3. Missing targets use type 0
    /// and GUID -1.
    Progressive { param: u8, skill: u16, level: u16, unit_type: u8, guid: u32, target_type: u8, target_guid: u32, value1: u32, value2: u32 },
    /// Select 0x9E, 0x9F or 0xA0 by hireling stat width.
    MercStat { stat: u8, value: u32 },
    /// Send the hand, skill and owner in 0x23 to every recipient.
    SetSkill { left: bool, skill: i32, owner: u32 },
}

/// Encode the stat and hireling GUID followed by a one-, two- or four-byte value.
pub(crate) fn merc_attribute(stat: u8, guid: u32, value: u32) -> Vec<u8> {
    let opcode = if value < 0xFF {
        0x9E
    } else if value < 0xFFFF {
        0x9F
    } else {
        0xA0
    };
    let mut p = vec![opcode, stat];
    p.extend_from_slice(&guid.to_le_bytes());
    match opcode {
        0x9E => p.push(value as u8),
        0x9F => p.extend_from_slice(&(value as u16).to_le_bytes()),
        _ => p.extend_from_slice(&value.to_le_bytes()),
    }
    p
}

/// What the drain needs to resolve a queued 0x99 target for one client.
pub(crate) struct DrainView<'a> {
    /// The owner unit's type and guid.
    pub(crate) unit_type: u8,
    pub(crate) guid: u32,
    /// Whether the owner requests the life and hit class update.
    pub(crate) upgrade_life: bool,
    /// Whether the controlled unit can attack the owner.
    pub(crate) attackable: bool,
    /// Target room and path point when the queued identity resolves.
    pub(crate) find: &'a dyn Fn(u8, u32) -> Option<(Option<u32>, (u16, u16))>,
    /// The client's control unit room with its adjacent rooms; `None` without a room.
    pub(crate) rooms: Option<&'a [u32]>,
}

fn head(opcode: u8, unit_type: u8, guid: u32) -> Vec<u8> {
    let mut p = vec![opcode, unit_type];
    p.extend_from_slice(&guid.to_le_bytes());
    p
}

fn at_point(unit_type: u8, guid: u32, skill: u32, level: u8, x: u16, y: u16, item_effect: u8) -> Vec<u8> {
    let mut p = head(0x9A, unit_type, guid);
    p.extend_from_slice(&skill.to_le_bytes());
    p.push(level);
    p.extend_from_slice(&x.to_le_bytes());
    p.extend_from_slice(&y.to_le_bytes());
    p.extend_from_slice(&u16::from(item_effect).to_le_bytes());
    p
}

/// Build messages for one client in queue order.
pub(crate) fn drain(queue: &[QueuedMsg], view: &DrainView<'_>) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for msg in queue {
        match *msg {
            QueuedMsg::CastOnUnit { skill, level, target_type, target_guid, item_effect } => {
                // A target the table does not hold, or one in the control unit's adjacent rooms,
                // keeps the guid (0x99); otherwise the target's SP1 goes out as 0x9A.
                let keep_guid = match (view.find)(target_type, target_guid) {
                    None => None,
                    Some((room, sp1)) => match view.rooms {
                        Some(rooms) if room.is_some_and(|r| rooms.contains(&r)) => None,
                        _ => Some(sp1),
                    },
                };
                match keep_guid {
                    None => {
                        let mut p = head(0x99, view.unit_type, view.guid);
                        p.extend_from_slice(&skill.to_le_bytes());
                        p.push(level);
                        p.push(target_type);
                        p.extend_from_slice(&target_guid.to_le_bytes());
                        p.extend_from_slice(&u16::from(item_effect).to_le_bytes());
                        out.push(p);
                    }
                    Some((x, y)) => out.push(at_point(view.unit_type, view.guid, u32::from(skill), level, x, y, item_effect)),
                }
            }
            QueuedMsg::CastAtPoint { skill, level, x, y, item_effect } => {
                out.push(at_point(view.unit_type, view.guid, skill, level, x, y, item_effect));
            }
            QueuedMsg::Precache { class_id } => {
                let mut p = vec![0xA4];
                p.extend_from_slice(&(class_id as i16).to_le_bytes());
                out.push(p);
            }
            QueuedMsg::SkillStop { unit_type, guid, skill } => {
                use d2_gs::d2gs_messages::{ServerMessage, s2c};

                out.push(ServerMessage::QueueSkillStop(s2c::QueueSkillStop { unit_type, unit_id: guid, skill }).encode());
            }
            QueuedMsg::Progressive { param, skill, level, unit_type, guid, target_type, target_guid, value1, value2 } => {
                let mut p = vec![0xA3, param];
                p.extend_from_slice(&skill.to_le_bytes());
                p.extend_from_slice(&level.to_le_bytes());
                p.push(unit_type);
                p.extend_from_slice(&guid.to_le_bytes());
                p.push(target_type);
                p.extend_from_slice(&target_guid.to_le_bytes());
                p.extend_from_slice(&value1.to_le_bytes());
                p.extend_from_slice(&value2.to_le_bytes());
                out.push(p);
            }
            QueuedMsg::Health { unit_type, guid, hp128 } => {
                if !view.upgrade_life && view.attackable {
                    let mut p = head(0xAB, unit_type, guid);
                    p.push(hp128);
                    out.push(p);
                }
            }
            QueuedMsg::MercStat { stat, value } => out.push(merc_attribute(stat, view.guid, value)),
            QueuedMsg::SetSkill { left, skill, owner } => {
                out.push(crate::item::skill_select::set_skill_packet(view.unit_type, view.guid, left, skill, owner));
            }
        }
    }
    out
}

/// Item effect cast result used by the queue helpers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct CastOut {
    /// A reported type of 6 preserves the requested target.
    pub(crate) target_type: u8,
    pub(crate) target_guid: u32,
    /// The cast's SP1; zero keeps the requested point.
    pub(crate) sp1: (u32, u32),
}

/// An uninterruptible unit cannot cast. On success queue 0x99 for the reported target or the
/// requested fallback.
pub(crate) fn cast_on_target_unit(
    uninterruptable: bool,
    cast: impl FnOnce() -> Option<CastOut>,
    skill: i32,
    sub_skill: i32,
    target: (u8, u32),
    param: i32,
) -> Option<QueuedMsg> {
    if uninterruptable {
        return None;
    }
    let out = cast()?;
    let (target_type, target_guid) = if out.target_type == 6 { target } else { (out.target_type, out.target_guid) };
    Some(QueuedMsg::CastOnUnit { skill: skill as u16, level: sub_skill as u8, target_type, target_guid, item_effect: param as u8 })
}

/// An uninterruptible unit cannot cast. On success queue 0x9A at the cast path point, falling
/// back to the requested point when x is zero.
pub(crate) fn cast_item_effect_skill(
    uninterruptable: bool,
    cast: impl FnOnce() -> Option<CastOut>,
    skill: i32,
    sub_skill: i32,
    point: (u32, u32),
    param: i32,
) -> Option<QueuedMsg> {
    if uninterruptable {
        return None;
    }
    let out = cast()?;
    let (x, y) = if out.sp1.0 == 0 { point } else { out.sp1 };
    Some(QueuedMsg::CastAtPoint { skill: skill as u32, level: sub_skill as u8, x: x as u16, y: y as u16, item_effect: param as u8 })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view<'a>(find: &'a dyn Fn(u8, u32) -> Option<(Option<u32>, (u16, u16))>, rooms: Option<&'a [u32]>) -> DrainView<'a> {
        DrainView { unit_type: 1, guid: 0x10, upgrade_life: false, attackable: true, find, rooms }
    }

    // Unknown targets and targets in adjacent rooms use the GUID packet. Other targets use path
    // coordinates.
    #[test]
    fn cast_on_unit_resolves_per_client() {
        let queue = [QueuedMsg::CastOnUnit { skill: 0x1F4, level: 3, target_type: 0, target_guid: 7, item_effect: 2 }];
        let guid99 = vec![0x99, 1, 0x10, 0, 0, 0, 0xF4, 1, 3, 0, 7, 0, 0, 0, 2, 0];
        let unknown = |_, _| None;
        assert_eq!(drain(&queue, &view(&unknown, Some(&[4]))), vec![guid99.clone()]);
        let near = |_, _| Some((Some(4), (100, 200)));
        assert_eq!(drain(&queue, &view(&near, Some(&[3, 4]))), vec![guid99]);
        let far = |_, _| Some((Some(9), (100, 200)));
        let point = vec![0x9A, 1, 0x10, 0, 0, 0, 0xF4, 1, 0, 0, 3, 100, 0, 200, 0, 2, 0];
        assert_eq!(drain(&queue, &view(&far, Some(&[3, 4]))), vec![point.clone()]);
        assert_eq!(drain(&queue, &view(&near, None)), vec![point], "no control-unit room: SP1");
    }

    #[test]
    fn queue_order_and_health_gate() {
        let queue = [
            QueuedMsg::Health { unit_type: 1, guid: 0x10, hp128: 0x40 },
            QueuedMsg::Precache { class_id: 62 },
            QueuedMsg::CastAtPoint { skill: 5, level: 1, x: 1, y: 2, item_effect: 0 },
        ];
        let none = |_, _| None;
        let packets = drain(&queue, &view(&none, None));
        assert_eq!(packets[0], vec![0xAB, 1, 0x10, 0, 0, 0, 0x40]);
        assert_eq!(packets[1], vec![0xA4, 62, 0]);
        assert_eq!(packets[2].len(), 17);
        let mut gated = view(&none, None);
        gated.upgrade_life = true;
        assert_eq!(drain(&queue[..1], &gated), Vec::<Vec<u8>>::new());
    }

    // Every client receives the same 24-byte progressive skill update.
    #[test]
    fn progressive_skill_layout() {
        let queue = [QueuedMsg::Progressive {
            param: 3,
            skill: 0x10E,
            level: 0x14,
            unit_type: 0,
            guid: 0x0102_0304,
            target_type: 1,
            target_guid: u32::MAX,
            value1: 0x55,
            value2: 0x66,
        }];
        let none = |_, _| None;
        let mut gated = view(&none, None);
        gated.attackable = false;
        gated.upgrade_life = true;
        let want = vec![0xA3, 3, 0x0E, 1, 0x14, 0, 0, 4, 3, 2, 1, 1, 0xFF, 0xFF, 0xFF, 0xFF, 0x55, 0, 0, 0, 0x66, 0, 0, 0];
        assert_eq!(want.len(), 0x18);
        assert_eq!(drain(&queue, &gated), vec![want]);
    }

    #[test]
    fn wrappers_follow_the_cast_result() {
        assert_eq!(cast_on_target_unit(true, || unreachable!(), 1, 1, (0, 1), 0), None);
        assert_eq!(cast_on_target_unit(false, || None, 1, 1, (0, 1), 0), None);
        let kept = cast_on_target_unit(false, || Some(CastOut { target_type: 6, ..CastOut::default() }), 9, 2, (0, 5), 1);
        assert_eq!(kept, Some(QueuedMsg::CastOnUnit { skill: 9, level: 2, target_type: 0, target_guid: 5, item_effect: 1 }));
        let moved = cast_on_target_unit(false, || Some(CastOut { target_type: 3, target_guid: 8, sp1: (0, 0) }), 9, 2, (0, 5), 1);
        assert_eq!(moved, Some(QueuedMsg::CastOnUnit { skill: 9, level: 2, target_type: 3, target_guid: 8, item_effect: 1 }));
        let at = cast_item_effect_skill(false, || Some(CastOut::default()), 9, 2, (40, 50), 0);
        assert_eq!(at, Some(QueuedMsg::CastAtPoint { skill: 9, level: 2, x: 40, y: 50, item_effect: 0 }));
        let at = cast_item_effect_skill(false, || Some(CastOut { sp1: (7, 8), ..CastOut::default() }), 9, 2, (40, 50), 0);
        assert_eq!(at, Some(QueuedMsg::CastAtPoint { skill: 9, level: 2, x: 7, y: 8, item_effect: 0 }));
    }
}
