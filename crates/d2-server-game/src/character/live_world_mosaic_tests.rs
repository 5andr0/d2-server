//! Follow a saved Assassin's charge count through issued attacks and the observer's room updates.

use super::{
    ConnectionId, DataRoot, LiveData, LiveWorld, Peer, PeerIdentity, SEEDS, STATE_IN_GAME, UNIT_MONSTER, WaypointTravel,
    native_roots, tour_player,
};
use crate::{
    character::{
        native_items::tests::mosaic::equipped_claws,
        native_load::{NativeAdmission, NativeTables, tests::initialized_warlock},
    },
    monster::{
        live::{EVENT_AI_THINK, combat::{pmode, skill::LEFT_HAND_SWING}, stat},
        states::send_width,
    },
    save_transfer::UploadGameSpec,
    session::{ApplicationLoad, queue_load_into},
    unit_timers::TimerFamily,
};
use d2_gs::{
    d2gs_messages::{ClientMessage, FrameLen, ServerMessage, c2s, s2c, s2c_frame_len},
    d2r,
    skill_casts::{CastCommand, CastHand, CastRepeat, CastTarget},
    unit_states::{StateMessage, decode_state_message},
};
use std::num::NonZeroU32;

const ATTACK: u16 = 0;
const TIGER: u16 = 254;
const TALON: u16 = 255;
const TIGER_STATE: u8 = 122;
const LIFETIME: u32 = 375;
const OWNER: Peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
const OBSERVER: Peer = Peer { identity: PeerIdentity(2), connection: ConnectionId(2) };

struct Fight {
    world: LiveWorld,
    assassin: u32,
    zombie: u32,
    mosaics: u8,
}

impl Fight {
    fn new(root: &DataRoot, data: &LiveData, tables: &NativeTables, mosaics: u8) -> Self {
        let mut save = initialized_warlock();
        save.head.header.class = 6;
        save.skills.ranks.fill(0);
        save.skills.ranks[3] = 1;
        save.skills.ranks[4] = 12; // Three kicks even with both +2 Martial Arts bonuses.
        for stat in &mut save.stats.stats {
            match stat.id {
                0 | 2 => stat.value = Some(100),
                6..=9 => stat.value = Some(500 << 8),
                _ => {}
            }
        }
        save.items.player = equipped_claws(&data.loot, tables.save_tables(), mosaics);
        let bytes = save.encode_native(tables.save_tables()).unwrap();
        let name = save.name();
        let spec = UploadGameSpec { char_name: &name, expansion: true, hardcore: true, difficulty: 0, ladder: false, is_bnet: false };
        let mut admission = NativeAdmission::from_network_save(&bytes, &spec, 3, tables).unwrap().unwrap();
        let ApplicationLoad::ReadyGrouped(load) = admission.load_for_peer(NonZeroU32::MIN).unwrap() else {
            panic!("expected native character bootstrap");
        };
        let player = admission.live_player(NonZeroU32::MIN).unwrap();
        let mut world = LiveWorld::create_from(Some(data.clone()), root, &player, SEEDS[0]).unwrap();
        world.admit(OWNER, player.client.clone(), &player, &load, admission.load_priming_at(), &queue_load_into).unwrap();
        let (_, mut observer) = tour_player(0);
        observer.client.guid = 2;
        world.admit(OBSERVER, observer.client.clone(), &observer, &[], None, &|_, _, _| Ok(())).unwrap();
        for client in &mut world.game.clients {
            client.connection_state = STATE_IN_GAME;
        }
        world.frame(1, Default::default()).unwrap();
        for seat in 0..2 {
            world.finish_waypoint(seat, WaypointTravel { level: 3, spawn_kind: 0 }).unwrap();
        }
        world.frame(2, Default::default()).unwrap();
        let assassin = world.player_unit_id(0).unwrap();
        assert_eq!(world.area.st.units[assassin as usize].stat(200), 50 * i32::from(mosaics));

        // Keep a single unblocking target in reach for the entire sequence.
        let (_, (x, y), room, _) = world.area.npc_player(0).unwrap();
        let guid = world.spawn_quest_monster(5, room, x + 2, y).unwrap();
        let target = world.area.st.units.iter_mut().find(|u| u.kind == UNIT_MONSTER && u.guid == guid).unwrap();
        target.set(stat::MAXHP, 30_000 << 8);
        target.set(stat::HITPOINTS, 30_000 << 8);
        target.set(stat::TOBLOCK, 0);
        target.set(stat::HPREGEN, 0);
        let zombie = target.id;
        world.area.timers.cancel(TimerFamily::Monster, &zombie, EVENT_AI_THINK, 0);
        world.frame(3, Default::default()).unwrap();
        for peer in [OWNER, OBSERVER] {
            world.flush(peer, false);
        }
        Self { world, assassin, zombie, mosaics }
    }

    fn stack(&self) -> (i32, u32) {
        let states = &self.world.area.st.units[self.assassin as usize].states;
        let state = u32::from(TIGER_STATE);
        let index = states.by_state(state);
        assert_eq!(states.get(state), index.is_some());
        let Some(index) = index else { return (0, 0) };
        let list = &states.lists[index];
        (list.base(318), list.timeout as u32)
    }

    fn observe(&mut self, before: i32, after: i32) -> Vec<s2c::QueueSkillEvent> {
        self.world.flush(OWNER, false);
        let bytes = self.world.flush(OBSERVER, false).concat();
        let mut input = bytes.as_slice();
        let guid = self.world.game.clients[0].guid;
        let mut counts = Vec::new();
        let mut releases = Vec::new();
        while let Some(&opcode) = input.first() {
            let len = match opcode {
                d2r::TERROR_ZONE
                | d2r::WARLOCK_STATE
                | d2r::WARLOCK_SKILL_SUCCESS
                | d2r::MONSTER_STATUS
                | d2r::HIRELING_SPEEDS
                | d2r::DIFFICULTY_SCALING => {
                    d2r::frame_len(input).unwrap().unwrap()
                }
                0xA7..=0xA9 => {
                    let (message, len) = decode_state_message(input, |id| send_width(&self.world.area.st.rules.states, id)).unwrap();
                    match message {
                        StateMessage::Set { unit_type: 0, unit_id, state: TIGER_STATE, stats } if unit_id == guid => {
                            counts.push(stats.iter().find(|s| s.stat == 318).unwrap().value);
                        }
                        StateMessage::Off { unit_type: 0, unit_id, state: TIGER_STATE } if unit_id == guid => counts.push(0),
                        StateMessage::On { unit_type: 0, unit_id, state: TIGER_STATE } if unit_id == guid => panic!("missing count"),
                        _ => {}
                    }
                    len
                }
                _ => {
                    let FrameLen::Complete(len) = s2c_frame_len(input) else { panic!("invalid frame {opcode:#x}") };
                    if let ServerMessage::QueueSkillEvent(event) = ServerMessage::decode(&input[..len]).unwrap()
                        && event.unit_type == 0 && event.unit_id == guid && event.skill == TIGER
                    {
                        releases.push(event);
                    }
                    len
                }
            };
            input = &input[len..];
        }
        assert_eq!(counts.as_slice(), (before != after).then_some(after).as_slice(), "observer at frame {}", self.world.game.frame);
        releases
    }

    /// One simulation frame. Check each release against damage and the count before the hit.
    fn step(&mut self, skill: Option<u16>) -> bool {
        let frame = self.world.game.frame + 1;
        let (count, expiry) = self.stack();
        let mut seed = self.world.area.st.units[self.assassin as usize].seed.clone();
        let hp = self.world.area.st.units[self.zombie as usize].stat(stat::HITPOINTS);
        self.world.frame(frame, Default::default()).unwrap();
        let after = self.stack();
        let releases = self.observe(count, after.0);
        let zombie = &self.world.area.st.units[self.zombie as usize];
        let hit = skill.is_some() && zombie.stat(stat::HITPOINTS) < hp;
        let expected = if hit && skill != Some(TIGER) {
            let [release] = releases.as_slice() else { panic!("expected one release at frame {frame}, got {releases:?}") };
            assert_eq!((release.target_type, release.target_id), (UNIT_MONSTER as u8, zombie.guid));
            assert_eq!(release.param, count as u8);
            assert_eq!(release.level, 1 + 2 * u16::from(self.mosaics));
            // The release previews the next draw after the preservation roll. Locate it
            // without fixing how many draws the preceding damage calculation takes.
            let roll = (0..128).find_map(|_| {
                let roll = seed.draw_below(100);
                (seed.clone().draw() == release.x).then_some(roll)
            }).expect("release preview in the attacker's stream");
            if roll < 50 * u32::from(self.mosaics) {
                (count, frame + LIFETIME)
            } else if count == 1 {
                (0, 0)
            } else {
                (count - 1, expiry)
            }
        } else {
            assert!(releases.is_empty());
            if hit { (count + 1, frame + LIFETIME) } else if frame == expiry { (0, 0) } else { (count, expiry) }
        };
        assert_eq!(after, expected, "skill {skill:?}, frame {frame}, {} Mosaic claws", self.mosaics);
        hit
    }

    fn attack(&mut self, skill: u16) -> i32 {
        let select = ClientMessage::SelectSkill(c2s::SelectSkill { skill, hand: 0x8000, source: u32::MAX });
        self.world.apply(OWNER, &select.encode());
        let click = ClientMessage::Cast(CastCommand {
            hand: CastHand::Left,
            repeat: CastRepeat::Press,
            target: CastTarget::Unit { unit_type: UNIT_MONSTER, unit_id: self.world.area.st.units[self.zombie as usize].guid },
            stand: false,
        });
        // Tiger Strike and ordinary swings can miss. Talon must land all three kicks on one press.
        for _ in 0..5 {
            self.world.apply(OWNER, &click.encode());
            let actual = self.world.area.st.combat.current_skill[&self.assassin];
            if skill != ATTACK || actual != LEFT_HAND_SWING {
                assert_eq!(actual, i32::from(skill));
            }
            let mut hits = 0;
            for _ in 0..80 {
                hits += usize::from(self.step(Some(skill)));
                if self.world.area.st.units[self.assassin as usize].mode == pmode::NEUTRAL {
                    break;
                }
            }
            assert_eq!(self.world.area.st.units[self.assassin as usize].mode, pmode::NEUTRAL);
            if skill == TALON || hits > 0 {
                assert_eq!(hits, if skill == TALON { 3 } else { 1 }, "skill {skill}");
                return actual;
            }
        }
        panic!("no hit from skill {skill}");
    }
}

#[test]
#[ignore = "requires installed native tables via D2_SERVER_TEST_DATA_D2R or D2_SERVER_TEST_DATA_D2R_INSTALL"]
fn native_mosaic_commands_release_per_kick_and_expire_for_observer() {
    let mut roots = native_roots().peekable();
    assert!(roots.peek().is_some(), "set D2_SERVER_TEST_DATA_D2R or D2_SERVER_TEST_DATA_D2R_INSTALL");
    for root in roots {
        let data = LiveData::load(&root, true, 0).unwrap();
        let tables = NativeTables::read(&mut root.open(true).unwrap()).unwrap();
        for mosaics in 0..=2 {
            let mut fight = Fight::new(&root, &data, &tables, mosaics);
            for _ in 0..3 {
                fight.attack(TIGER);
            }
            // Attack alternates hands, including on misses. Land both swings and
            // exercise both outcomes of a single Mosaic before the kick sequence.
            let mut hands = [false; 2];
            let mut outcomes = [false; 2];
            for _ in 0..20 {
                let swing = fight.attack(ATTACK);
                hands[usize::from(swing == LEFT_HAND_SWING)] = true;
                let spent = fight.stack().0 == 2;
                outcomes[usize::from(spent)] = true;
                if spent {
                    fight.attack(TIGER);
                }
                if hands == [true; 2] && (mosaics != 1 || outcomes == [true; 2]) {
                    break;
                }
            }
            assert_eq!(hands, [true; 2]);
            if mosaics == 1 {
                assert_eq!(outcomes, [true; 2]);
            }
            let (count, old_expiry) = fight.stack();
            assert_eq!(count, 3);
            fight.attack(TALON);
            let (left, expiry) = fight.stack();
            if mosaics == 0 {
                assert_eq!(left, 0);
            } else if mosaics == 2 {
                assert_eq!(left, 3);
                assert!(expiry > old_expiry);
            }
            while fight.world.game.frame < expiry {
                fight.step(None);
            }
            assert_eq!(fight.stack(), (0, 0));
        }
    }
}
