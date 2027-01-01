use std::num::NonZeroU32;

use d2_gs::{
    d2gs_messages::{FrameLen, ServerMessage, s2c_frame_len},
    d2r::{Event as NativeEvent, WarlockMinion, WarlockState},
    monsters::{AssignStop, AssignTables, MonsterClassId, SuperUniqueId, decode_assign_bits},
};
use d2_save::{
    d2r::D2rSave,
    layout::d2r_item_lists::DemonSection,
};

use super::native_roots;
use crate::{
    character::{
        live_world::{LiveData, LiveWorld},
        native_load::{NativeAdmission, NativeTables},
        native_starter,
        native_write::write_native,
    },
    data_source::DataRoot,
    egress::frame::STATE_IN_GAME,
    monster::{
        ai::{UNIT_MONSTER, UNIT_PLAYER},
        live::{
            combat::{
                bound_demon::{BoundDemonOrigin, BoundDemonSave, DEMON_TYPE_STANDARD, DEMON_TYPE_SUPER_UNIQUE},
                skill_bind::BIND,
                summon::montype,
            },
            stat,
        },
    },
    multi_peer::{ConnectionId, LiveDeparture, Peer, PeerIdentity},
    save_transfer::UploadGameSpec,
    session::{ApplicationLoad, egress_frames::queue_load_into},
};

const WARLOCK_PEER: Peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
const OBSERVER_PEER: Peer = Peer { identity: PeerIdentity(2), connection: ConnectionId(2) };
const WARLOCK_CLASS: u8 = 7;
const FALLEN_CLASS: u16 = 20;
const RAKANISHU_BOSS_NO: u16 = 3;

struct Harness {
    root: DataRoot,
    data: LiveData,
    tables: NativeTables,
}

impl Harness {
    fn new(root: DataRoot) -> Self {
        let data = LiveData::load(&root, true, 0).unwrap();
        let tables = NativeTables::read(&mut root.open(true).unwrap()).unwrap();
        Self { root, data, tables }
    }

    fn starter(&self, name: &str, class: u8, edition: u8) -> Vec<u8> {
        let mut source = self.root.open(true).unwrap();
        native_starter::create_for_edition(&mut source, name, class, edition, false, false, 1, 1).unwrap()
    }

    fn admit_into(
        &self,
        world: &mut LiveWorld,
        peer: Peer,
        unit_id: u32,
        bytes: &[u8],
        name: &str,
        edition: u8,
    ) -> (NativeAdmission, crate::character::live_world::LiveSave) {
        let spec = UploadGameSpec { char_name: name, expansion: true, hardcore: false, difficulty: 0, ladder: false, is_bnet: false };
        let mut admission = NativeAdmission::from_network_save(bytes, &spec, edition, &self.tables).unwrap().unwrap();
        let uid = NonZeroU32::new(unit_id).unwrap();
        let ApplicationLoad::ReadyGrouped(load) = admission.load_for_peer(uid).unwrap() else { panic!("native load") };
        let player = admission.live_player(uid).unwrap();
        let client = player.client.clone();
        world.admit(peer, client, &player, &load, admission.load_priming_at(), &queue_load_into).unwrap();
        let original = world.save_state(peer);
        (admission, original)
    }

    fn world_for(&self, bytes: &[u8], name: &str, edition: u8) -> LiveWorld {
        let spec = UploadGameSpec { char_name: name, expansion: true, hardcore: false, difficulty: 0, ladder: false, is_bnet: false };
        let admission = NativeAdmission::from_network_save(bytes, &spec, edition, &self.tables).unwrap().unwrap();
        let player = admission.live_player(NonZeroU32::MIN).unwrap();
        LiveWorld::create_from(Some(self.data.clone()), &self.root, &player, 1).unwrap()
    }
}

fn step_until_in_game(world: &mut LiveWorld, client_index: usize) {
    for _ in 0..30 {
        world.frame(world.game.frame + 1, Default::default()).unwrap();
        if world.game.clients[client_index].connection_state == STATE_IN_GAME {
            return;
        }
    }
    panic!("client {client_index} did not reach STATE_IN_GAME");
}

struct CountsTables([u8; 16]);

impl AssignTables for CountsTables {
    fn comp_info(&self, _: MonsterClassId, component: usize) -> Option<u32> {
        self.0.get(component).copied().map(u32::from)
    }

    fn stat_send_bits(&self, _: u16) -> Option<(u8, u8)> {
        None
    }
}

fn queued_peer_frames(world: &LiveWorld, peer: Peer) -> (Vec<ServerMessage>, Vec<NativeEvent>) {
    let index = world.slots.iter().position(|s| s.as_ref().is_some_and(|slot| slot.peer == peer)).unwrap();
    let mut s2c = Vec::new();
    let mut native = Vec::new();
    for node in world.game.clients[index].queue.chain() {
        let mut rest = node.as_slice();
        while !rest.is_empty() {
            if let Ok(Some(len)) = d2_gs::d2r::frame_len(rest) {
                native.push(NativeEvent::decode(&rest[..len]).unwrap());
                rest = &rest[len..];
                continue;
            }
            let FrameLen::Complete(len) = s2c_frame_len(rest) else {
                panic!("incomplete S2C frame {rest:02x?}");
            };
            s2c.push(ServerMessage::decode(&rest[..len]).unwrap());
            rest = &rest[len..];
        }
    }
    (s2c, native)
}

#[test]
fn bound_demon_persists_across_rejoin_and_clears_on_death_or_consume() {
    for root in native_roots() {
        let h = Harness::new(root);
        let tables = h.tables.save_tables();
        let starter_warlock = h.starter("Warlock", WARLOCK_CLASS, 3);
        let starter_observer = h.starter("Ally", 1, 3);

        // Give the Warlock Bind Demon rank 14 before Game 1.
        let mut save = D2rSave::parse_native(&starter_warlock, tables).unwrap();
        let bind_slot = {
            let mut source = h.root.open(true).unwrap();
            let skills = crate::character::skill_catalog_bin::read(&mut source).unwrap();
            skills.bootstrap(&crate::character::stat_cost_bin::read(&mut source).unwrap(), WARLOCK_CLASS, || Ok(99)).unwrap();
            // Warlock class skills start at 373 in native skills.txt, so BIND (382) is rank slot 9.
            (BIND - 373) as usize
        };
        save.skills.ranks[bind_slot] = 14;
        let warlock_bytes = save.encode_native(tables).unwrap();

        // Game 1: bind an elite Unique Fallen with affixes and partial HP, then leave and save.
        let mut world1 = h.world_for(&warlock_bytes, "Warlock", 3);
        let (adm1, orig1) = h.admit_into(&mut world1, WARLOCK_PEER, 1, &warlock_bytes, "Warlock", 3);
        step_until_in_game(&mut world1, 0);
        let bind_pet_type = world1.area.st.combat.rules.as_ref().unwrap().skills[BIND as usize].pettype as u8;
        assert!(bind_pet_type > 0);
        let owner_unit = world1.area.st.units.iter().find(|u| u.kind == UNIT_PLAYER && u.client == Some(0)).unwrap().id;
        let owner_pos = world1.area.st.units[owner_unit as usize].pos;
        let owner_room = world1.area.st.units[owner_unit as usize].room.unwrap();
        let seed_demon = BoundDemonSave {
            demon_type: DEMON_TYPE_STANDARD,
            class_id: FALLEN_CLASS,
            name_seed: 0xBEEF,
            mon_flags: montype::UNIQUE,
            origin: BoundDemonOrigin {
                num_stats: 16,
                difficulty: 0,
                game_version: 3,
                game_type: 3,
                level_id: 2,
                monster_level: 19,
                player_count: 1,
                ..Default::default()
            },
            components: [0; 16],
            mon_umod: [5, 6, 27, 30, 0, 0, 0, 0, 0],
            stats: vec![
                (stat::HITPOINTS as u16, 0, 180 << 8),
                (stat::MAXHP as u16, 0, 300 << 8),
                (stat::LEVEL as u16, 0, 19),
                (stat::EXPERIENCE as u16, 0, 1234),
                (351, 0, 14),
            ],
        };
        let spawned = world1
            .area
            .respawn_bound_demon(0, &seed_demon, 5001, (3, 4), owner_pos, owner_room)
            .expect("initial bound demon spawned");
        assert_eq!(world1.area.st.units[spawned as usize].stat(stat::HITPOINTS), 300 << 8);
        world1.area.st.units[spawned as usize].set(stat::HITPOINTS, 180 << 8);
        world1.depart(WARLOCK_PEER, LiveDeparture::Left);
        let saved_with_demon = write_native(adm1.save(), &orig1, &world1.save_state(WARLOCK_PEER), 0, tables).unwrap();
        let parsed = D2rSave::parse_native(&saved_with_demon, tables).unwrap();
        let sec = parsed.items.tail.as_ref().unwrap().demon.as_ref().unwrap();
        assert_eq!((sec.section_version, sec.present), (1, 1));
        let decoded = BoundDemonSave::from_d2s(sec.demon.as_ref().unwrap(), tables).unwrap();
        assert_eq!((decoded.demon_type, decoded.class_id, decoded.mon_flags, decoded.name_seed), (DEMON_TYPE_STANDARD, FALLEN_CLASS, montype::UNIQUE, 0xBEEF));
        assert_eq!(&decoded.mon_umod[..5], &[5, 6, 27, 30, 0]);
        assert_eq!(decoded.stat(stat::HITPOINTS as u16), Some(180 << 8));
        assert_eq!(decoded.stat(stat::MAXHP as u16), Some(300 << 8));
        assert_eq!(decoded.stat(351), None);

        // Game 2: rejoin with Warlock and an Observer peer, verify respawn + replication.
        {
            let mut world2 = h.world_for(&starter_observer, "Ally", 3);
            let _ = h.admit_into(&mut world2, OBSERVER_PEER, 2, &starter_observer, "Ally", 3);
            step_until_in_game(&mut world2, 0);
            world2.flush(OBSERVER_PEER, false);

            let (adm2, orig2) = h.admit_into(&mut world2, WARLOCK_PEER, 1, &saved_with_demon, "Warlock", 3);
            step_until_in_game(&mut world2, 1);

            let owner = world2.area.st.units.iter().find(|u| u.kind == UNIT_PLAYER && u.client == Some(1)).unwrap();
            let demon_guid = world2.area.st.combat.summon.pets[&owner.id][usize::from(bind_pet_type)].pets[0];
            let demon = world2.area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == demon_guid).unwrap();
            assert_eq!(demon.class_id, i32::from(FALLEN_CLASS));
            assert_eq!(demon.room, owner.room);
            assert!((demon.pos.0 - owner.pos.0).abs() <= 8 && (demon.pos.1 - owner.pos.1).abs() <= 8);
            assert_eq!(demon.stat(stat::MAXHP), 300 << 8);
            assert_eq!(demon.stat(stat::HITPOINTS), 300 << 8);
            assert_eq!(demon.stat(stat::LEVEL), 19);
            assert_eq!(world2.area.st.combat.summon.mon_type.get(&demon.id).copied(), Some(montype::UNIQUE));
            assert_eq!(world2.area.st.combat.monskill.name_seed.get(&demon.id).copied(), Some(0xBEEF));
            assert_eq!(world2.area.st.combat.summon.umods.get(&demon.id).map(Vec::as_slice), Some(&[5u8, 6, 27, 30][..]));
            assert_eq!(world2.area.st.combat.warlock.minion_level(demon_guid), Some(14));

            // Verify both Warlock and Observer received 0x7A pet-add + 0xAC AssignNpc with umods.
            let demon_counts = CountsTables(world2.area.st.class_rules(demon.id).class.components.counts);
            for peer in [WARLOCK_PEER, OBSERVER_PEER] {
                let (msgs, native) = queued_peer_frames(&world2, peer);
                assert!(
                    msgs.iter().any(|m| matches!(
                        m,
                        ServerMessage::PetUpdate(p)
                            if p.add == 1
                                && p.pet_type == bind_pet_type
                                && p.monstats == FALLEN_CLASS
                                && p.owner_id == 1
                                && p.pet_id == demon_guid
                    )),
                    "missing 0x7A pet-add for {peer:?}"
                );
                let assign = msgs
                    .iter()
                    .find_map(|m| match m {
                        ServerMessage::AssignNpc(n) if n.unit_id == demon_guid => Some(n),
                        _ => None,
                    })
                    .expect("missing 0xAC AssignNpc for respawned bound demon");
                assert_eq!(assign.class_id, FALLEN_CLASS);
                let bits = decode_assign_bits(MonsterClassId(assign.class_id), &assign.bits, Some(&demon_counts));
                assert_eq!(bits.stop, AssignStop::Complete);
                assert_eq!(bits.stored_owner, Some(1));
                let unique = bits.unique.expect("unique block present in 0xAC");
                assert!(unique.unique);
                assert_eq!(unique.name_seed, 0xBEEF);
                assert_eq!(unique.umods, vec![5, 6, 27, 30]);
                if peer == WARLOCK_PEER {
                    assert!(msgs.iter().any(|m| matches!(
                        m,
                        ServerMessage::AllyPartyInfo(a) if a.is_player == 0 && a.unit_id == demon_guid as i32
                    )));
                    assert!(native.iter().any(|e| matches!(
                        e,
                        NativeEvent::WarlockState(WarlockState { owner_id: 1, minions })
                            if minions.contains(&WarlockMinion {
                                unit_id: demon_guid,
                                class_id: FALLEN_CLASS,
                                skill_id: BIND as u16,
                                skill_level: 14,
                                bound: true,
                            })
                    )));
                }
            }

            // Kill the bound demon, save, and reload into Game 3 -> must NOT resurrect.
            let owner_id = owner.id;
            world2.area.with_ctx(|ctx| ctx.remove_pet_by_guid(owner_id, demon_guid, true));
            world2.depart(WARLOCK_PEER, LiveDeparture::Left);
            let saved_dead = write_native(adm2.save(), &orig2, &world2.save_state(WARLOCK_PEER), 0, tables).unwrap();
            let parsed_dead = D2rSave::parse_native(&saved_dead, tables).unwrap();
            let dead_sec = parsed_dead.items.tail.as_ref().unwrap().demon.as_ref().unwrap();
            assert_eq!((dead_sec.section_version, dead_sec.present, &dead_sec.demon), (1, 0, &None));

            let mut world3 = h.world_for(&saved_dead, "Warlock", 3);
            let _ = h.admit_into(&mut world3, WARLOCK_PEER, 1, &saved_dead, "Warlock", 3);
            step_until_in_game(&mut world3, 0);
            let owner3 = world3.area.st.units.iter().find(|u| u.kind == UNIT_PLAYER && u.client == Some(0)).unwrap().id;
            assert!(world3.area.bound_demon_save_data(0).is_none());
            assert!(
                world3
                    .area
                    .st
                    .combat
                    .summon
                    .pets
                    .get(&owner3)
                    .and_then(|lists| lists.get(usize::from(bind_pet_type)))
                    .is_none_or(|list| list.pets.is_empty())
            );
            assert!(!queued_peer_frames(&world3, WARLOCK_PEER).0.iter().any(|m| matches!(
                m,
                ServerMessage::PetUpdate(p) if p.add == 1 && p.pet_type == bind_pet_type
            )));
        }

        // SuperUnique (Rakanishu) round-trip through .d2s -> LiveWorld.
        let mut su_save = D2rSave::parse_native(&warlock_bytes, tables).unwrap();
        let su_demon = BoundDemonSave {
            demon_type: DEMON_TYPE_SUPER_UNIQUE,
            class_id: RAKANISHU_BOSS_NO,
            name_seed: 0xD089,
            mon_flags: montype::SUPERUNIQUE | montype::UNIQUE,
            origin: BoundDemonOrigin { num_stats: 16, game_version: 3, game_type: 3, level_id: 4, monster_level: 10, player_count: 1, ..Default::default() },
            components: [0; 16],
            mon_umod: [17, 27, 5, 6, 0, 0, 0, 0, 0],
            stats: vec![(stat::HITPOINTS as u16, 0, 220 << 8), (stat::MAXHP as u16, 0, 250 << 8), (stat::LEVEL as u16, 0, 10), (351, 0, 20)],
        };
        su_save.items.tail.as_mut().unwrap().demon = Some(DemonSection {
            section_version: 1,
            present: 1,
            padding: 0,
            demon: Some(su_demon.to_d2s(tables).unwrap()),
        });
        let su_bytes = su_save.encode_native(tables).unwrap();
        let mut su_world = h.world_for(&su_bytes, "Warlock", 3);
        let _ = h.admit_into(&mut su_world, WARLOCK_PEER, 1, &su_bytes, "Warlock", 3);
        step_until_in_game(&mut su_world, 0);
        let owner = su_world.area.st.units.iter().find(|u| u.kind == UNIT_PLAYER && u.client == Some(0)).unwrap();
        let su_guid = su_world.area.st.combat.summon.pets[&owner.id][usize::from(bind_pet_type)].pets[0];
        let su_assign = queued_peer_frames(&su_world, WARLOCK_PEER)
            .0
            .into_iter()
            .find_map(|m| match m {
                ServerMessage::AssignNpc(n) if n.unit_id == su_guid => Some(n),
                _ => None,
            })
            .expect("superunique 0xAC");
        let su_unit = su_world.area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == su_guid).unwrap();
        let su_counts = CountsTables(su_world.area.st.class_rules(su_unit.id).class.components.counts);
        let su_bits = decode_assign_bits(MonsterClassId(su_assign.class_id), &su_assign.bits, Some(&su_counts));
        let su_unique = su_bits.unique.expect("superunique unique block");
        assert!(su_unique.superunique);
        assert_eq!(su_unique.superunique_id, Some(SuperUniqueId(RAKANISHU_BOSS_NO)));

        // Invalid, unknown, or non-allowlisted monster_id (boss/NPC/undead) in DemonSection: login succeeds without spawn.
        for bad_demon in [
            BoundDemonSave { demon_type: DEMON_TYPE_STANDARD, class_id: 50_000, ..Default::default() },
            BoundDemonSave { demon_type: DEMON_TYPE_SUPER_UNIQUE, class_id: 999, ..Default::default() },
            BoundDemonSave { demon_type: 99, class_id: 1, ..Default::default() },
            BoundDemonSave { demon_type: DEMON_TYPE_STANDARD, class_id: 243, ..Default::default() },
            BoundDemonSave { demon_type: DEMON_TYPE_STANDARD, class_id: 156, ..Default::default() },
            BoundDemonSave { demon_type: DEMON_TYPE_STANDARD, class_id: 148, ..Default::default() },
            BoundDemonSave { demon_type: DEMON_TYPE_STANDARD, class_id: 0, ..Default::default() },
        ] {
            let mut bad_save = D2rSave::parse_native(&warlock_bytes, tables).unwrap();
            bad_save.items.tail.as_mut().unwrap().demon = Some(DemonSection {
                section_version: 1,
                present: 1,
                padding: 0,
                demon: Some(bad_demon.to_d2s(tables).unwrap()),
            });
            let bad_bytes = bad_save.encode_native(tables).unwrap();
            let mut bad_world = h.world_for(&bad_bytes, "Warlock", 3);
            let (bad_adm, bad_original) = h.admit_into(&mut bad_world, WARLOCK_PEER, 1, &bad_bytes, "Warlock", 3);
            step_until_in_game(&mut bad_world, 0);
            assert!(bad_world.area.bound_demon_save_data(0).is_none());
            let bytes = write_native(bad_adm.save(), &bad_original, &bad_world.save_state(WARLOCK_PEER), 0, tables).unwrap();
            assert_eq!(D2rSave::parse_native(&bytes, tables).unwrap().items.tail.unwrap().demon,
                       bad_save.items.tail.unwrap().demon);
        }

        // Temporary max-life buffs (e.g. Battle Orders) do not leak into base HP across consecutive rejoins.
        let mut bo_world = h.world_for(&saved_with_demon, "Warlock", 3);
        let (adm_bo, orig_bo) = h.admit_into(&mut bo_world, WARLOCK_PEER, 1, &saved_with_demon, "Warlock", 3);
        step_until_in_game(&mut bo_world, 0);
        let bo_owner = bo_world.area.st.units.iter().find(|u| u.kind == UNIT_PLAYER && u.client == Some(0)).unwrap().id;
        let bo_guid = bo_world.area.st.combat.summon.pets[&bo_owner][usize::from(bind_pet_type)].pets[0];
        let (base_before_bo, eff_before_bo, hp_before_bo) = bo_world.area.with_ctx(|ctx| {
            let id = ctx.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == bo_guid).unwrap().id;
            let base = ctx.u(id).base_stats().get(&stat::MAXHP).copied().unwrap();
            let eff = ctx.u(id).stat(stat::MAXHP);
            let hp = ctx.u(id).stat(stat::HITPOINTS);
            let mut bo = crate::monster::states::StatList::new(0, 0, UNIT_MONSTER, bo_guid);
            bo.state = 32;
            bo.set_stat(stat::ITEM_MAXHP_PERCENT, 50, 0);
            ctx.um(id).states.attach(bo);
            ctx.um(id).rescale_resource(stat::HITPOINTS, stat::MAXHP, eff);
            assert!(ctx.u(id).stat(stat::MAXHP) > eff);
            (base, eff, hp)
        });
        bo_world.depart(WARLOCK_PEER, LiveDeparture::Left);
        let mut cycle_bytes = write_native(adm_bo.save(), &orig_bo, &bo_world.save_state(WARLOCK_PEER), 0, tables).unwrap();
        for cycle in 0..2 {
            let mut next_world = h.world_for(&cycle_bytes, "Warlock", 3);
            let (adm_n, orig_n) = h.admit_into(&mut next_world, WARLOCK_PEER, 1, &cycle_bytes, "Warlock", 3);
            step_until_in_game(&mut next_world, 0);
            let o = next_world.area.st.units.iter().find(|u| u.kind == UNIT_PLAYER && u.client == Some(0)).unwrap().id;
            let g = next_world.area.st.combat.summon.pets[&o][usize::from(bind_pet_type)].pets[0];
            let d = next_world.area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == g).unwrap();
            assert_eq!(d.base_stats().get(&stat::MAXHP).copied(), Some(base_before_bo), "cycle {cycle}");
            assert_eq!(d.stat(stat::MAXHP), eff_before_bo, "cycle {cycle}");
            assert_eq!(d.stat(stat::HITPOINTS), hp_before_bo, "cycle {cycle}");
            next_world.depart(WARLOCK_PEER, LiveDeparture::Left);
            cycle_bytes = write_native(adm_n.save(), &orig_n, &next_world.save_state(WARLOCK_PEER), 0, tables).unwrap();
        }

        // Edition-3 non-Warlock carrying a populated DemonSection does not respawn a demon and preserves its section.
        let ed3_sorc = h.starter("Sorceress", 1, 3);
        let mut world_s3 = h.world_for(&ed3_sorc, "Sorceress", 3);
        let spec_s3 = UploadGameSpec { char_name: "Sorceress", expansion: true, hardcore: false, difficulty: 0, ladder: false, is_bnet: false };
        let mut adm_s3 = NativeAdmission::from_network_save(&ed3_sorc, &spec_s3, 3, &h.tables).unwrap().unwrap();
        let uid_s3 = NonZeroU32::new(1).unwrap();
        let ApplicationLoad::ReadyGrouped(load_s3) = adm_s3.load_for_peer(uid_s3).unwrap() else { panic!("native load") };
        let mut player_s3 = adm_s3.live_player(uid_s3).unwrap();
        player_s3.native_items.as_mut().unwrap().demon = Some(seed_demon.clone());
        let client_s3 = player_s3.client.clone();
        world_s3.admit(WARLOCK_PEER, client_s3, &player_s3, &load_s3, adm_s3.load_priming_at(), &queue_load_into).unwrap();
        let orig_s3 = world_s3.save_state(WARLOCK_PEER);
        step_until_in_game(&mut world_s3, 0);
        assert!(world_s3.area.bound_demon_save_data(0).is_none());
        assert!(!queued_peer_frames(&world_s3, WARLOCK_PEER).0.iter().any(|m| matches!(
            m,
            ServerMessage::PetUpdate(p) if p.add == 1 && p.pet_type == bind_pet_type
        )));
        world_s3.depart(WARLOCK_PEER, LiveDeparture::Left);
        let live_s3 = world_s3.save_state(WARLOCK_PEER);
        assert_eq!(live_s3.bound_demon, None);
        let out_s3 = write_native(adm_s3.save(), &orig_s3, &live_s3, 0, tables).unwrap();
        let parsed_s3 = D2rSave::parse_native(&out_s3, tables).unwrap();
        assert_eq!(parsed_s3.items.tail.as_ref().unwrap().demon, adm_s3.save().items.tail.as_ref().unwrap().demon);

        let base_root = h.root.clone().with_native_base(true);
        base_root.share_reads();
        let h2 = Harness::new(base_root);
        let ed2_sorc = h2.starter("Sorceress", 1, 2);
        let mut world_s2 = h2.world_for(&ed2_sorc, "Sorceress", 2);
        let (adm_s2, orig_s2) = h2.admit_into(&mut world_s2, WARLOCK_PEER, 1, &ed2_sorc, "Sorceress", 2);
        step_until_in_game(&mut world_s2, 0);
        world_s2.depart(WARLOCK_PEER, LiveDeparture::Left);
        let out_s2 = write_native(adm_s2.save(), &orig_s2, &world_s2.save_state(WARLOCK_PEER), 0, h2.tables.save_tables()).unwrap();
        let parsed_s2 = D2rSave::parse_native(&out_s2, h2.tables.save_tables()).unwrap();
        assert_eq!(parsed_s2.items.tail.as_ref().unwrap().demon, None);
    }
}
