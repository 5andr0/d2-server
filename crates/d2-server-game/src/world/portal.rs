//! Town portal creation, travel and client updates. Casting outside town removes the previous pair
//! and opens a field portal in mode 1. Its linked town portal starts in mode 2 with flags 3 and the
//! field level as its destination. Both rooms remain allocated. A successful cast records the owner
//! on both ends. Casting in town plays sound 0x18 only for the caster.
//!
//! Field placement searches for a size-three footprint. Town placement uses spawn type 0xb and
//! retries if the free-cell search fails. Entry checks hostility and access before searching for a
//! player-sized destination. Returning through one's own town portal closes both ends.
//!
//! Object initialization sends 0x51, portal state 0x60 and owner information 0x82 when available.
//! Later state updates send 0x0E before portal state.

#![cfg_attr(not(test), allow(dead_code))]

use std::io;

use crate::egress::frame::Game;
use d2_gs::{d2gs_messages::{ServerMessage, s2c}, skill_casts::CastPacket};

use super::{
    free_coords,
    generated::{LUT_GHOLEIN, World},
};
use crate::{
    monster::live::{Area, SpawnSpec},
    path::{CollisionMap, Footprint, unit_distance, unit_line_collision},
    preset_resources::act1_town::moor_border::room_population::{InactiveObject, OBJECT, ObjectShape, PopulatedUnit, SPAWN_GROUPS, WARP},
    quest::{PortalReturn, a5q5},
    seed::Seed,
};

pub(crate) const TOWN_PORTAL: i32 = 0x3b;
pub(crate) const RED_PORTAL: i32 = 0x3c;
pub(crate) const UNIT_OBJECT: u8 = 2;
const UNIT_PLAYER: u8 = 0;
/// Spawn types for any preset point, a town portal and Tyrael's return.
const SPAWN_ANY: i32 = 0;
const SPAWN_TOWN_PORTAL: i32 = 0xb;
const SPAWN_TYRAEL: i32 = 0xc;
const PORTAL_SIZE: i32 = 3;
pub(crate) const PLAYER_SIZE: i32 = 2;
/// Sound IDs for casting, entering, refused entry and casting in town.
pub(crate) const SOUND_CAST: u16 = 7;
pub(crate) const SOUND_ENTER: u16 = 8;
pub(crate) const SOUND_REFUSED: u16 = 0x13;
pub(crate) const SOUND_IN_TOWN: u16 = 0x18;
/// Interaction bounds for object mode and distance.
pub(crate) const OPERATE_MODE_LIMIT: u8 = 8;
pub(crate) const OPERATE_DISTANCE: i32 = 0x32;
/// Collision mask between a player or monster and an object.
const INTERACT_MASK: u32 = 0x804;
/// Block entry for five seconds after declaring hostility.
const HOSTILE_DELAY_MS: u32 = 5000;
/// Hostility silently blocks another player's portal.
pub(crate) const REFUSED_HOSTILE_PLAYER: &str = "hostile player";

/// Hostility checks for portal entry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Hostility {
    /// Tick of the last hostility declaration.
    pub(crate) delay_tick: u32,
    /// Whether the player has a hostile opponent.
    pub(crate) has_hostile_player: bool,
}

/// One object the game created after population.
#[derive(Clone, Debug)]
pub(crate) struct WorldObject {
    pub(crate) guid: u32,
    pub(crate) class: i32,
    pub(crate) position: [i32; 2],
    pub(crate) room: usize,
    pub(crate) mode: u8,
    /// Destination level for portals.
    pub(crate) shrine: u8,
    /// Effect code from the indexed shrine row.
    pub(crate) shrine_code: u8,
    /// Portal access flags.
    pub(crate) portal_flags: u8,
    pub(crate) shape: ObjectShape,
    /// GUID of the linked portal.
    pub(crate) pair: Option<u32>,
    /// Owning player's GUID.
    pub(crate) timer_owner: Option<u32>,
    /// Collision stamp with position, dimensions and type.
    pub(crate) stamp: Option<(i32, i32, u32, u32, u16)>,
    /// Presets, restored objects and flagged quest spawns can survive room retirement.
    pub(crate) resurrect: bool,
    /// Sparkly chest flags and reward item code.
    pub(crate) spark: u8,
    pub(crate) drop_code: u32,
    /// Initial targetability follows the mode's Selectable field. Opening can clear it.
    pub(crate) targetable: bool,
    /// Activating player's GUID plus one.
    pub(crate) activating: u32,
    /// Hover text and expiration frame.
    pub(crate) hover: Option<(Vec<u8>, u32)>,
    /// A chest created by an object timer needs its initial assignment on the room list.
    pub(crate) assign_on_update: bool,
    /// Pending state and hover text updates.
    pub(crate) do_update: bool,
    pub(crate) has_text: bool,
    /// Last door toggle in milliseconds.
    pub(crate) door_tick: u32,
    /// Pending sound for all observers.
    pub(crate) sound: Option<u16>,
    /// Room insertion order, refreshed when a detached portal rejoins its room.
    pub(crate) room_link: u64,
}

impl WorldObject {
    /// Only the native cube creates permanent red portals with a player owner.
    pub(crate) fn is_owned_red_portal(&self) -> bool {
        self.class == RED_PORTAL && self.timer_owner.is_some()
    }

    fn collision_stamp(shape: &ObjectShape, mode: u8, [x, y]: [i32; 2]) -> Option<(i32, i32, u32, u32, u16)> {
        let [sx, sy] = shape.size;
        (shape.has_collision.get(mode as usize).is_some_and(|&c| c != 0) && sx > 0 && sy > 0)
            .then_some((x, y, sx as u32, sy as u32, shape.collision_type))
    }

    /// Path searches use the current mode, even if the original placement
    /// stamp has since been removed or replaced.
    pub(crate) fn path_footprint(&self) -> Option<Footprint> {
        Self::collision_stamp(&self.shape, self.mode, self.position)
            .map(|(_, _, sx, sy, flag)| Footprint::Vector { sx, sy, flag })
    }

    /// Use the mode after initialization to determine whether the live object has a collision
    /// stamp.
    pub(crate) fn from_unit(unit: &PopulatedUnit, shape: ObjectShape) -> Self {
        let mode = unit.mode as u8;
        let state = unit.object.clone().unwrap_or_default();
        let stamp = Self::collision_stamp(&shape, mode, unit.position);
        Self {
            guid: unit.guid as u32,
            class: unit.class,
            position: unit.position,
            room: unit.room,
            mode,
            shrine: state.chest_byte.unwrap_or(state.shrine as u8),
            shrine_code: 0,
            portal_flags: 0,
            shape,
            pair: None,
            timer_owner: None,
            stamp,
            resurrect: unit.resurrect,
            spark: state.spark,
            drop_code: state.drop_code,
            targetable: state.selectable != 0,
            activating: 0,
            hover: None,
            assign_on_update: false,
            do_update: false,
            has_text: false,
            door_tick: 0,
            sound: None,
            room_link: crate::unit_guids::next_room_link(),
        }
    }

    /// Queue a mode update and report whether the mode changed.
    pub(crate) fn change_mode(&mut self, mode: u8) -> bool {
        self.do_update = true;
        let changed = self.mode != mode;
        self.mode = mode;
        changed
    }

    /// Take the collision stamp for removal from the caller's map.
    pub(crate) fn take_stamp(&mut self) -> Option<(i32, i32, u32, u32, u16)> {
        self.stamp.take()
    }

    fn assignment(&self) -> Vec<u8> {
        ServerMessage::WorldObject(s2c::WorldObject {
            unit_type: UNIT_OBJECT,
            unit_id: self.guid,
            object: self.class as u16,
            x: self.position[0] as u16,
            y: self.position[1] as u16,
            object_param: self.mode,
            interact_type: self.shrine,
        })
        .encode()
    }

    /// Build object initialization packets.
    pub(crate) fn init_packets(&self, game: &Game) -> Vec<Vec<u8>> {
        let mut out = vec![self.assignment()];
        if self.shape.sub_class & 4 != 0 {
            out.push(self.portal_state());
        }
        if self.class == TOWN_PORTAL
            && let Some(owner) = self.timer_owner.and_then(|guid| game.clients.iter().find(|client| client.guid == guid))
        {
            let mut name = owner.char_name.clone();
            name.resize(16, 0);
            out.push(
                ServerMessage::PortalOwner(s2c::PortalOwner {
                    owner_id: owner.guid,
                    owner_name: name,
                    portal_id: self.guid,
                    target_portal_id: self.pair.unwrap_or(u32::MAX),
                })
                .encode(),
            );
        }
        out
    }

    /// Send targetability in 0x0E, then portal state (0x60) or the active shrine's effect (0x4D)
    /// with the activating GUID decoded by subtracting one.
    pub(crate) fn update_packets(&self) -> Vec<Vec<u8>> {
        let mut out = vec![
            ServerMessage::Cast(CastPacket::ObjectState {
                unit_type: UNIT_OBJECT,
                unit_id: self.guid,
                message: 3,
                targetable: self.targetable,
                anim_mode: u32::from(self.mode),
            })
            .encode(),
        ];
        if self.shape.sub_class & 4 != 0 {
            out.push(self.portal_state());
        } else if self.mode == 1 && self.shape.sub_class & 1 != 0 && self.activating != 0 {
            out.push(
                CastPacket::AtPoint {
                    queued: false,
                    unit_type: UNIT_OBJECT,
                    unit_id: self.guid,
                    skill: self.activating - 1,
                    level: self.shrine_code,
                    x: 0,
                    y: 0,
                    item_effect: 0,
                }
                .encode(),
            );
        }
        out
    }

    /// Send pending state, sound (0x2C) and hover text in order. Text uses 0x26 type 5 while
    /// present and 0x76 when cleared.
    pub(crate) fn flag_packets(&self) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        if self.assign_on_update {
            out.push(self.assignment());
        }
        if self.do_update {
            out.extend(self.update_packets());
        }
        if let Some(sound) = self.sound {
            out.push(ServerMessage::PlaySound(s2c::PlaySound { unit_type: UNIT_OBJECT, unit_id: self.guid, sound }).encode());
        }
        if self.has_text {
            out.push(match &self.hover {
                Some((text, _)) => ServerMessage::Chat(s2c::Chat {
                    chat_type: 5,
                    language: 0,
                    unit_type: UNIT_OBJECT,
                    unit_id: self.guid,
                    message_color: 0,
                    name_color: 0,
                    name: Vec::new(),
                    message: text.clone(),
                })
                .encode(),
                None => {
                    let mut packet = vec![0x76, UNIT_OBJECT];
                    packet.extend_from_slice(&self.guid.to_le_bytes());
                    packet
                }
            });
        }
        out
    }

    fn portal_state(&self) -> Vec<u8> {
        ServerMessage::TownPortalState(s2c::TownPortalState { flags: self.portal_flags, area: self.shrine, unit_id: self.guid }).encode()
    }

    /// Build a removal packet for a deleted object.
    pub(crate) fn remove_packet(guid: u32) -> Vec<u8> {
        ServerMessage::RemoveUnit(s2c::RemoveUnit { unit_type: UNIT_OBJECT, unit_id: guid }).encode()
    }

    /// Clicks and counterattacks trace from the mobile unit to the object. Shorten each
    /// end by its own width and temporarily lift a blocking object such as a closed door.
    /// The caller supplies both room indices in the collision map's coordinate space.
    pub(super) fn interaction_blocked(
        &self,
        map: &mut CollisionMap,
        object_room: usize,
        unit_room: Option<usize>,
        from: (i32, i32),
        unit_size: i32,
    ) -> bool {
        let Some(room) = unit_room else { return false };
        let stamp = Self::collision_stamp(&self.shape, self.mode, self.position)
            .filter(|&(_, _, _, _, mask)| u32::from(mask) & INTERACT_MASK != 0);
        if let Some((x, y, sx, sy, mask)) = stamp {
            map.remove_vector(Some(object_room), x, y, sx, sy, mask);
        }
        let [x, y] = self.position;
        let blocked = unit_line_collision(map, Some(room), from, unit_size, (x, y), self.shape.size[0], INTERACT_MASK);
        if let Some((x, y, sx, sy, mask)) = stamp {
            map.add_vector(Some(object_room), x, y, sx, sy, mask);
        }
        blocked
    }

    /// Check interaction range for the given position and unit size.
    pub(crate) fn in_interact_range(&self, at: [i32; 2], size: i32) -> bool {
        if unit_distance(at.map(|v| v as u16), size, self.position.map(|v| v as u16), self.shape.size[0]) <= 0 {
            return true;
        }
        let [ux, uy] = at;
        let [sx, sy] = self.shape.size;
        let ox = self.position[0] - sx / 2;
        let oy = self.position[1] - sy / 2;
        let greater = if sx < 1 || sy < 1 {
            if ux < ox - 1 || ux > ox + 1 || uy < oy - 1 {
                return false;
            }
            uy > oy + 1
        } else {
            if ux < ox - 2 || ux > sx + 2 + ox || uy < oy - 2 || uy > sy + 2 + oy {
                return false;
            }
            if size > 2 {
                return true;
            }
            if uy < oy - 1 {
                if ux < ox - 1 {
                    return false;
                }
                ux > sx + 1 + ox
            } else {
                if uy <= sy + 1 + oy {
                    return true;
                }
                if ux < ox - 1 {
                    return false;
                }
                ux > sx + 1 + ox
            }
        };
        !greater
    }
}

/// The portal's own room determines whether its removal affects the Ancients. The owner
/// may already be in another act when the item callback releases the old pair.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RemovedPortal {
    pub(crate) guid: u32,
    level: i32,
}

pub(crate) fn portals_removed(area: &mut Area, removed: &[RemovedPortal]) {
    if let Some(quests) = area.quests_mut() {
        for portal in removed {
            if portal.level == a5q5::ARREAT_SUMMIT {
                a5q5::leave_summit(quests);
            }
        }
    }
}

/// Owner return frees the entered town portal first. Only the paired field end
/// receives the leave callback.
pub(crate) fn owner_returned(area: &mut Area, closed: &[RemovedPortal]) {
    if let Some((_, paired)) = closed.split_first() {
        portals_removed(area, paired);
    }
}

/// Outcome of a town portal scroll.
#[derive(Clone, Debug, Default)]
pub(crate) struct ScrollCast {
    /// The player stood in town: the sound 0x18 to its own client, nothing else.
    pub(crate) in_town: bool,
    /// Portals freed when replacing the previous pair.
    pub(crate) destroyed: Vec<RemovedPortal>,
    /// `(field portal, town portal)` on success.
    pub(crate) portals: Option<(u32, u32)>,
    /// Monsters spawned while populating the town room.
    pub(crate) spawns: Vec<SpawnSpec>,
}

/// Portal destination before searching for a free position.
#[derive(Clone, Debug)]
pub(crate) enum PortalOperate {
    /// Play refusal sound 0x13 for this player only.
    Refused(&'static str),
    Destination {
        room: Option<usize>,
        point: [i32; 2],
        /// Travel from town notifies quests of the previous and destination levels.
        entered: Option<(i32, i32)>,
    },
}

impl World<'_> {
    pub(crate) fn object(&self, guid: u32) -> Option<&WorldObject> {
        self.objects.iter().find(|object| object.guid == guid)
    }

    pub(crate) fn object_mut(&mut self, guid: u32) -> Option<&mut WorldObject> {
        self.objects.iter_mut().find(|object| object.guid == guid)
    }

    /// Room objects in reverse insertion order.
    pub(crate) fn room_objects(&self, room: usize) -> Vec<&WorldObject> {
        self.objects.iter().rev().filter(|object| object.room == room).collect()
    }

    /// Allocate a GUID and initialize the object before stamping collision on the live map.
    pub(crate) fn create_object(&mut self, map: &mut CollisionMap, class: i32, at: [i32; 2], room: usize, mode: i32) -> io::Result<u32> {
        let unit = self.population.create_live_object(class, at, room, mode)?;
        // Handed over here, not by the next population pass.
        if self.handed == unit {
            self.handed = unit + 1;
        }
        let shape = self.population.object_shape(class)?;
        let object = WorldObject::from_unit(&self.population.units[unit], shape);
        if let Some((x, y, sx, sy, flag)) = object.stamp {
            map.add_vector(Some(room), x, y, sx, sy, flag);
        }
        let guid = object.guid;
        // A neutral quest object can be created between population passes.
        // Assignment alone is enough unless its initializer requested a mode update.
        if mode == 0 && !self.population.units[unit].object.as_ref().is_some_and(|state| state.do_update) {
            self.quiet_objects.push(guid);
        }
        self.adopt_object(object, unit);
        Ok(guid)
    }

    /// Queue deletion, free the object and release the portal's hold on the room.
    pub(crate) fn free_object(&mut self, map: &mut CollisionMap, guid: u32) {
        if let Some(index) = self.inactive_portals.iter().position(|portal| portal.guid == guid) {
            let portal = self.inactive_portals.swap_remove(index);
            self.population.inactive_objects[portal.room].retain(|record| record.kind != OBJECT || record.class != portal.class || record.guid != guid);
            self.drop_object_events(guid);
            return;
        }
        let Some(index) = self.objects.iter().position(|object| object.guid == guid) else { return };
        let object = self.objects.remove(index);
        self.drop_object_events(guid);
        self.drlg_deletes.push((object.room, UNIT_OBJECT, guid));
        if let Some((x, y, sx, sy, flag)) = object.stamp {
            map.remove_vector(Some(object.room), x, y, sx, sy, flag);
        }
        self.portal_hold[object.room] = false;
    }

    /// Process idle room units newest first. Warps and portals always save. Portals lose their
    /// room link and opening timer but keep the unit itself, including its owner and paired GUID.
    pub(crate) fn save_or_free_objects(&mut self, map: &mut CollisionMap, room: usize, frame: u32) -> io::Result<Vec<(u32, bool)>> {
        let level = self.rooms[room].level;
        let save_level = self.save_monsters.get(level as usize).copied().unwrap_or(false);
        let mut out = Vec::new();
        let mut units: Vec<(u64, bool, u32)> = self
            .room_objects(room)
            .iter()
            .map(|object| (object.room_link, false, object.guid))
            .chain(self.room_warps(room).iter().map(|warp| (warp.room_link, true, warp.guid)))
            .collect();
        units.sort_by(|a, b| b.0.cmp(&a.0));
        for (_, is_warp, guid) in units {
            if is_warp {
                let index = self.warps.iter().position(|warp| warp.guid == guid).expect("room warp");
                let warp = self.warps.remove(index);
                let mode = self.population.units.iter().rev().find(|unit| unit.kind == WARP && unit.guid as u32 == guid).map_or(0, |unit| unit.mode);
                let record = InactiveObject {
                    kind: WARP,
                    class: warp.class,
                    position: warp.position,
                    mode,
                    shrine: 0,
                    guid: 0,
                    drop_item: 0,
                    drop_code: 0,
                    frame,
                };
                self.population.inactive_objects[room].insert(0, record);
                continue;
            }
            let index = self.objects.iter().position(|object| object.guid == guid).expect("room object");
            let mut object = self.objects.remove(index);
            let portal = matches!(object.class, TOWN_PORTAL | RED_PORTAL);
            let shape = object.shape;
            let save = portal
                || ((save_level || object.resurrect) && shape.restore && object.spark & 2 == 0 && (!shape.restore_virgins || object.mode == 0));
            if save {
                // Finish a noncycling opening animation on the unit itself before saving.
                if object.mode == 1 && shape.cycle_anim[1] == 0 && shape.modes[2] != 0 {
                    object.mode = 2;
                    if object.is_owned_red_portal() {
                        object.targetable = shape.selectable[2] != 0;
                    }
                }
                // Split the earliest positive shrine deadline across the GUID and drop code, using
                // zero if absent. Classes 0x3b, 0x3c and 100 save the GUID. Other objects save
                // sparkly chest flags.
                let (record_guid, drop_item) = if shape.sub_class & 1 != 0 {
                    let timer = self
                        .object_events
                        .iter()
                        .filter(|event| event.guid == guid && event.kind == crate::object_timers::slot::DEACTIVATE_SHRINE && (event.at as i32) > 0)
                        .map(|event| event.at)
                        .min()
                        .unwrap_or(0);
                    (timer >> 16, timer & 0xffff)
                } else if portal || object.class == 100 {
                    (guid, 0)
                } else {
                    (0, u32::from(object.spark))
                };
                let record = InactiveObject {
                    kind: OBJECT,
                    class: object.class,
                    position: object.position,
                    mode: i32::from(object.mode),
                    shrine: i32::from(object.shrine),
                    guid: record_guid,
                    drop_item,
                    drop_code: object.drop_code,
                    frame,
                };
                self.population.inactive_objects[room].insert(0, record);
            }
            if let Some((x, y, sx, sy, flag)) = object.take_stamp() {
                map.remove_vector(Some(object.room), x, y, sx, sy, flag);
            }
            if portal {
                self.object_events.retain(|event| event.guid != guid || event.kind != crate::object_timers::slot::OPEN);
                self.object_links.retain(|&linked| linked != guid);
                self.inactive_portals.push(object);
            } else {
                self.drop_object_events(guid);
            }
            out.push((guid, save));
        }
        Ok(out)
    }

    /// Population already stamped collision in room list order. Reattach the original object
    /// without scheduling its initialization events again.
    pub(super) fn relink_portal(&mut self, index: usize) {
        let unit = &self.population.units[index];
        let guid = unit.guid as u32;
        let Some(slot) = self.inactive_portals.iter().position(|portal| portal.guid == guid) else { return };
        let mut portal = self.inactive_portals.swap_remove(slot);
        portal.room = unit.room;
        portal.position = unit.position;
        portal.shrine = unit.object.as_ref().expect("restored portal").shrine as u8;
        portal.stamp = WorldObject::collision_stamp(&portal.shape, portal.mode, portal.position);
        portal.room_link = crate::unit_guids::next_room_link();
        self.object_restores.push((guid, portal.room, portal.class, portal.position));
        if self.clients[portal.room] > 0 {
            self.linked_objects.push(guid);
            if !portal.do_update {
                self.quiet_objects.push(guid);
            }
        }
        self.objects.push(portal);
    }

    fn portal_by_guid(&self, guid: u32) -> Option<&WorldObject> {
        self.object(guid).or_else(|| self.inactive_portals.iter().find(|portal| portal.guid == guid))
    }

    /// The link stores the partner room's tile origin. The first lookup treats that
    /// origin as subtiles. On a miss the tile lookup runs the room's wandering check
    /// even if the partner is still active, and restores any retired units.
    pub(super) fn prepare_portal_pair(
        &mut self,
        map: &mut CollisionMap,
        loot: Option<&mut crate::item::ground::Loot>,
        pair: u32,
    ) -> io::Result<Vec<SpawnSpec>> {
        let Some(room) = self.portal_by_guid(pair).map(|portal| portal.room) else { return Ok(Vec::new()) };
        let origin = self.rooms[room].origin;
        if self.act.iter().any(|&active| self.rooms[active].contains_subtile(origin)) {
            return Ok(Vec::new());
        }
        self.init_room_ex(map, room)?;
        self.set_room_flags_with_items(map, room, loot)
    }

    fn remove_player_portal(&mut self, map: &mut CollisionMap, guid: u32) -> RemovedPortal {
        let level = self.object(guid).map_or(0, |portal| self.rooms[portal.room].level);
        self.free_object(map, guid);
        RemovedPortal { guid, level }
    }

    /// Free the player's portal pair and retain both room levels for the quest callbacks.
    pub(crate) fn destroy_portal_pair(&mut self, map: &mut CollisionMap, client: usize) -> Vec<RemovedPortal> {
        let Some(unique) = self.unique_ids.get(client).copied().flatten() else { return Vec::new() };
        let Some(portal) = self.portal_by_guid(unique).filter(|object| object.class == TOWN_PORTAL) else { return Vec::new() };
        let pair = portal.pair.filter(|&pair| self.portal_by_guid(pair).is_some());
        let mut freed = vec![self.remove_player_portal(map, unique)];
        if let Some(pair) = pair {
            freed.push(self.remove_player_portal(map, pair));
        }
        freed
    }

    /// Explicit destruction outside an item cast can notify quests immediately.
    pub(crate) fn destroy_player_portals(&mut self, area: &mut Area, client: usize) -> Vec<RemovedPortal> {
        let act = crate::quest::act_of_level(self.town_level);
        let removed = area.map_mut().with_act_slice(self.room_base, self.rooms.len(), act, |map| self.destroy_portal_pair(map, client));
        portals_removed(area, &removed);
        removed
    }

    /// Apply the item callbacks after releasing the collision map. Only player casts reset
    /// the arena. Keep pending requests from other acts out of the summit's object pass.
    pub(crate) fn town_portal_quests(&mut self, area: &mut Area, game: &mut Game, cast: &ScrollCast) -> io::Result<()> {
        portals_removed(area, &cast.destroyed);
        let Some((field, town)) = cast.portals else { return Ok(()) };
        for guid in [town, field] {
            if self.object(guid).is_none_or(|portal| self.rooms[portal.room].level != a5q5::ARREAT_SUMMIT) {
                continue;
            }
            let Some(mut quests) = area.st.quests.take() else { return Ok(()) };
            super::act45_live::sync_live_quest_units(self, area, &mut quests);
            let pending = quests.requests.len();
            a5q5::reset_for_summit_unit(&mut quests);
            let requests = quests.requests.split_off(pending);
            area.st.quests = Some(quests);
            for request in requests {
                if !super::object_effects::apply_quest_object_request(self, area, game, &request)?
                    && let Some(q) = area.quests_mut()
                {
                    q.requests.push(request);
                }
            }
        }
        Ok(())
    }

    /// Find a spawn within the act. The caller relocates the unit.
    pub(crate) fn init_level(&mut self, map: &mut CollisionMap, level: i32, masks: i32, size: i32) -> io::Result<Option<(usize, [i32; 2])>> {
        self.spawn_unit(map, level, masks, size)
    }

    /// World room index of the level's spawn location.
    pub(crate) fn act_spawn_room(&mut self, map: &mut CollisionMap, level: i32, masks: i32) -> io::Result<usize> {
        if level == self.town_level {
            // Type 0xd selects the waypoint room. Town preset draws for other types are unsupported
            // here.
            if masks != 0xd {
                return Err(io::Error::new(io::ErrorKind::Unsupported, format!("FindActSpawnLocation(type {masks}) in the town")));
            }
            let Some((room, _)) = self.population.town_waypoint_room()? else {
                return Err(io::Error::new(io::ErrorKind::Unsupported, "FindActSpawnLocation(type 0xd) in a town without a waypoint room"));
            };
            self.init_room_ex(map, room)?;
            return Ok(room);
        }
        Ok(self.wild_spawn_location(map, level, masks)?.0)
    }

    /// Resolve a generated level's spawn room and tile. With Position zero, prefer a waypoint and
    /// fall back to a visible warp. Otherwise type 0xd uses the waypoint and other types use preset
    /// spawn points.
    fn wild_spawn_location(&mut self, map: &mut CollisionMap, level: i32, spawn_type: i32) -> io::Result<(usize, [i32; 2])> {
        let unsupported = |reason: String| io::Error::new(io::ErrorKind::Unsupported, reason);
        let w = self
            .population
            .wild
            .iter()
            .position(|wild| wild.id == level)
            .ok_or_else(|| unsupported(format!("SpawnUnit into level {level}, which the act did not generate")))?;
        let position = self.population.uses_preset_spawns(w);
        if position && spawn_type != 0xd {
            let (room, tile) = self.population.preset_spawn_location(w, spawn_type)?
                .ok_or_else(|| unsupported(format!("SpawnUnit of type {spawn_type} into level {level} with LevelDefs Position")))?;
            self.init_room_ex(map, room)?;
            return Ok((room, tile));
        }
        let (room, waypoint) = self.population.spawn_room(w)?;
        if position && !waypoint {
            // No waypoint room exists for this destination.
            return Err(unsupported(format!("SpawnUnit of type 0xd into level {level} without a waypoint room")));
        }
        self.init_room_ex(map, room)?;
        let at = self.population.spawn_position(room, waypoint)?;
        Ok((room, at))
    }

    /// Select a town preset or generated level spawn for this unit size.
    fn spawn_unit(&mut self, map: &mut CollisionMap, level: i32, spawn_type: i32, size: i32) -> io::Result<Option<(usize, [i32; 2])>> {
        if level != self.town_level {
            let (room, tile) = self.wild_spawn_location(map, level, spawn_type)?;
            let mut point = [tile[0] * 5 + 3, tile[1] * 5 + 3];
            if free_coords::with_neighbour_rooms(map, Some(room), &mut point, size, 0x1c09, false).is_none() {
                return Err(io::Error::other("SpawnUnit found no free coordinates (the source halts)"));
            }
            return Ok(map.find_better_nearby_room(Some(room), point[0], point[1]).map(|room| (room, point)));
        }
        // Spawn type 0xd uses the waypoint room when Position is set.
        if spawn_type == 0xd {
            let Some((room, tile)) = self.population.town_waypoint_room()? else {
                // A missing waypoint leaves no room to initialize.
                return Err(io::Error::new(io::ErrorKind::Unsupported, "SpawnUnit of type 0xd into a town without a waypoint room"));
            };
            let Some(tile) = tile else {
                return Err(io::Error::new(io::ErrorKind::Unsupported, "SpawnUnit of type 0xd into a town waypoint room without a waypoint preset"));
            };
            self.init_room_ex(map, room)?;
            let mut point = [tile[0] * 5 + 3, tile[1] * 5 + 3];
            if free_coords::with_neighbour_rooms(map, Some(room), &mut point, size, 0x1c09, false).is_none() {
                return Err(io::Error::other("SpawnUnit found no free coordinates (the source halts)"));
            }
            return Ok(map.find_better_nearby_room(Some(room), point[0], point[1]).map(|room| (room, point)));
        }
        let wanted = SPAWN_GROUPS.get(spawn_type as usize).copied().ok_or_else(|| io::Error::other("spawn type out of gaSpawnPointGroupTable"))?;
        let points: Vec<([i32; 2], i32)> = self.town_spawn_points().iter().map(|point| (point.tile, point.spawn_type)).collect();
        let matches: Vec<usize> = points
            .iter()
            .enumerate()
            .filter(|&(_, &(_, kind))| {
                kind == spawn_type || (wanted.0 && SPAWN_GROUPS.get(kind as usize).is_some_and(|group| group.1 == wanted.1))
            })
            .map(|(index, _)| index)
            .collect();
        let index = if matches.is_empty() { 0 } else { matches[self.town_level_seed.draw_below(matches.len() as i32) as usize] };
        let Some(&(tile, _)) = points.get(index) else {
            return Err(io::Error::other("the Act I town has no preset spawn point"));
        };
        let room = self.town_room_of_tile(tile).ok_or_else(|| io::Error::other("town spawn point outside every room"))?;
        // Initialize the room containing the chosen spawn.
        self.init_room_ex(map, room)?;
        let mut point = [tile[0] * 5 + 3, tile[1] * 5 + 3];
        if free_coords::with_neighbour_rooms(map, Some(room), &mut point, size, 0x1c09, false).is_none() {
            return Err(io::Error::other("SpawnUnit found no free coordinates (the source halts)"));
        }
        Ok(map.find_better_nearby_room(Some(room), point[0], point[1]).map(|room| (room, point)))
    }

    /// Link the return portal and return its GUID.
    pub(crate) fn link_portal(
        &mut self,
        map: &mut CollisionMap,
        field: u32,
        town_level: i32,
        placement: PortalReturn,
        spawns: &mut Vec<SpawnSpec>,
    ) -> io::Result<Option<u32>> {
        let spawned = self.spawn_unit(map, town_level, SPAWN_TOWN_PORTAL, PORTAL_SIZE)?;
        if let Some((room, _)) = spawned {
            spawns.extend(self.set_some_room_flags(map, room)?);
        }
        let Some((spawn_room, spawn_point)) = spawned else {
            if !self.object(field).is_some_and(WorldObject::is_owned_red_portal) {
                self.free_object(map, field);
            }
            return Ok(None);
        };
        let (mut room, mut point) = (spawn_room, spawn_point);
        if placement == PortalReturn::Tyrael
            && let Some((tyrael_room, tyrael_point)) = self.spawn_unit(map, LUT_GHOLEIN, SPAWN_TYRAEL, PORTAL_SIZE)?
        {
            spawns.extend(self.set_some_room_flags(map, tyrael_room)?);
            // Probe the ordinary point from Tyrael's room. On success resolve his preset
            // point from the room found by the probe, restoring the ordinary pair on a miss.
            if let Some(found) = free_coords::with_increment(map, Some(tyrael_room), &mut point, PORTAL_SIZE, 0xbe11, 7) {
                if let Some(resolved) = map.find_better_nearby_room(Some(found), tyrael_point[0], tyrael_point[1]) {
                    (room, point) = (resolved, tyrael_point);
                } else {
                    point = spawn_point;
                }
            }
        }
        let room = match free_coords::with_increment(map, Some(room), &mut point, PORTAL_SIZE, 0xbe11, 5) {
            Some(room) => room,
            None => match self.spawn_unit(map, town_level, SPAWN_TOWN_PORTAL, PORTAL_SIZE)? {
                Some((room, _)) => room,
                None => spawn_room,
            },
        };
        let Some(field_object) = self.object(field) else { return Ok(None) };
        let class = field_object.class;
        let field_level = self.rooms[field_object.room].level;
        if field_level > 0xff {
            return Err(io::Error::other("LinkPortal: source level above 0xff (the source halts)"));
        }
        let town = self.create_object(map, class, point, room, 2)?;
        let object = self.object_mut(town).expect("created");
        object.shrine = field_level as u8;
        object.portal_flags |= 3;
        object.mode = 2;
        object.pair = Some(field);
        self.object_mut(field).expect("linked").pair = Some(town);
        Ok(Some(town))
    }

    /// Open the field portal in mode 1, set flags 3 on its linked partner and hold both rooms.
    pub(crate) fn spawn_portal(&mut self, map: &mut CollisionMap, room: usize, at: [i32; 2], level: i32, class: i32, spawns: &mut Vec<SpawnSpec>) -> io::Result<Option<(u32, u32)>> {
        self.spawn_portal_from(map, room, at, level, class, true, spawns)
    }

    /// [`Self::spawn_portal`]; without `search` the portal stands at `at` as it is, with no
    /// search for a free spot around it (the missile portals).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn spawn_portal_from(
        &mut self,
        map: &mut CollisionMap,
        room: usize,
        at: [i32; 2],
        level: i32,
        class: i32,
        search: bool,
        spawns: &mut Vec<SpawnSpec>,
    ) -> io::Result<Option<(u32, u32)>> {
        let Some((spawn_room, point)) = self.portal_location(map, room, at, search)? else { return Ok(None) };
        self.spawn_portal_at(map, spawn_room, point, level, class, PortalReturn::Standard, spawns)
    }

    fn portal_location(&self, map: &mut CollisionMap, room: usize, at: [i32; 2], search: bool) -> io::Result<Option<(usize, [i32; 2])>> {
        let mut point = at;
        if search {
            let field = self.field.as_deref().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "expfield.d2 is missing"))?;
            if free_coords::with_field(map, Some(room), &mut point, field, at, PORTAL_SIZE, 0x3e01, 0xc01, false).is_none() {
                return Ok(None);
            }
        }
        Ok(map.find_better_nearby_room(Some(room), point[0], point[1]).map(|room| (room, point)))
    }

    /// The field search is complete. A quest may supply a special return placement.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn spawn_portal_at(
        &mut self,
        map: &mut CollisionMap,
        spawn_room: usize,
        point: [i32; 2],
        level: i32,
        class: i32,
        placement: PortalReturn,
        spawns: &mut Vec<SpawnSpec>,
    ) -> io::Result<Option<(u32, u32)>> {
        let portal = self.create_object(map, class, point, spawn_room, 1)?;
        // Override the default destination 0x79 so town-side red portals announce and use their
        // actual level, including the Cow Level and Pandemonium destinations.
        if class == RED_PORTAL && level != self.town_level {
            self.object_mut(portal).expect("created").shrine = level as u8;
        }
        // Request a state update even though the portal already starts in mode 1.
        let Some(town) = self.link_portal(map, portal, level, placement, spawns)? else { return Ok(None) };
        self.object_mut(town).expect("linked").portal_flags |= 3;
        self.portal_hold[spawn_room] = true;
        let town_room = self.object(town).expect("linked").room;
        self.portal_hold[town_room] = true;
        Ok(Some((portal, town)))
    }

    /// Open a quest red portal (0x3c). The test route links the Blood Moor to town.
    pub(crate) fn spawn_red_portal(&mut self, map: &mut CollisionMap, room: usize, at: [i32; 2], level: i32) -> io::Result<(Option<(u32, u32)>, Vec<SpawnSpec>)> {
        let mut spawns = Vec::new();
        let portals = self.spawn_portal(map, room, at, level, RED_PORTAL, &mut spawns)?;
        Ok((portals, spawns))
    }

    /// Native Red Portal destinations must belong to this act. A failed return
    /// leaves the town end standing without spending the recipe's allowance.
    pub(super) fn open_cube_red_portal(
        &mut self,
        map: &mut CollisionMap,
        room: usize,
        at: [i32; 2],
        owner: u32,
        level: u8,
    ) -> io::Result<Option<(u32, u32, Vec<SpawnSpec>)>> {
        let Some((found, point)) = super::act45_live::find_spawnable_location(map, room, at, 3, 0x400, 100) else {
            return Ok(None);
        };
        let target = i32::from(level);
        let Some(wild) = self.population.wild.iter().position(|wild| wild.id == target) else { return Ok(None) };
        let Some((town_room, point)) = self.portal_location(map, found, point, true)? else { return Ok(None) };
        // Neutral initialization starts the animation and schedules the opening event.
        let town = self.create_object(map, RED_PORTAL, point, town_room, 0)?;
        self.object_mut(town).expect("created").timer_owner = Some(owner);
        let mut spawns = Vec::new();
        let linked = if self.population.uses_preset_spawns(wild) && self.population.has_preset_spawn(target, SPAWN_TOWN_PORTAL) {
            self.link_portal(map, town, target, PortalReturn::Standard, &mut spawns)
        } else {
            Ok(None)
        };
        let Ok(Some(destination)) = linked else {
            let near = self.object_mut(town).expect("created");
            near.assign_on_update = true;
            near.do_update = true;
            self.link_object_update(town);
            return linked.map(|_| None);
        };
        self.object_mut(town).expect("linked").shrine = level;
        let far = self.object_mut(destination).expect("linked");
        far.timer_owner = Some(owner);
        let far_room = far.room;
        self.portal_hold[town_room] = true;
        self.portal_hold[far_room] = true;
        Ok(Some((town, destination, spawns)))
    }

    /// The three-keys cube output (special output 2): a permanent red portal from Harrogath on
    /// Hell to one of Matron's Den, Forgotten Sands and Furnace of Pain not yet opened in this
    /// game. Once all three are open the transmute is refused at once; otherwise one draw of
    /// the cuber's seed picks the level (see [`pick_mini_uber`]) before the town and difficulty
    /// checks, and the portal stands at the free spot nearest the cuber. `None` refuses.
    pub(crate) fn open_pandemonium_portal(
        &mut self,
        map: &mut CollisionMap,
        room: usize,
        at: [i32; 2],
        difficulty: u8,
        cuber_seed: &mut Seed,
    ) -> io::Result<Option<(i32, u32, u32, Vec<SpawnSpec>)>> {
        use crate::preset_resources::act45::ubers::MINI_UBER_LEVELS;
        if self.pandemonium_portals.iter().all(|&opened| opened) {
            return Ok(None);
        }
        let Some(slot) = pick_mini_uber(self.pandemonium_portals, cuber_seed.draw()) else {
            return Ok(None);
        };
        let target = MINI_UBER_LEVELS[slot];
        let Some((town_portal, dest_portal, spawns)) = self.open_harrogath_portal(map, room, at, difficulty, target)? else {
            return Ok(None);
        };
        self.pandemonium_portals[slot] = true;
        Ok(Some((target, town_portal, dest_portal, spawns)))
    }

    /// The three-organs cube output (special output 3): a permanent red portal from Harrogath on
    /// Hell to Uber Tristram, once per game, at the free spot nearest the cuber. `None` refuses.
    pub(crate) fn open_pandemonium_finale_portal(
        &mut self,
        map: &mut CollisionMap,
        room: usize,
        at: [i32; 2],
        difficulty: u8,
    ) -> io::Result<Option<(u32, u32, Vec<SpawnSpec>)>> {
        use crate::preset_resources::act45::UBER_TRISTRAM;
        if self.uber_tristram_portal {
            return Ok(None);
        }
        let Some(opened) = self.open_harrogath_portal(map, room, at, difficulty, UBER_TRISTRAM)? else {
            return Ok(None);
        };
        self.uber_tristram_portal = true;
        Ok(Some(opened))
    }

    /// The red portal of a Pandemonium cube output: only in Harrogath on Hell, at the free spot
    /// (size 3, mask 0x400, 100 rings) nearest `at`.
    fn open_harrogath_portal(
        &mut self,
        map: &mut CollisionMap,
        room: usize,
        at: [i32; 2],
        difficulty: u8,
        level: i32,
    ) -> io::Result<Option<(u32, u32, Vec<SpawnSpec>)>> {
        use crate::preset_resources::act45::HARROGATH;
        if difficulty != 2 || self.rooms.get(room).is_none_or(|r| r.level != HARROGATH) {
            return Ok(None);
        }
        let Some((found, point)) = super::act45_live::find_spawnable_location(map, room, at, 3, 0x400, 100) else {
            return Ok(None);
        };
        let (portals, spawns) = self.spawn_red_portal(map, found, point, level)?;
        Ok(portals.map(|(town_portal, dest_portal)| (town_portal, dest_portal, spawns)))
    }

    /// An itemless cast keeps the old pair in place during both placement searches.
    pub(crate) fn town_portal_skill(&mut self, map: &mut CollisionMap, client: usize, player_guid: u32, room: usize, at: [i32; 2]) -> io::Result<ScrollCast> {
        let mut cast = ScrollCast::default();
        let Some((field_room, point)) = self.portal_location(map, room, at, true)? else { return Ok(cast) };
        if self.rooms[field_room].level == self.town_level {
            return Ok(cast);
        }
        cast.portals = self.spawn_portal_at(map, field_room, point, self.town_level, TOWN_PORTAL, PortalReturn::Standard, &mut cast.spawns)?;
        if let Some((field, town)) = cast.portals {
            cast.destroyed = self.destroy_portal_pair(map, client);
            // Removing an old end releases its room, which can also contain the new end.
            for guid in [field, town] {
                let room = self.object(guid).expect("spawned").room;
                self.portal_hold[room] = true;
            }
            self.assign_town_portal(client, player_guid, field, town);
        }
        Ok(cast)
    }

    fn assign_town_portal(&mut self, client: usize, player_guid: u32, field: u32, town: u32) {
        self.unique_ids[client] = Some(field);
        for guid in [field, town] {
            self.object_mut(guid).expect("spawned").timer_owner = Some(player_guid);
        }
    }

    /// Refuse town portal scrolls in town and Uber Tristram (0x88).
    pub(crate) fn town_portal_scroll(&mut self, map: &mut CollisionMap, client: usize, player_guid: u32, room: usize, at: [i32; 2]) -> io::Result<ScrollCast> {
        let mut cast = ScrollCast::default();
        let level = self.rooms[room].level;
        if level == self.town_level || level == crate::preset_resources::act45::UBER_TRISTRAM {
            cast.in_town = true;
            return Ok(cast);
        }
        cast.destroyed = self.destroy_portal_pair(map, client);
        cast.portals = self.spawn_portal(map, room, at, self.town_level, TOWN_PORTAL, &mut cast.spawns)?;
        if let Some((field, town)) = cast.portals {
            self.assign_town_portal(client, player_guid, field, town);
        }
        Ok(cast)
    }

    /// Check object mode, distance, interaction range and collision. This caller cannot walk to a
    /// distant object.
    pub(crate) fn can_operate(&self, map: &mut CollisionMap, guid: u32, player_room: usize, at: [i32; 2]) -> Result<(), &'static str> {
        match self.interact_or_walk(map, guid, player_room, at)? {
            true => Ok(()),
            false => Err("walk start for a distant object is unsupported"),
        }
    }

    /// Return true for immediate interaction, false when the player must walk closer, or an error
    /// on refusal.
    pub(crate) fn interact_or_walk(&self, map: &mut CollisionMap, guid: u32, player_room: usize, at: [i32; 2]) -> Result<bool, &'static str> {
        let Some(object) = self.object(guid) else { return Err("no such object") };
        if object.mode >= OPERATE_MODE_LIMIT {
            return Err("object mode out of range");
        }
        let distance = unit_distance(at.map(|v| v as u16), PLAYER_SIZE, object.position.map(|v| v as u16), object.shape.size[0]);
        if distance > OPERATE_DISTANCE {
            return Err("object beyond the interact distance");
        }
        Ok(object.in_interact_range(at, PLAYER_SIZE)
            && !object.interaction_blocked(map, object.room, Some(player_room), (at[0], at[1]), PLAYER_SIZE))
    }

    /// Resolve portal access and destination using the current tick, hostility status, party
    /// membership and current difficulty quest record.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn operate_portal(
        &mut self,
        map: &mut CollisionMap,
        loot: Option<&mut crate::item::ground::Loot>,
        client: usize,
        player_guid: u32,
        player_room: usize,
        guid: u32,
        tick: u32,
        hostile: Hostility,
        party: &dyn Fn(u32) -> Option<u16>,
        quest_record: &[u16],
        expansion: bool,
        spawns: &mut Vec<SpawnSpec>,
    ) -> io::Result<PortalOperate> {
        let Some(victim) = self.object(guid).cloned() else { return Ok(PortalOperate::Refused("no such object")) };
        if victim.is_owned_red_portal() && victim.mode != 2 {
            return Ok(PortalOperate::Refused("red portal is not open"));
        }
        // A hostile opponent restricts entry to the player's own portal.
        if hostile.has_hostile_player && victim.timer_owner != Some(player_guid) {
            return Ok(PortalOperate::Refused(REFUSED_HOSTILE_PLAYER));
        }
        if hostile.delay_tick.wrapping_add(HOSTILE_DELAY_MS) > tick {
            return Ok(PortalOperate::Refused("hostile delay"));
        }
        if let Some(owner) = victim.timer_owner
            && owner != player_guid
            // A permanent pair survives the cuber's departure.
            && (!victim.is_owned_red_portal() || party(owner).is_some())
        {
            let attacker_party = party(player_guid).unwrap_or(u16::MAX);
            if attacker_party == u16::MAX {
                return Ok(PortalOperate::Refused("another player's portal without a party"));
            }
            if party(owner).is_some_and(|owner_party| owner_party != attacker_party) {
                return Ok(PortalOperate::Refused("another party's portal"));
            }
        }
        if let Some(pair) = victim.pair {
            spawns.extend(self.prepare_portal_pair(map, loot, pair)?);
        }
        let pair = victim.pair.and_then(|pair| self.object(pair).cloned());
        if victim.is_owned_red_portal() && pair.is_none() {
            return Ok(PortalOperate::Refused("missing return portal"));
        }
        let Some(&quest_flags) = self.quest_flags.get(usize::from(victim.shrine)) else {
            return Ok(PortalOperate::Refused("no LevelDefs line"));
        };
        let unique = self.unique_ids.get(client).copied().flatten();
        let use_pair = if victim.class == TOWN_PORTAL {
            if unique == Some(guid) {
                true
            } else if let Some(pair) = &pair {
                if unique != Some(pair.guid) {
                    let quest = quest_flags[usize::from(expansion)];
                    if quest > 0 && quest_record.get(quest as usize).is_none_or(|&word| word & 1 == 0) {
                        return Ok(PortalOperate::Refused("the destination's quest is not completed"));
                    }
                }
                true
            } else {
                false
            }
        } else {
            true
        };
        let (room, point) = match pair.filter(|_| use_pair) {
            Some(pair) => (Some(pair.room), pair.position),
            None => match self.spawn_unit(map, i32::from(victim.shrine), SPAWN_ANY, PORTAL_SIZE)? {
                Some((room, point)) => (Some(room), point),
                None => (None, [0, 0]),
            },
        };
        if let Some(object) = self.object_mut(guid) {
            object.portal_flags |= 5;
        }
        let entered = (self.rooms[player_room].level == self.town_level)
            .then(|| (self.rooms[player_room].level, room.map_or(0, |room| self.rooms[room].level)));
        Ok(PortalOperate::Destination { room, point, entered })
    }

    /// Resolving a detached partner initializes its room before the traveler arrives.
    /// Restore its ground items on this frame, even when the approach completed after
    /// room preparation. Other allocated rooms still await their population pass.
    pub(crate) fn restore_portal_items(&mut self, area: &mut Area, guid: u32, game: &mut Game) {
        if self.restored_item_rooms.is_empty() {
            return;
        }
        let Some(pair) = self.object(guid).and_then(|portal| portal.pair) else { return };
        let Some(room) = self.object(pair).map(|portal| portal.room) else { return };
        if let Some(index) = self.restored_item_rooms.iter().position(|&pending| pending == room) {
            self.restored_item_rooms.remove(index);
            area.restore_room_items(self.global_room(room) as u32, game);
            // Relocation can reveal the room before the next population pass. Apply
            // the monsters' original placement stamps before walking its unit list.
            super::host::link_population(self, area, game, &[], &[]);
        }
    }

    /// After relocation, schedule event 1 at the end of the opening animation for an unpaired or
    /// red portal still in mode 1. Returning through the owner's town portal closes the pair.
    /// Report freed portals in entry order and whether event 1 was armed.
    pub(crate) fn close_after_entry(&mut self, map: &mut CollisionMap, client: usize, guid: u32) -> (Vec<RemovedPortal>, bool) {
        let Some(victim) = self.object(guid).cloned() else { return (Vec::new(), false) };
        let pair = victim.pair.filter(|&pair| self.object(pair).is_some());
        match pair {
            Some(pair) if victim.class != RED_PORTAL => {
                if self.unique_ids.get(client).copied().flatten() == Some(pair) {
                    return (vec![self.remove_player_portal(map, guid), self.remove_player_portal(map, pair)], false);
                }
                (Vec::new(), false)
            }
            _ if victim.mode == 1 => {
                let frame = self.frame.wrapping_add(victim.shape.mode_end(1));
                self.set_object_event(guid, 1, frame);
                (Vec::new(), true)
            }
            _ => (Vec::new(), false),
        }
    }

    /// The player's saved portal GUID refers to the field end, even after travel.
    pub(crate) fn player_portal_level(&self, client: usize) -> Option<i32> {
        let guid = self.unique_ids.get(client).copied().flatten()?;
        Some(self.rooms[self.object(guid)?.room].level)
    }

    /// The player's portal and its linked partner, when present.
    pub(crate) fn own_portals(&self, client: usize) -> Option<(u32, Option<u32>)> {
        let unique = self.unique_ids.get(client).copied().flatten()?;
        let portal = self.portal_by_guid(unique)?;
        Some((unique, portal.pair))
    }
}

/// Player event sound (0x2C).
pub(crate) fn player_sound(guid: u32, sound: u16) -> Vec<u8> {
    ServerMessage::PlaySound(s2c::PlaySound { unit_type: UNIT_PLAYER, unit_id: guid, sound }).encode()
}

/// Teleport position update (0x15).
pub(crate) fn reassign(guid: u32, [x, y]: [u16; 2]) -> Vec<u8> {
    ServerMessage::Reassign(s2c::Reassign { unit_type: UNIT_PLAYER, unit_id: guid, x, y, reassign: 1 }).encode()
}

/// The mini-Uber level slot (index into `MINI_UBER_LEVELS`) a key transmute opens: `draw`
/// modulo 3 picks Matron's Den, Forgotten Sands or Furnace of Pain; an opened pick moves on to the
/// next one in that order, wrapping around. `None` once all three are open.
pub(crate) fn pick_mini_uber(opened: [bool; 3], draw: u32) -> Option<usize> {
    let first = (draw % 3) as usize;
    (0..3).map(|step| (first + step) % 3).find(|&slot| !opened[slot])
}
