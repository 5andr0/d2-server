//! The serve-counter and serve-character applications and their prepared options.

use std::{
    error::Error,
    ffi::OsString,
    fs,
    io,
    net::{SocketAddr, TcpListener},
    ops::Range,
    path::PathBuf,
    time::Duration,
};

use crate::{
    data_source::{self, DataKind, DataRoot},
    host,
    multi_peer::{self, AuthorizedPeer, HostOptions, MultiPeerApplication},
    session::{Application, JoinTicket},
    transport::Compression,
};

use d2_items::items::ItemCode;

use crate::{character, counter, host::announce, preset_resources, seed};

enum HostedApplication {
    Single(JoinTicket, Box<dyn Application>),
    Paired([AuthorizedPeer; 2], Box<dyn MultiPeerApplication>),
}

pub fn data_kind_option(value: Option<OsString>) -> Result<DataKind, Box<dyn Error>> {
    let value = value.ok_or("--data requires legacy or d2r")?;
    Ok(value.to_str().ok_or("--data requires legacy or d2r")?.parse::<DataKind>()?)
}

pub fn prepared_number<T: std::str::FromStr>(
    arg: Option<OsString>,
    option: &str,
    name: &str,
) -> io::Result<T> {
    arg.and_then(|arg| arg.to_str()?.parse().ok())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{option} requires a valid {name}"),
            )
        })
}

fn prepared_companion_owner(arg: &OsString, option: &str) -> io::Result<multi_peer::PeerIdentity> {
    match arg.to_str() {
        Some("primary") => Ok(character::PRIMARY_CHARACTER),
        Some("secondary") => Ok(character::SECONDARY_CHARACTER),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{option} owner must be primary or secondary"),
        )),
    }
}

fn parse_prepared_bounds(
    first: Option<OsString>,
    args: &mut impl Iterator<Item = OsString>,
    option: &str,
    extent: &str,
) -> Result<[Range<usize>; 2], Box<dyn Error>> {
    let x: usize = prepared_number(first, option, "X")?;
    let y: usize = prepared_number(args.next(), option, "Y")?;
    let width: std::num::NonZeroUsize = prepared_number(args.next(), option, "WIDTH")?;
    let height: std::num::NonZeroUsize = prepared_number(args.next(), option, "HEIGHT")?;
    let x_end = x
        .checked_add(width.get())
        .ok_or_else(|| format!("{option} {extent} X extent is out of range"))?;
    let y_end = y
        .checked_add(height.get())
        .ok_or_else(|| format!("{option} {extent} Y extent is out of range"))?;
    Ok([x..x_end, y..y_end])
}

fn parse_prepared_room(
    selection: OsString,
    args: &mut impl Iterator<Item = OsString>,
) -> Result<character::PreparedRoomSpec, Box<dyn Error>> {
    const OPTION: &str = "--prepared-room";
    let variant = if selection == "seeded" {
        let seed = prepared_number(args.next(), OPTION, "START_SEED")?;
        character::PreparedPresetVariant::Seeded(preset_resources::AuthoredPresetStartSeed(seed))
    } else {
        let slot = prepared_number(Some(selection), OPTION, "SLOT")?;
        character::PreparedPresetVariant::Explicit(slot)
    };
    let crop = parse_prepared_bounds(args.next(), args, OPTION, "DS1 crop")?;
    Ok(character::PreparedRoomSpec {
        variant,
        crop,
        tile_origin: [
            prepared_number(args.next(), OPTION, "TILE_X")?,
            prepared_number(args.next(), OPTION, "TILE_Y")?,
        ],
        entry: [
            prepared_number(args.next(), OPTION, "ENTRY_X")?,
            prepared_number(args.next(), OPTION, "ENTRY_Y")?,
        ],
        blocking_mask: prepared_number(args.next(), OPTION, "BLOCK_MASK")?,
        act: None,
        single_room_neighborhood: false,
        encounter: None,
    })
}

fn parse_prepared_level_link(
    level: OsString,
    args: &mut impl Iterator<Item = OsString>,
) -> Result<character::PreparedLevelLinkSpec, Box<dyn Error>> {
    const OPTION: &str = "--prepared-level-link";
    Ok(character::PreparedLevelLinkSpec {
        level_id: prepared_number(Some(level), OPTION, "LEVEL")?,
        slot: prepared_number(args.next(), OPTION, "SLOT")?,
        crop: parse_prepared_bounds(args.next(), args, OPTION, "DS1 crop")?,
        tile_origin: [
            prepared_number(args.next(), OPTION, "TILE_X")?,
            prepared_number(args.next(), OPTION, "TILE_Y")?,
        ],
        blocking_mask: prepared_number(args.next(), OPTION, "BLOCK_MASK")?,
        town_point: [
            prepared_number(args.next(), OPTION, "TOWN_X")?,
            prepared_number(args.next(), OPTION, "TOWN_Y")?,
        ],
        level_point: [
            prepared_number(args.next(), OPTION, "LEVEL_X")?,
            prepared_number(args.next(), OPTION, "LEVEL_Y")?,
        ],
    })
}

fn prepared_eclipse(arg: Option<OsString>, option: &str) -> io::Result<bool> {
    match arg.as_deref().and_then(|value| value.to_str()) {
        Some("0") => Ok(false),
        Some("1") => Ok(true),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{option} ECLIPSE must be 0 or 1"),
        )),
    }
}

fn parse_prepared_act(
    seed: OsString,
    args: &mut impl Iterator<Item = OsString>,
) -> Result<character::PreparedActSpec, Box<dyn Error>> {
    const OPTION: &str = "--prepared-act";
    let map_seed = prepared_number(Some(seed), OPTION, "MAP_SEED")?;
    let object_seed = prepared_number(args.next(), OPTION, "OBJECT_SEED")?;
    let environment_cycle = prepared_number(args.next(), OPTION, "CYCLE")?;
    let environment_ticks = prepared_number(args.next(), OPTION, "TICKS")?;
    let eclipse = prepared_eclipse(args.next(), OPTION)?;
    Ok(character::PreparedActSpec {
        map_seed,
        object_seed,
        environment_cycle,
        environment_ticks,
        eclipse,
    })
}

enum PreparedEncounterOption {
    Actor(character::PreparedEncounterSpec),
    Resident(character::PreparedResidentSpec),
}

fn parse_prepared_encounter(
    first: OsString,
    args: &mut impl Iterator<Item = OsString>,
) -> io::Result<PreparedEncounterOption> {
    const OPTION: &str = "--prepared-encounter";
    if first == "resident" {
        let resident = character::PreparedResidentSpec {
            position: [
                prepared_number(args.next(), OPTION, "X")?,
                prepared_number(args.next(), OPTION, "Y")?,
            ],
            unit_id: prepared_number(args.next(), OPTION, "UNIT_ID")?,
            class_id: prepared_number(args.next(), OPTION, "CLASS_ID")?,
            lifetime: prepared_number(args.next(), OPTION, "LIFETIME_FRAMES")?,
            timed_state: None,
            state_stat: None,
            prompt: None,
        };
        return Ok(PreparedEncounterOption::Resident(resident));
    }
    Ok(PreparedEncounterOption::Actor(character::PreparedEncounterSpec {
        actor_position: [
            prepared_number(Some(first), OPTION, "X")?,
            prepared_number(args.next(), OPTION, "Y")?,
        ],
        actor_health: prepared_number(args.next(), OPTION, "ACTOR_HP")?,
        initial_target_life_q8: prepared_number(args.next(), OPTION, "OWNER_LIFE_Q8")?,
        first_action_delay: prepared_number(args.next(), OPTION, "DELAY")?,
        action_period: prepared_number(args.next(), OPTION, "PERIOD")?,
        action_radius: prepared_number(args.next(), OPTION, "RADIUS")?,
        seed: prepared_number(args.next(), OPTION, "SEED")?,
    }))
}

fn parse_prepared_target(
    unit_id: OsString,
    args: &mut impl Iterator<Item = OsString>,
) -> io::Result<character::PreparedEncounterTargetSpec> {
    const OPTION: &str = "--prepared-target";
    Ok(character::PreparedEncounterTargetSpec {
        unit_id: prepared_number(Some(unit_id), OPTION, "UNIT_ID")?,
        class_id: prepared_number(args.next(), OPTION, "CLASS_ID")?,
        strike_damage: prepared_number(args.next(), OPTION, "STRIKE_DAMAGE")?,
        strike_radius: prepared_number(args.next(), OPTION, "STRIKE_RADIUS")?,
        strike_recovery: prepared_number(args.next(), OPTION, "STRIKE_RECOVERY")?,
    })
}

fn parse_prepared_target_reward(
    stat_id: OsString,
    args: &mut impl Iterator<Item = OsString>,
) -> io::Result<character::PreparedEncounterRewardSpec> {
    const OPTION: &str = "--prepared-target-reward";
    Ok(character::PreparedEncounterRewardSpec {
        stat_id: prepared_number(Some(stat_id), OPTION, "STAT_ID")?,
        packed_value: prepared_number(args.next(), OPTION, "PACKED_VALUE")?,
    })
}

fn parse_prepared_target_loot(
    item_id: OsString,
    args: &mut impl Iterator<Item = OsString>,
) -> io::Result<character::PreparedEncounterLootSpec> {
    const OPTION: &str = "--prepared-target-loot";
    let item_id = prepared_number(Some(item_id), OPTION, "UNIT_ID")?;
    let code = args
        .next()
        .and_then(|code| {
            let bytes = code.to_str()?.as_bytes();
            let mut padded = [b' '; 4];
            padded.get_mut(..bytes.len())?.copy_from_slice(bytes);
            (!ItemCode(padded).as_str()?.is_empty()).then_some(padded)
        })
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "--prepared-target-loot requires a nonempty printable ASCII CODE of at most four bytes",
            )
        })?;
    Ok(character::PreparedEncounterLootSpec {
        item_id,
        code,
        format: prepared_number(args.next(), OPTION, "FORMAT")?,
        component: prepared_number(args.next(), OPTION, "COMPONENT")?,
        reach: prepared_number(args.next(), OPTION, "REACH")?,
        bag_at: [
            prepared_number(args.next(), OPTION, "BAG_X")?,
            prepared_number(args.next(), OPTION, "BAG_Y")?,
        ],
        lifetime: None,
    })
}

pub fn serve_application(
    mode: &str,
    mut args: impl Iterator<Item = OsString>,
) -> Result<(), Box<dyn Error>> {
    let mut listen = SocketAddr::from(([127, 0, 0, 1], 4000));
    let mut compression = Compression::Raw;
    let mut data_dir = None;
    let mut data_kind = None;
    let mut mod_dir = None;
    let mut unverified_build = false;
    let mut save = None;
    let mut save_out = None;
    let mut paired_save_out = None;
    let mut fresh_template = None;
    let mut prepared_room = None;
    let mut prepared_level_link = None;
    let mut prepared_room_rects = Vec::new();
    let mut prepared_peer_entry = None;
    let mut prepared_act = None;
    let mut prepared_act_transition = None;
    let mut prepared_companion = None;
    let mut prepared_saved_companion = None;
    let mut prepared_encounter = None;
    let mut prepared_owner_life_from_save = false;
    let mut authored_quest_bootstrap = false;
    let mut prepared_equipped_root = false;
    let mut prepared_owner_alignment_state = false;
    let mut prepared_resident_state = None;
    let mut prepared_resident_position_on_clear = false;
    let mut persist = false;
    let mut open_host = false;
    let mut prepared_resident_state_stat = None;
    let mut prepared_resident_prompt = None;
    let mut prepared_quest_prompt = None;
    let mut prepared_resident_interaction = None;
    let mut prepared_target = None;
    let mut prepared_actor_step = None;
    let mut prepared_actor_patrol = None;
    let mut prepared_actor_target_run = None;
    let mut prepared_actor_cue = None;
    let mut prepared_actor_cue_marker_lifetime = None;
    let mut prepared_player_emotes = false;
    let mut egress_frames = None;
    let mut prepared_den_cleared = false;
    let mut prepared_diablo_killed = None;
    let mut prepared_idle_status = None;
    let mut prepared_owner_life_recurrence = None;
    let mut prepared_idle_experience = None;
    let mut prepared_strength_allocation = false;
    let mut prepared_waypoint = None;
    let mut prepared_objects: Vec<([i32; 2], u32, u16, i32)> = Vec::new();
    let mut prepared_latch = None;
    let mut prepared_timed_door = None;
    let mut prepared_restored_shrine = None;
    let mut prepared_latch_close_after = None;
    let mut prepared_latch_sound = None;
    let mut prepared_event_accounts = None;
    let mut prepared_target_reward = None;
    let mut prepared_target_loot = None;
    let mut prepared_target_loot_lifetime = None;
    let mut prepared_target_loot_sweep_lifetime = None;
    let mut single_room_neighborhood = false;
    let mut generated_floor = false;
    let mut ordinary_floor_walk = false;
    let mut walk_slabs: Vec<([u16; 2], PathBuf)> = Vec::new();
    let mut profile = None;
    let mut peer_save = None;
    let mut peer_profile = None;
    let mut game_hash = None;
    let mut game_token = None;
    let mut game_name = None;
    let mut session_limit = None;
    let mut exit_after = None;
    let mut exit_on_input_end = false;
    let mut live_world = false;
    let mut difficulty = 0u8;
    let mut difficulty_set = false;
    let mut game_seed = None;

    while let Some(arg) = args.next() {
        if arg == "--huffman" {
            compression = Compression::Huffman;
            continue;
        }
        if arg == "--exit-on-input-end" {
            exit_on_input_end = true;
            continue;
        }
        if arg == "--live-world" && mode == "serve-character" {
            live_world = true;
            continue;
        }
        if arg == "--authored-quest-bootstrap" {
            if mode != "serve-character" {
                return Err(format!("invalid {mode} option {arg:?}").into());
            }
            if authored_quest_bootstrap {
                return Err("--authored-quest-bootstrap may only be specified once".into());
            }
            authored_quest_bootstrap = true;
            continue;
        }
        if arg == "--prepared-den-cleared" {
            if mode != "serve-character" || prepared_den_cleared {
                return Err(format!("invalid {mode} option {arg:?}").into());
            }
            prepared_den_cleared = true;
            continue;
        }
        if arg == "--egress-frames" || arg == "--scripted-load-complete" {
            if mode != "serve-character" || egress_frames.is_some() {
                return Err(format!("invalid {mode} option {arg:?}").into());
            }
            egress_frames = Some(arg == "--egress-frames");
            continue;
        }
        if arg == "--prepared-player-emotes" {
            if mode != "serve-character" {
                return Err(format!("invalid {mode} option {arg:?}").into());
            }
            if prepared_player_emotes {
                return Err("--prepared-player-emotes may only be specified once".into());
            }
            prepared_player_emotes = true;
            continue;
        }
        if arg == "--prepared-equipped-root" {
            if mode != "serve-character" {
                return Err(format!("invalid {mode} option {arg:?}").into());
            }
            if prepared_equipped_root {
                return Err("--prepared-equipped-root may only be specified once".into());
            }
            prepared_equipped_root = true;
            continue;
        }
        if arg == "--prepared-strength-allocation" {
            if mode != "serve-character" || prepared_strength_allocation {
                return Err(format!("invalid or repeated {mode} option {arg:?}").into());
            }
            prepared_strength_allocation = true;
            continue;
        }
        if arg == "--prepared-owner-alignment-state" {
            if mode != "serve-character" {
                return Err(format!("invalid {mode} option {arg:?}").into());
            }
            if prepared_owner_alignment_state {
                return Err("--prepared-owner-alignment-state may only be specified once".into());
            }
            prepared_owner_alignment_state = true;
            continue;
        }
        if arg == "--prepared-owner-life-from-save" {
            if mode != "serve-character" {
                return Err(format!("invalid {mode} option {arg:?}").into());
            }
            if prepared_owner_life_from_save {
                return Err("--prepared-owner-life-from-save may only be specified once".into());
            }
            prepared_owner_life_from_save = true;
            continue;
        }
        if arg == "--d2r" {
            return Err("--d2r requires serve-tcpip or serve-control".into());
        }
        if arg == "--d2r-unverified-build" {
            unverified_build = true;
            continue;
        }
        if arg == "--open-host" {
            if mode != "serve-character" || open_host {
                return Err(format!("invalid or repeated {mode} option {arg:?}").into());
            }
            open_host = true;
            continue;
        }
        if arg == "--persist" {
            if mode != "serve-character" || persist {
                return Err(format!("invalid or repeated {mode} option {arg:?}").into());
            }
            persist = true;
            continue;
        }
        if arg == "--prepared-resident-position-on-clear" {
            if mode != "serve-character" {
                return Err(format!("invalid {mode} option {arg:?}").into());
            }
            if prepared_resident_position_on_clear {
                return Err("--prepared-resident-position-on-clear may only be specified once".into());
            }
            prepared_resident_position_on_clear = true;
            continue;
        }
        let value = args.next().ok_or_else(|| format!("missing value for {arg:?}"))?;
        let text = || value.to_str().ok_or("expected a UTF-8 option value");
        match arg.to_str() {
            Some("--listen") => listen = text()?.parse()?,
            Some("--data-dir") => data_dir = Some(PathBuf::from(value)),
            Some("--data") => data_kind = Some(data_kind_option(Some(value))?),
            Some("--mod-dir" | "--config-dir") => mod_dir = Some(PathBuf::from(value)),
            Some("--save") => save = Some(PathBuf::from(value)),
            Some("--save-out") if mode == "serve-character" => {
                save_out = Some(PathBuf::from(value));
            }
            Some("--paired-save-out") if mode == "serve-character" => {
                if paired_save_out.is_some() {
                    return Err("--paired-save-out may only be specified once".into());
                }
                if value.is_empty() || value.as_encoded_bytes().starts_with(b"--") {
                    return Err("--paired-save-out requires WINNER_OUT".into());
                }
                paired_save_out = Some(PathBuf::from(value));
            }
            Some("--initialize-fresh") if mode == "serve-character" => {
                if fresh_template.is_some() {
                    return Err("--initialize-fresh may only be specified once".into());
                }
                if value.is_empty() {
                    return Err("--initialize-fresh requires a template path".into());
                }
                fresh_template = Some(PathBuf::from(value));
            }
            Some("--prepared-room") if mode == "serve-character" && prepared_room.is_none() => {
                prepared_room = Some(parse_prepared_room(value, &mut args)?);
            }
            Some("--prepared-level-link") if mode == "serve-character" => {
                if prepared_level_link.is_some() {
                    return Err("--prepared-level-link may only be specified once".into());
                }
                prepared_level_link = Some(parse_prepared_level_link(value, &mut args)?);
            }
            Some("--prepared-room-rect") if mode == "serve-character" => {
                prepared_room_rects.push(parse_prepared_bounds(
                    Some(value),
                    &mut args,
                    "--prepared-room-rect",
                    "rectangle",
                )?);
            }
            Some("--prepared-waypoint") if mode == "serve-character" => {
                const OPTION: &str = "--prepared-waypoint";
                if prepared_waypoint.is_some() {
                    return Err("--prepared-waypoint may only be specified once".into());
                }
                prepared_waypoint = Some(character::PreparedWaypointSpec {
                    position: [
                        prepared_number(Some(value), OPTION, "X")?,
                        prepared_number(args.next(), OPTION, "Y")?,
                    ],
                    unit_id: prepared_number(args.next(), OPTION, "UNIT_ID")?,
                    class_id: prepared_number(args.next(), OPTION, "CLASS_ID")?,
                    reach: prepared_number(args.next(), OPTION, "REACH")?,
                });
            }
            Some("--prepared-object") if mode == "serve-character" => {
                const OPTION: &str = "--prepared-object";
                prepared_objects.push((
                    [
                        prepared_number(Some(value), OPTION, "X")?,
                        prepared_number(args.next(), OPTION, "Y")?,
                    ],
                    prepared_number(args.next(), OPTION, "UNIT_ID")?,
                    prepared_number(args.next(), OPTION, "CLASS_ID")?,
                    prepared_number(args.next(), OPTION, "MODE")?,
                ));
            }
            Some("--prepared-idle-status") if mode == "serve-character" => {
                const OPTION: &str = "--prepared-idle-status";
                if prepared_idle_status.is_some() {
                    return Err("--prepared-idle-status may only be specified once".into());
                }
                prepared_idle_status = Some(prepared_number(Some(value), OPTION, "FRAMES")?);
            }
            Some("--prepared-owner-life-recurrence") if mode == "serve-character" => {
                const OPTION: &str = "--prepared-owner-life-recurrence";
                if prepared_owner_life_recurrence.is_some() {
                    return Err(
                        "--prepared-owner-life-recurrence may only be specified once".into(),
                    );
                }
                prepared_owner_life_recurrence = Some((
                    prepared_number(Some(value), OPTION, "FIRST_DELAY")?,
                    prepared_number(args.next(), OPTION, "PERIOD")?,
                    prepared_number(args.next(), OPTION, "AMOUNT_Q8")?,
                ));
            }
            Some("--prepared-idle-experience") if mode == "serve-character" => {
                const OPTION: &str = "--prepared-idle-experience";
                if prepared_idle_experience.is_some() {
                    return Err("--prepared-idle-experience may only be specified once".into());
                }
                let frames = prepared_number(Some(value), OPTION, "FRAMES")?;
                let total: u32 = prepared_number(args.next(), OPTION, "TOTAL")?;
                if !(u32::from(u16::MAX)..=i32::MAX as u32).contains(&total) {
                    return Err(
                        "--prepared-idle-experience TOTAL must be in 65535..=2147483647".into(),
                    );
                }
                prepared_idle_experience = Some((frames, total));
            }
            Some("--prepared-timed-door") if mode == "serve-character" => {
                const OPTION: &str = "--prepared-timed-door";
                if prepared_timed_door.is_some() {
                    return Err("--prepared-timed-door may only be specified once".into());
                }
                prepared_timed_door = Some((
                    [
                        prepared_number(Some(value), OPTION, "X")?,
                        prepared_number(args.next(), OPTION, "Y")?,
                    ],
                    prepared_number(args.next(), OPTION, "UNIT_ID")?,
                ));
            }
            Some("--prepared-restored-shrine") if mode == "serve-character" => {
                const OPTION: &str = "--prepared-restored-shrine";
                if prepared_restored_shrine.is_some() {
                    return Err("--prepared-restored-shrine may only be specified once".into());
                }
                prepared_restored_shrine = Some((
                    [
                        prepared_number(Some(value), OPTION, "X")?,
                        prepared_number(args.next(), OPTION, "Y")?,
                    ],
                    prepared_number(args.next(), OPTION, "PREVIOUS_GUID")?,
                    prepared_number(args.next(), OPTION, "SAVED_FRAME")?,
                    prepared_number(args.next(), OPTION, "DEADLINE")?,
                ));
            }
            Some("--prepared-latch") if mode == "serve-character" => {
                const OPTION: &str = "--prepared-latch";
                if prepared_latch.is_some() {
                    return Err("--prepared-latch may only be specified once".into());
                }
                prepared_latch = Some(character::PreparedRoomLatchSpec {
                    position: [
                        prepared_number(Some(value), OPTION, "X")?,
                        prepared_number(args.next(), OPTION, "Y")?,
                    ],
                    unit_id: prepared_number(args.next(), OPTION, "UNIT_ID")?,
                    class_id: prepared_number(args.next(), OPTION, "CLASS_ID")?,
                    open_after: prepared_number(args.next(), OPTION, "OPEN_AFTER")?,
                    animation_frames: prepared_number(args.next(), OPTION, "ANIM_FRAMES")?,
                });
            }
            Some("--prepared-latch-close-after") if mode == "serve-character" => {
                const OPTION: &str = "--prepared-latch-close-after";
                if prepared_latch_close_after.is_some() {
                    return Err("--prepared-latch-close-after may only be specified once".into());
                }
                prepared_latch_close_after = Some(prepared_number(Some(value), OPTION, "FRAMES")?);
            }
            Some("--prepared-latch-sound") if mode == "serve-character" => {
                const OPTION: &str = "--prepared-latch-sound";
                if prepared_latch_sound.is_some() {
                    return Err("--prepared-latch-sound may only be specified once".into());
                }
                prepared_latch_sound = Some((
                    prepared_number(Some(value), OPTION, "AFTER_FRAMES")?,
                    prepared_number(args.next(), OPTION, "SOUND_ID")?,
                ));
            }
            Some("--prepared-event-accounts") if mode == "serve-character" => {
                const OPTION: &str = "--prepared-event-accounts";
                if prepared_event_accounts.is_some() {
                    return Err(format!("{OPTION} may only be specified once").into());
                }
                let secondary = args
                    .next()
                    .ok_or_else(|| format!("{OPTION} requires SECONDARY_ACCOUNT"))?;
                let accounts = [value, secondary];
                character::PairedCharacterAdmission::validate_event_accounts(
                    accounts.each_ref().map(|account| account.as_encoded_bytes()),
                )?;
                prepared_event_accounts = Some(accounts);
            }
            Some("--prepared-peer-entry")
                if mode == "serve-character" && prepared_peer_entry.is_none() =>
            {
                const OPTION: &str = "--prepared-peer-entry";
                prepared_peer_entry = Some([
                    prepared_number(Some(value), OPTION, "X")?,
                    prepared_number(args.next(), OPTION, "Y")?,
                ]);
            }
            Some("--prepared-act") if mode == "serve-character" && prepared_act.is_none() => {
                prepared_act = Some(parse_prepared_act(value, &mut args)?);
            }
            Some("--prepared-act-transition") if mode == "serve-character" => {
                const OPTION: &str = "--prepared-act-transition";
                if prepared_act_transition.is_some() {
                    return Err("--prepared-act-transition may only be specified once".into());
                }
                let spec = character::PreparedActTransitionSpec {
                    frame: prepared_number(Some(value), OPTION, "FRAME")?,
                    cycle: prepared_number(args.next(), OPTION, "CYCLE")?,
                    ticks: prepared_number(args.next(), OPTION, "TICKS")?,
                    eclipse: prepared_eclipse(args.next(), OPTION)?,
                };
                spec.validate()?;
                prepared_act_transition = Some(spec);
            }
            Some("--prepared-companion") if mode == "serve-character" => {
                const OPTION: &str = "--prepared-companion";
                if prepared_companion.is_some() {
                    return Err("--prepared-companion may only be specified once".into());
                }
                prepared_companion = Some(character::PreparedCompanionSpec {
                    owner: prepared_companion_owner(&value, OPTION)?,
                    seed: prepared_number(args.next(), OPTION, "SEED")?,
                    name_index: prepared_number(args.next(), OPTION, "NAME_INDEX")?,
                    saved_type: prepared_number(args.next(), OPTION, "SAVED_TYPE")?,
                    class_id: prepared_number(args.next(), OPTION, "CLASS_ID")?,
                    position: [
                        prepared_number(args.next(), OPTION, "X")?,
                        prepared_number(args.next(), OPTION, "Y")?,
                    ],
                    string_id: prepared_number(args.next(), OPTION, "STRING_ID")?,
                });
            }
            Some("--prepared-saved-companion") if mode == "serve-character" => {
                const OPTION: &str = "--prepared-saved-companion";
                if prepared_saved_companion.is_some() {
                    return Err("--prepared-saved-companion may only be specified once".into());
                }
                let owner = prepared_companion_owner(&value, OPTION)?;
                let path = PathBuf::from(
                    args.next()
                        .ok_or("--prepared-saved-companion requires TABLE_TSV")?,
                );
                let position = [
                    prepared_number(args.next(), OPTION, "X")?,
                    prepared_number(args.next(), OPTION, "Y")?,
                ];
                prepared_saved_companion = Some((owner, path, position));
            }
            Some("--prepared-encounter")
                if mode == "serve-character" && prepared_encounter.is_none() =>
            {
                prepared_encounter = Some(parse_prepared_encounter(value, &mut args)?);
            }
            Some("--prepared-resident-state") if mode == "serve-character" => {
                const OPTION: &str = "--prepared-resident-state";
                if prepared_resident_state.is_some() {
                    return Err("--prepared-resident-state may only be specified once".into());
                }
                let state = character::PreparedResidentStateSpec {
                    state: prepared_number(Some(value), OPTION, "STATE_ID")?,
                    activate_after: prepared_number(args.next(), OPTION, "ON_AFTER")?,
                    duration: prepared_number(args.next(), OPTION, "ACTIVE_FRAMES")?,
                };
                state.validate()?;
                prepared_resident_state = Some(state);
            }
            Some("--prepared-resident-state-stat") if mode == "serve-character" => {
                const OPTION: &str = "--prepared-resident-state-stat";
                if prepared_resident_state_stat.is_some() {
                    return Err("--prepared-resident-state-stat may only be specified once".into());
                }
                let stat = character::PreparedResidentStateStatSpec {
                    stat: prepared_number(Some(value), OPTION, "STAT_ID")?,
                    param: prepared_number(args.next(), OPTION, "PARAM")?,
                    value: prepared_number(args.next(), OPTION, "VALUE")?,
                };
                stat.validate()?;
                prepared_resident_state_stat = Some(stat);
            }
            Some("--prepared-resident-prompt") if mode == "serve-character" => {
                const OPTION: &str = "--prepared-resident-prompt";
                if prepared_resident_prompt.is_some() {
                    return Err("--prepared-resident-prompt may only be specified once".into());
                }
                prepared_resident_prompt = Some(character::PreparedResidentPromptSpec {
                    after: prepared_number(Some(value), OPTION, "ON_AFTER")?,
                    radius: prepared_number(args.next(), OPTION, "RADIUS")?,
                });
            }
            Some("--prepared-resident-interaction") if mode == "serve-character" => {
                const OPTION: &str = "--prepared-resident-interaction";
                if prepared_resident_interaction.is_some() {
                    return Err("--prepared-resident-interaction may only be specified once".into());
                }
                prepared_resident_interaction =
                    Some(prepared_number(Some(value), OPTION, "RADIUS")?);
            }
            Some("--prepared-quest-prompt") if mode == "serve-character" => {
                const OPTION: &str = "--prepared-quest-prompt";
                if prepared_quest_prompt.is_some() {
                    return Err("--prepared-quest-prompt may only be specified once".into());
                }
                prepared_quest_prompt = Some(prepared_number(Some(value), OPTION, "SIZE_X")?);
            }
            Some("--prepared-target") if mode == "serve-character" => {
                if prepared_target.is_some() {
                    return Err("--prepared-target may only be specified once".into());
                }
                prepared_target = Some(parse_prepared_target(value, &mut args)?);
            }
            Some("--prepared-actor-step") if mode == "serve-character" => {
                const OPTION: &str = "--prepared-actor-step";
                if prepared_actor_step.is_some() {
                    return Err("--prepared-actor-step may only be specified once".into());
                }
                prepared_actor_step = Some(character::PreparedActorStepSpec {
                    frame: prepared_number(Some(value), OPTION, "FRAME")?,
                    destination: [
                        prepared_number(args.next(), OPTION, "X")?,
                        prepared_number(args.next(), OPTION, "Y")?,
                    ],
                });
            }
            Some("--prepared-diablo-killed") if mode == "serve-character" => {
                if prepared_diablo_killed.is_some() {
                    return Err("--prepared-diablo-killed may only be specified once".into());
                }
                prepared_diablo_killed = Some(prepared_number(
                    Some(value),
                    "--prepared-diablo-killed",
                    "ELAPSED_MS",
                )?);
            }
            Some("--prepared-actor-target-run") if mode == "serve-character" => {
                const OPTION: &str = "--prepared-actor-target-run";
                if prepared_actor_target_run.is_some() {
                    return Err("--prepared-actor-target-run may only be specified once".into());
                }
                prepared_actor_target_run = Some(prepared_number(Some(value), OPTION, "FRAME")?);
            }
            Some("--prepared-actor-patrol") if mode == "serve-character" => {
                const OPTION: &str = "--prepared-actor-patrol";
                if prepared_actor_patrol.is_some() {
                    return Err("--prepared-actor-patrol may only be specified once".into());
                }
                prepared_actor_patrol = Some(character::PreparedActorPatrolSpec {
                    first_delay: prepared_number(Some(value), OPTION, "FIRST_DELAY")?,
                    period: prepared_number(args.next(), OPTION, "PERIOD")?,
                    seed: prepared_number(args.next(), OPTION, "SEED")?,
                });
            }
            Some("--prepared-actor-cue") if mode == "serve-character" => {
                const OPTION: &str = "--prepared-actor-cue";
                if prepared_actor_cue.is_some() {
                    return Err("--prepared-actor-cue may only be specified once".into());
                }
                prepared_actor_cue = Some(character::PreparedActorCueSpec {
                    frame: prepared_number(Some(value), OPTION, "FRAME")?,
                    skill: prepared_number(args.next(), OPTION, "SKILL_ID")?,
                    level: prepared_number(args.next(), OPTION, "SKILL_LEVEL")?,
                    marker_position: [
                        prepared_number(args.next(), OPTION, "X")?,
                        prepared_number(args.next(), OPTION, "Y")?,
                    ],
                    marker_unit_id: prepared_number(args.next(), OPTION, "MARKER_UNIT_ID")?,
                    marker_class_id: prepared_number(args.next(), OPTION, "MARKER_CLASS_ID")?,
                    marker_hold_after_cue: None,
                });
            }
            Some("--prepared-actor-cue-marker-lifetime") if mode == "serve-character" => {
                const OPTION: &str = "--prepared-actor-cue-marker-lifetime";
                if prepared_actor_cue_marker_lifetime.is_some() {
                    return Err(
                        "--prepared-actor-cue-marker-lifetime may only be specified once".into(),
                    );
                }
                prepared_actor_cue_marker_lifetime =
                    Some(prepared_number(Some(value), OPTION, "FRAMES")?);
            }
            Some("--prepared-target-reward") if mode == "serve-character" => {
                if prepared_target_reward.is_some() {
                    return Err("--prepared-target-reward may only be specified once".into());
                }
                prepared_target_reward = Some(parse_prepared_target_reward(value, &mut args)?);
            }
            Some("--prepared-target-loot") if mode == "serve-character" => {
                if prepared_target_loot.is_some() {
                    return Err("--prepared-target-loot may only be specified once".into());
                }
                prepared_target_loot = Some(parse_prepared_target_loot(value, &mut args)?);
            }
            Some("--prepared-target-loot-lifetime") if mode == "serve-character" => {
                const OPTION: &str = "--prepared-target-loot-lifetime";
                if prepared_target_loot_lifetime.is_some() {
                    return Err("--prepared-target-loot-lifetime may only be specified once".into());
                }
                prepared_target_loot_lifetime =
                    Some(prepared_number(Some(value), OPTION, "FRAMES")?);
            }
            Some("--prepared-target-loot-sweep-lifetime") if mode == "serve-character" => {
                const OPTION: &str = "--prepared-target-loot-sweep-lifetime";
                if prepared_target_loot_sweep_lifetime.is_some() {
                    return Err(format!("{OPTION} may only be specified once").into());
                }
                prepared_target_loot_sweep_lifetime =
                    Some(prepared_number(Some(value), OPTION, "FRAMES")?);
            }
            Some("--ordinary-walk-slab") if mode == "serve-character" => {
                const OPTION: &str = "--ordinary-walk-slab";
                if walk_slabs.len() == 4 {
                    return Err("at most four adjoining Walk slabs".into());
                }
                let x = prepared_number(Some(value), OPTION, "TILE_X")?;
                let y = prepared_number(args.next(), OPTION, "TILE_Y")?;
                let path = args
                    .next()
                    .ok_or("--ordinary-walk-slab requires CELLS_FILE")?;
                walk_slabs.push(([x, y], PathBuf::from(path)));
            }
            Some("--prepared-neighborhood")
                if mode == "serve-character" && !single_room_neighborhood =>
            {
                ordinary_floor_walk = value == "ordinary-floor-walk";
                generated_floor = value == "generated-floor" || ordinary_floor_walk;
                if !generated_floor && value != "single-room" {
                    return Err(
                        "--prepared-neighborhood requires single-room, generated-floor or ordinary-floor-walk".into(),
                    );
                }
                single_room_neighborhood = true;
            }
            Some("--profile") => profile = Some(text()?.to_owned()),
            Some("--peer-save") => peer_save = Some(PathBuf::from(value)),
            Some("--peer-profile") if mode == "serve-counter" => {
                peer_profile = Some(text()?.to_owned());
            }
            Some("--game-hash") => game_hash = Some(text()?.parse()?),
            Some("--game-token") => game_token = Some(text()?.parse()?),
            Some("--game-name") => game_name = Some(text()?.to_owned()),
            Some("--difficulty") if mode == "serve-character" => {
                let d: u8 = text()?.parse()?;
                if d >= 3 {
                    return Err("--difficulty must be 0 (Normal), 1 (Nightmare), or 2 (Hell)".into());
                }
                difficulty = d;
                difficulty_set = true;
            }
            // A forced game seed replaces the clock when rolling the initial seed.
            Some("--game-seed") if mode == "serve-character" => {
                let seed: u32 = text()?.parse()?;
                if seed == u32::MAX {
                    return Err("--game-seed 4294967295 is the clock sentinel".into());
                }
                game_seed = Some(seed);
            }
            Some("--sessions") => session_limit = Some(text()?.parse::<std::num::NonZeroUsize>()?),
            Some("--exit-after") => {
                exit_after = Some(Duration::from_secs(text()?.parse::<std::num::NonZeroU64>()?.get()));
            }
            _ => return Err(format!("invalid {mode} option {arg:?}").into()),
        }
    }
    if !listen.ip().is_loopback() {
        return Err(format!("{mode} requires a loopback address").into());
    }
    if game_seed.is_some() && !live_world {
        return Err("--game-seed requires --live-world".into());
    }
    if difficulty_set && !live_world {
        return Err("--difficulty requires --live-world".into());
    }
    // Resolve the layout before checking saves, after validating the command's required options.
    let load_data = |inputs: &[Option<&std::path::Path>]| -> Result<DataRoot, Box<dyn Error>> {
        let root = DataRoot::from_options(data_kind, data_dir)?
            .with_mod_dir(mod_dir)
            .with_unverified_build(unverified_build);
        for input in inputs.iter().flatten() {
            data_source::check_save_layout(input, root.kind)?;
        }
        Ok(root)
    };
    if live_world {
        // Two saved characters in one live world on the real Area (the realm's live game).
        if profile.is_some() || game_name.is_some() {
            return Err("--live-world cannot be combined with --profile or --game-name".into());
        }
        let data_dir = load_data(&[save.as_deref(), peer_save.as_deref()])?;
        let save = save.ok_or("--live-world requires --save")?;
        let peer_save = peer_save.ok_or("--live-world requires --peer-save")?;
        let game_hash = game_hash.ok_or("--live-world requires --game-hash N")?;
        let game_token = game_token.ok_or("--live-world requires --game-token N")?;
        let mut archives = data_dir.open(true)?;
        let (authorized, mut application) = character::live_host::LiveCharacters::open(
            &data_dir,
            [save.as_path(), peer_save.as_path()],
            game_hash,
            game_token,
            difficulty,
            game_seed.unwrap_or(seed::streams::FORCED_SEED_SENTINEL),
            &mut archives,
        )?;
        drop(archives);
        let listener = TcpListener::bind(listen)?;
        announce(&listener)?;
        let stop = match exit_after {
            Some(duration) => host::StopHandle::after(duration)?,
            None => host::StopHandle::default(),
        };
        if exit_on_input_end {
            let input_end = stop.clone();
            std::thread::Builder::new()
                .name("d2-host-input-end".into())
                .spawn(move || {
                    let _ = io::copy(&mut io::stdin().lock(), &mut io::sink());
                    input_end.request_stop();
                })?;
        }
        multi_peer::run_with_options(
            listener,
            compression,
            &authorized,
            &mut application,
            &stop,
            HostOptions {
                session_limit,
                advertise: None,
            },
        )?;
        return Ok(());
    }
    if prepared_owner_alignment_state
        && (prepared_room.is_none()
            || prepared_act.is_none()
            || (!single_room_neighborhood && prepared_room_rects.is_empty()))
    {
        return Err(
            "--prepared-owner-alignment-state requires --prepared-room, --prepared-act, and a complete prepared neighborhood"
                .into(),
        );
    }
    if !prepared_objects.is_empty()
        && (peer_save.is_some()
            || prepared_peer_entry.is_some()
            || !prepared_room_rects.is_empty()
            || prepared_room.is_none()
            || prepared_act.is_none()
            || !single_room_neighborhood)
    {
        return Err("--prepared-object requires single-character admission with --prepared-room, --prepared-act, and --prepared-neighborhood single-room".into());
    }
    if prepared_waypoint.is_some() {
        if peer_save.is_some() || prepared_peer_entry.is_some() {
            return Err("--prepared-waypoint requires single-character admission".into());
        }
        if !prepared_room_rects.is_empty() {
            return Err("--prepared-waypoint cannot be combined with --prepared-room-rect".into());
        }
        if prepared_room.is_none() || prepared_act.is_none() || !single_room_neighborhood {
            return Err(
                "--prepared-waypoint requires --prepared-room, --prepared-act, and --prepared-neighborhood single-room".into(),
            );
        }
    }
    if prepared_strength_allocation
        && (save.is_none()
            || save_out.is_none()
            || fresh_template.is_some()
            || peer_save.is_some()
            || prepared_peer_entry.is_some()
            || !prepared_room_rects.is_empty()
            || prepared_room.is_none()
            || prepared_act.is_none()
            || !single_room_neighborhood)
    {
        return Err("--prepared-strength-allocation requires --save, --save-out, --prepared-room, --prepared-act, and a single-room neighborhood on an existing scalar character".into());
    }
    if prepared_idle_experience.is_some() {
        if peer_save.is_some() || prepared_peer_entry.is_some() || save_out.is_none() {
            return Err(
                "--prepared-idle-experience requires single-character admission with --save-out"
                    .into(),
            );
        }
        if fresh_template.is_some()
            || prepared_idle_status.is_some()
            || !prepared_room_rects.is_empty()
            || prepared_encounter.is_some()
            || prepared_target.is_some()
        {
            return Err(
                "--prepared-idle-experience cannot be combined with --initialize-fresh, --prepared-idle-status, --prepared-room-rect, --prepared-encounter, or --prepared-target"
                    .into(),
            );
        }
        if prepared_room.is_none() || prepared_act.is_none() || !single_room_neighborhood {
            return Err(
                "--prepared-idle-experience requires --prepared-room, --prepared-act, and --prepared-neighborhood single-room"
                    .into(),
            );
        }
    }
    if persist
        && (save_out.is_some()
            || paired_save_out.is_some()
            || (peer_save.is_none() && prepared_peer_entry.is_some()))
    {
        return Err("--persist cannot be combined with --save-out or --paired-save-out".into());
    }
    if open_host
        && (persist
            || save_out.is_some()
            || paired_save_out.is_some()
            || peer_save.is_some()
            || prepared_peer_entry.is_some()
            || fresh_template.is_some())
    {
        return Err("--open-host requires single-character admission without save outputs".into());
    }
    if fresh_template.is_some() {
        if save.is_none() || (save_out.is_none() && !persist) {
            return Err("--initialize-fresh requires --save FRESH and --save-out OUT".into());
        }
        if peer_save.is_some() || prepared_peer_entry.is_some() {
            return Err("--initialize-fresh requires single-character admission".into());
        }
        if !prepared_room_rects.is_empty() {
            return Err("--initialize-fresh cannot be combined with --prepared-room-rect".into());
        }
        if prepared_encounter.is_some() || prepared_target.is_some() {
            return Err(
                "--initialize-fresh cannot be combined with --prepared-encounter or --prepared-target".into(),
            );
        }
        if prepared_idle_status.is_some() {
            return Err("--initialize-fresh cannot be combined with --prepared-idle-status".into());
        }
    }
    if prepared_idle_status.is_some() {
        if peer_save.is_some() || prepared_peer_entry.is_some() || save_out.is_some() {
            return Err(
                "--prepared-idle-status requires read-only single-character admission".into(),
            );
        }
        if !prepared_room_rects.is_empty() {
            return Err(
                "--prepared-idle-status cannot be combined with --prepared-room-rect".into(),
            );
        }
        if prepared_encounter.is_some() || prepared_target.is_some() {
            return Err(
                "--prepared-idle-status cannot be combined with --prepared-encounter or --prepared-target".into(),
            );
        }
        if prepared_room.is_none() || prepared_act.is_none() || !single_room_neighborhood {
            return Err(
                "--prepared-idle-status requires --prepared-room, --prepared-act, and --prepared-neighborhood single-room".into(),
            );
        }
    }
    if authored_quest_bootstrap && fresh_template.is_some() {
        return Err("--authored-quest-bootstrap requires an initialized save".into());
    }
    if prepared_equipped_root && prepared_owner_life_recurrence.is_some() {
        return Err(character::EQUIPPED_ROOT_RECURRENCE_CONFLICT.into());
    }
    if prepared_owner_life_recurrence.is_some() {
        if peer_save.is_some()
            || prepared_peer_entry.is_some()
            || save_out.is_some()
            || paired_save_out.is_some()
            || fresh_template.is_some()
        {
            return Err(
                "--prepared-owner-life-recurrence requires read-only single-character admission"
                    .into(),
            );
        }
        if !prepared_room_rects.is_empty()
            || prepared_encounter.is_some()
            || prepared_target.is_some()
            || prepared_owner_life_from_save
            || prepared_idle_status.is_some()
        {
            return Err(
                "--prepared-owner-life-recurrence cannot be combined with --prepared-room-rect, an encounter, or --prepared-idle-status"
                    .into(),
            );
        }
        if prepared_room.is_none() || prepared_act.is_none() || !single_room_neighborhood {
            return Err(
                "--prepared-owner-life-recurrence requires --prepared-room, --prepared-act, and --prepared-neighborhood single-room"
                    .into(),
            );
        }
    }
    let (prepared_encounter, mut prepared_resident) = match prepared_encounter {
        Some(PreparedEncounterOption::Actor(actor)) => (Some(actor), None),
        Some(PreparedEncounterOption::Resident(resident)) => (None, Some(resident)),
        None => (None, None),
    };
    if prepared_equipped_root {
        if peer_save.is_some()
            || prepared_peer_entry.is_some()
            || save_out.is_some()
            || fresh_template.is_some()
            || prepared_encounter.is_some()
            || prepared_resident.is_some()
        {
            return Err(
                "--prepared-equipped-root requires read-only single-character admission without an encounter"
                    .into(),
            );
        }
        if prepared_room.is_none() || prepared_act.is_none() || !single_room_neighborhood {
            return Err(
                "--prepared-equipped-root requires --prepared-room, --prepared-act, and --prepared-neighborhood single-room".into(),
            );
        }
    }
    if prepared_owner_life_from_save {
        if peer_save.is_some() || prepared_peer_entry.is_some() {
            return Err(
                "--prepared-owner-life-from-save requires single-character admission".into(),
            );
        }
        if !prepared_room_rects.is_empty() {
            return Err(
                "--prepared-owner-life-from-save cannot be combined with --prepared-room-rect"
                    .into(),
            );
        }
        if prepared_encounter.is_none() || prepared_target.is_some() {
            return Err(
                "--prepared-owner-life-from-save requires a numeric --prepared-encounter without --prepared-target".into(),
            );
        }
        if prepared_room.is_none() || prepared_act.is_none() || !single_room_neighborhood {
            return Err(
                "--prepared-owner-life-from-save requires --prepared-room, --prepared-act, and --prepared-neighborhood single-room".into(),
            );
        }
    }
    if prepared_actor_target_run.is_some() && prepared_actor_cue.is_none() {
        return Err("--prepared-actor-target-run requires --prepared-actor-cue".into());
    }
    if prepared_actor_step.is_some() && prepared_actor_patrol.is_some() {
        return Err("--prepared-actor-patrol cannot be combined with --prepared-actor-step".into());
    }
    if peer_save.is_none() || prepared_encounter.is_none() || prepared_target.is_none() {
        if prepared_actor_step.is_some() {
            return Err(
                "--prepared-actor-step requires --peer-save, --prepared-target, and a numeric --prepared-encounter"
                    .into(),
            );
        }
        if prepared_actor_patrol.is_some() {
            return Err(
                "--prepared-actor-patrol requires --peer-save, --prepared-target, and a numeric --prepared-encounter"
                    .into(),
            );
        }
        if prepared_actor_cue.is_some() {
            return Err(
                "--prepared-actor-cue requires --peer-save, --prepared-target, and a numeric --prepared-encounter"
                    .into(),
            );
        }
    }
    if prepared_latch_close_after.is_some() && prepared_latch.is_none() {
        return Err("--prepared-latch-close-after requires --prepared-latch".into());
    }
    if prepared_latch_sound.is_some() && prepared_latch.is_none() {
        return Err("--prepared-latch-sound requires --prepared-latch".into());
    }
    if prepared_companion.is_some() && prepared_saved_companion.is_some() {
        return Err(
            "--prepared-saved-companion cannot be combined with --prepared-companion".into(),
        );
    }
    // A paired host opts in with `--egress-frames` and needs prepared rooms.
    let paired_egress_frames = peer_save.is_some() && egress_frames == Some(true);
    // The single character host runs its in-game output through the egress game unless the
    // transitional `--scripted-load-complete` switch keeps the scripted LoadComplete path.
    let egress_frames = peer_save.is_none() && egress_frames != Some(false);
    if peer_save.is_none()
        || prepared_room.is_none()
        || prepared_peer_entry.is_none()
        || prepared_act.is_none()
        || (!single_room_neighborhood && prepared_room_rects.is_empty())
    {
        if prepared_player_emotes {
            return Err(
                "--prepared-player-emotes requires --peer-save, --prepared-room, --prepared-peer-entry, --prepared-act, and a complete prepared neighborhood"
                    .into(),
            );
        }
        if prepared_latch.is_some() {
            return Err(
                "--prepared-latch requires --peer-save, --prepared-room, --prepared-peer-entry, --prepared-act, and a complete prepared neighborhood"
                    .into(),
            );
        }
        if prepared_timed_door.is_some() {
            return Err("--prepared-timed-door requires a paired prepared room, act and complete neighborhood".into());
        }
        if prepared_restored_shrine.is_some() {
            return Err("--prepared-restored-shrine requires a paired prepared room, act and complete neighborhood".into());
        }
        if prepared_event_accounts.is_some() {
            return Err(
                "--prepared-event-accounts requires --peer-save, --prepared-room, --prepared-peer-entry, --prepared-act, and a complete prepared neighborhood"
                    .into(),
            );
        }
        if prepared_act_transition.is_some() {
            return Err(
                "--prepared-act-transition requires --peer-save, --prepared-room, --prepared-peer-entry, --prepared-act, and a complete prepared neighborhood"
                    .into(),
            );
        }
        if prepared_companion.is_some() {
            return Err(
                "--prepared-companion requires --peer-save, --prepared-room, --prepared-peer-entry, --prepared-act, and a complete prepared neighborhood"
                    .into(),
            );
        }
        if prepared_saved_companion.is_some() {
            return Err(
                "--prepared-saved-companion requires --peer-save, --prepared-room, --prepared-peer-entry, --prepared-act, and a complete prepared neighborhood"
                    .into(),
            );
        }
    }
    if prepared_resident.is_some() {
        if prepared_target.is_some()
            || prepared_target_reward.is_some()
            || prepared_target_loot.is_some()
        {
            return Err(
                "--prepared-encounter resident cannot be combined with --prepared-target, --prepared-target-reward, or --prepared-target-loot".into(),
            );
        }
        if peer_save.is_none() {
            return Err("--prepared-encounter resident requires --peer-save".into());
        }
    }
    if prepared_target_reward.is_some() && (prepared_target.is_none() || save_out.is_none()) {
        return Err("--prepared-target-reward requires --prepared-target and --save-out".into());
    }
    if prepared_target_loot.is_some() {
        if peer_save.is_none() && (prepared_target.is_none() || save_out.is_none()) {
            return Err("--prepared-target-loot requires --prepared-target and --save-out".into());
        }
        if peer_save.is_some() && prepared_target.is_none() {
            return Err(
                "--prepared-target-loot with --peer-save requires --prepared-target".into(),
            );
        }
    }
    if prepared_target.is_some() {
        if peer_save.is_none() {
            if !prepared_room_rects.is_empty() {
                return Err(
                    "--prepared-target cannot be combined with --prepared-room-rect".into(),
                );
            }
            if prepared_encounter.is_none() || !single_room_neighborhood {
                return Err(
                    "--prepared-target requires --prepared-encounter and --prepared-neighborhood single-room".into(),
                );
            }
        } else if prepared_encounter.is_none() {
            return Err("--prepared-target with --peer-save requires --prepared-encounter".into());
        }
    }
    if prepared_encounter.is_some() || prepared_resident.is_some() {
        if prepared_encounter.is_some() && peer_save.is_some() && prepared_target.is_none() {
            return Err("--prepared-encounter cannot be combined with --peer-save".into());
        }
        if prepared_room.is_none()
            || prepared_act.is_none()
            || (!single_room_neighborhood && prepared_room_rects.is_empty())
        {
            return Err(
                "--prepared-encounter requires --prepared-room, --prepared-act, and a complete prepared neighborhood".into(),
            );
        }
    }
    if !prepared_room_rects.is_empty() {
        if prepared_room.is_none() || prepared_act.is_none() {
            return Err("--prepared-room-rect requires --prepared-room and --prepared-act".into());
        }
        if single_room_neighborhood {
            return Err(
                "--prepared-room-rect cannot be combined with --prepared-neighborhood".into(),
            );
        }
    }
    if save_out.is_some() && peer_save.is_some() {
        return Err("--save-out requires single-character admission without --peer-save".into());
    }
    if paired_save_out.is_some() && (peer_save.is_none() || prepared_target_loot.is_none()) {
        return Err("--paired-save-out requires --peer-save and --prepared-target-loot".into());
    }
    if prepared_peer_entry.is_some() && (prepared_room.is_none() || peer_save.is_none()) {
        return Err("--prepared-peer-entry requires --prepared-room and --peer-save".into());
    }
    if prepared_room.is_some() && peer_save.is_some() && prepared_peer_entry.is_none() {
        return Err("--prepared-room with --peer-save requires --prepared-peer-entry".into());
    }
    if single_room_neighborhood && (prepared_room.is_none() || prepared_act.is_none()) {
        return Err("--prepared-neighborhood requires --prepared-room and --prepared-act".into());
    }
    if !walk_slabs.is_empty() && (!ordinary_floor_walk || walk_slabs.len() < 2) {
        return Err(
            "--ordinary-walk-slab requires ordinary-floor-walk and two to four installed rooms"
                .into(),
        );
    }
    if generated_floor
        && (peer_save.is_none()
            || prepared_encounter.is_some()
            || prepared_resident.is_some()
            || prepared_latch.is_some()
            || prepared_companion.is_some()
            || prepared_saved_companion.is_some()
            || prepared_act_transition.is_some()
            || prepared_owner_alignment_state)
    {
        return Err(
            "generated-floor requires paired admission to the empty authored preset".into(),
        );
    }
    if prepared_level_link.is_some() {
        if prepared_room.is_none() || prepared_act.is_none() || !single_room_neighborhood {
            return Err("--prepared-level-link requires --prepared-room, --prepared-act, and --prepared-neighborhood single-room".into());
        }
        if peer_save.is_some() || prepared_waypoint.is_some() || prepared_target_loot.is_some() {
            return Err("--prepared-level-link requires scalar admission without --prepared-waypoint or --prepared-target-loot".into());
        }
    }
    if let Some(lifetime) = prepared_actor_cue_marker_lifetime {
        let cue = prepared_actor_cue
            .as_mut()
            .ok_or("--prepared-actor-cue-marker-lifetime requires --prepared-actor-cue")?;
        cue.marker_hold_after_cue = Some(lifetime);
    }
    if prepared_resident_position_on_clear && prepared_resident_state.is_none() {
        return Err(
            "--prepared-resident-position-on-clear requires --prepared-resident-state".into(),
        );
    }
    if let Some(state) = prepared_resident_state {
        let resident = prepared_resident
            .as_mut()
            .ok_or("--prepared-resident-state requires --prepared-encounter resident")?;
        resident.timed_state = Some(state);
        resident.state_stat = prepared_resident_state_stat;
    } else if prepared_resident_state_stat.is_some() {
        return Err("--prepared-resident-state-stat requires --prepared-resident-state".into());
    }
    if let Some(prompt) = prepared_resident_prompt {
        let resident = prepared_resident
            .as_mut()
            .ok_or("--prepared-resident-prompt requires --prepared-encounter resident")?;
        resident.prompt = Some(prompt);
    }
    if prepared_resident_interaction.is_some() && prepared_resident.is_none() {
        return Err(
            "--prepared-resident-interaction requires --prepared-encounter resident".into(),
        );
    }
    if prepared_quest_prompt.is_some() && (prepared_resident.is_none() || !authored_quest_bootstrap)
    {
        return Err(
            "--prepared-quest-prompt requires a prepared resident and --authored-quest-bootstrap"
                .into(),
        );
    }
    if let Some(lifetime) = prepared_target_loot_lifetime {
        let loot = prepared_target_loot
            .as_mut()
            .ok_or("--prepared-target-loot-lifetime requires --prepared-target-loot")?;
        loot.lifetime = Some(lifetime);
    }
    if prepared_target_loot_sweep_lifetime.is_some() {
        const OPTION: &str = "--prepared-target-loot-sweep-lifetime";
        if prepared_target_loot.is_none() {
            return Err(format!("{OPTION} requires --prepared-target-loot").into());
        }
        if peer_save.is_some() || prepared_peer_entry.is_some() {
            return Err(format!("{OPTION} requires single-character admission").into());
        }
        if prepared_target_loot_lifetime.is_some() {
            return Err(format!(
                "{OPTION} cannot be combined with --prepared-target-loot-lifetime"
            )
            .into());
        }
    }
    if let Some(act) = prepared_act {
        let room = prepared_room
            .as_mut()
            .ok_or("--prepared-act requires --prepared-room")?;
        room.act = Some(act);
        room.single_room_neighborhood = single_room_neighborhood;
        room.encounter = prepared_encounter;
    }
    let peer_profile = if mode == "serve-counter" {
        match (peer_profile, peer_save.is_some()) {
            (Some(peer_profile), true) => {
                let primary = profile
                    .as_deref()
                    .ok_or("serve-counter requires --profile NAME")?;
                if primary.eq_ignore_ascii_case(&peer_profile) {
                    return Err("paired counter profiles must be distinct".into());
                }
                Some(peer_profile)
            }
            (None, false) => None,
            _ => return Err("--peer-profile and --peer-save are required together".into()),
        }
    } else {
        None
    };
    let game_hash = game_hash.ok_or_else(|| format!("{mode} requires --game-hash N"))?;
    let game_token = game_token.ok_or_else(|| format!("{mode} requires --game-token N"))?;
    let save = save.ok_or_else(|| format!("{mode} requires --save PATH"))?;
    let mut archives = load_data(&[Some(&save), peer_save.as_deref(), fresh_template.as_deref()])?.open(true)?;
    let with_game_name = |ticket: JoinTicket| match game_name.as_deref() {
        Some(name) => ticket.with_game_name(name.as_bytes()),
        None => Ok(ticket),
    };
    let hosted = if mode == "serve-counter" {
        let profile = profile.ok_or("serve-counter requires --profile NAME")?;
        let ticket = JoinTicket::new(game_hash, game_token, &profile)?;
        if let Some((peer_profile, peer_save)) = peer_profile.zip(peer_save) {
            let authorized = [
                AuthorizedPeer {
                    identity: counter::PRIMARY_COUNTER,
                    ticket: with_game_name(ticket)?,
                },
                AuthorizedPeer {
                    identity: counter::SECONDARY_COUNTER,
                    ticket: with_game_name(JoinTicket::new(game_hash, game_token, &peer_profile)?)?,
                },
            ];
            let application = counter::PairedCounter::open(save, peer_save)?;
            HostedApplication::Paired(authorized, Box::new(application))
        } else {
            let application = counter::Counter::open(save)?;
            HostedApplication::Single(with_game_name(ticket)?, Box::new(application))
        }
    } else {
        if profile.is_some() {
            return Err("serve-character gets the profile from the save".into());
        }
        if let Some(peer_save) = peer_save {
            let paths = [save.as_path(), peer_save.as_path()];
            let target = prepared_target.map(|target| match prepared_actor_patrol {
                Some(patrol) => character::PreparedPairedEncounter::OwnerBoundPatrol {
                    target,
                    patrol,
                    actor_cue: prepared_actor_cue,
                },
                None => character::PreparedPairedEncounter::OwnerBound {
                    target,
                    actor_step: prepared_actor_step,
                    actor_cue: prepared_actor_cue,
                },
            });
            let ([primary, secondary], mut application) = match (
                prepared_room.zip(prepared_peer_entry),
                prepared_room_rects.as_slice(),
                target,
                prepared_resident,
                prepared_latch,
            ) {
                (Some((room, entry)), partition, target, resident, latch)
                    if prepared_owner_alignment_state && !partition.is_empty() =>
                {
                    let encounter = resident
                        .map(character::PreparedPairedEncounter::Resident)
                        .or(target);
                    character::PairedCharacterAdmission::open_prepared_with_owner_alignment(
                        paths,
                        game_hash,
                        game_token,
                        &mut archives,
                        room,
                        entry,
                        Some(partition),
                        encounter,
                        latch,
                    )
                }
                (room_entry, partition, target, resident, Some(latch)) => {
                    let (room, entry) = room_entry.ok_or(
                        "--prepared-latch requires --prepared-room and --prepared-peer-entry",
                    )?;
                    let encounter = match resident {
                        Some(resident) => {
                            Some(character::PreparedPairedEncounter::Resident(resident))
                        }
                        None => target,
                    };
                    character::PairedCharacterAdmission::open_prepared(
                        paths,
                        game_hash,
                        game_token,
                        &mut archives,
                        room,
                        entry,
                        (!partition.is_empty()).then_some(partition),
                        encounter,
                        Some(latch),
                    )
                }
                (Some((room, entry)), partition, _, Some(resident), None) => {
                    character::PairedCharacterAdmission::open_with_prepared_resident(
                        paths,
                        game_hash,
                        game_token,
                        &mut archives,
                        room,
                        entry,
                        (!partition.is_empty()).then_some(partition),
                        resident,
                    )
                }
                (Some((room, entry)), partition, target @ Some(_), None, None) => {
                    character::PairedCharacterAdmission::open_prepared(
                        paths,
                        game_hash,
                        game_token,
                        &mut archives,
                        room,
                        entry,
                        (!partition.is_empty()).then_some(partition),
                        target,
                        None,
                    )
                }
                (Some((room, entry)), [], None, None, None) if !walk_slabs.is_empty() => {
                    use std::io::Read;
                    if room.tile_origin != walk_slabs[0].0.map(i32::from)
                        || room.crop != [0..8 * walk_slabs.len(), 0..8]
                    {
                        return Err(
                            "prepared bounds must cover the supplied 8x8 Walk room strip".into(),
                        );
                    }
                    let mut slabs = Vec::new();
                    for (tile, path) in walk_slabs {
                        let mut bytes = Vec::new();
                        fs::File::open(path)?.take(3201).read_to_end(&mut bytes)?;
                        if bytes.len() != 3200 {
                            return Err(
                                "Walk room slab requires 1600 little-endian u16 cells".into()
                            );
                        }
                        let cells = bytes
                            .chunks_exact(2)
                            .map(|p| u16::from_le_bytes([p[0], p[1]]))
                            .collect();
                        slabs.push((tile, cells));
                    }
                    let marker = |[x, y]: [i64; 2]| -> Result<[u16; 2], std::num::TryFromIntError> {
                        Ok([u16::try_from(x)?, u16::try_from(y)?])
                    };
                    character::PairedCharacterAdmission::open_with_ordinary_walk_rooms(
                        paths,
                        game_hash,
                        game_token,
                        &mut archives,
                        room.act.expect("validated prepared act"),
                        [marker(room.entry)?, marker(entry)?],
                        slabs,
                    )
                }
                (Some((room, entry)), [], None, None, None) if ordinary_floor_walk => {
                    character::PairedCharacterAdmission::open_with_ordinary_floor_walk(
                        paths,
                        game_hash,
                        game_token,
                        &mut archives,
                        room,
                        entry,
                    )
                }
                (Some((room, entry)), [], None, None, None) if generated_floor => {
                    character::PairedCharacterAdmission::open_with_generated_floor(
                        paths,
                        game_hash,
                        game_token,
                        &mut archives,
                        room,
                        entry,
                    )
                }
                (Some((room, entry)), [], None, None, None) => {
                    character::PairedCharacterAdmission::open_with_prepared_room(
                        paths,
                        game_hash,
                        game_token,
                        &mut archives,
                        room,
                        entry,
                    )
                }
                (Some((room, entry)), partition, None, None, None) => {
                    character::PairedCharacterAdmission::open_with_prepared_partition(
                        paths,
                        game_hash,
                        game_token,
                        &mut archives,
                        room,
                        entry,
                        partition,
                    )
                }
                (None, _, _, _, None) => character::PairedCharacterAdmission::open(
                    paths,
                    game_hash,
                    game_token,
                    &mut archives,
                ),
            }?;
            if prepared_owner_alignment_state && prepared_room_rects.is_empty() {
                application.configure_prepared_owner_alignment_state(&mut archives)?;
            }
            if let Some(delay) = prepared_actor_target_run {
                application.configure_actor_target_run(delay)?;
            }
            if prepared_player_emotes {
                application.configure_player_emotes()?;
            }
            if let Some(delay) = prepared_latch_close_after {
                application.configure_latch_close(delay)?;
            }
            if let Some((position, unit_id)) = prepared_timed_door {
                application.configure_timed_door(&mut archives, position, unit_id)?;
            }
            if let Some((position, previous_guid, saved, deadline)) = prepared_restored_shrine {
                application.configure_restored_shrine(position, previous_guid, saved, deadline)?;
            }
            if let Some((after, sound)) = prepared_latch_sound {
                application.configure_latch_sound(after, sound)?;
            }
            if let Some(accounts) = prepared_event_accounts {
                application.configure_event_accounts(
                    accounts
                        .each_ref()
                        .map(|account| account.as_encoded_bytes()),
                )?;
            }
            if let Some(spec) = prepared_act_transition {
                application.configure_act_transition(spec)?;
            }
            if let Some(spec) = prepared_target_loot {
                application.configure_ground_item(spec)?;
            }
            if let Some(spec) = prepared_companion {
                application.configure_prepared_companion(spec)?;
            }
            if let Some((owner, path, position)) = prepared_saved_companion {
                let table = fs::read_to_string(path)?;
                application.configure_prepared_saved_companion(owner, position, &table)?;
            }
            if let Some(radius) = prepared_resident_interaction {
                application.configure_prepared_resident_interaction(radius)?;
            }
            if prepared_resident_position_on_clear {
                application.configure_prepared_resident_position_on_clear()?;
            }
            if let Some(output) = paired_save_out.as_deref() {
                application.configure_ground_snapshot(output, archives.kind(), paths)?;
            }
            if persist {
                application.persist_in_place(paths)?;
            }
            if paired_egress_frames {
                application.enable_egress_frames(&mut archives)?;
            }
            if authored_quest_bootstrap {
                application.enable_authored_quest_bootstrap()?;
            }
            if let Some(size_x) = prepared_quest_prompt {
                application.configure_prepared_quest_prompt(size_x)?;
            }
            let named = |peer: AuthorizedPeer| -> io::Result<AuthorizedPeer> {
                Ok(AuthorizedPeer {
                    identity: peer.identity,
                    ticket: with_game_name(peer.ticket)?,
                })
            };
            HostedApplication::Paired([named(primary)?, named(secondary)?], Box::new(application))
        } else {
            let (ticket, mut character) = match (
                prepared_room,
                save_out.as_deref(),
                prepared_idle_status,
                fresh_template.as_deref(),
            ) {
                (room, output, _, Some(template)) => {
                    let output = if persist {
                        None
                    } else {
                        Some(output.ok_or("--initialize-fresh requires --save-out OUT")?)
                    };
                    character::CharacterAdmission::open_with_fresh_template(
                        &save,
                        template,
                        output,
                        game_hash,
                        game_token,
                        &mut archives,
                        room,
                    )?
                }
                (room, _, Some(delay), None) => {
                    let room = room.ok_or("--prepared-idle-status requires --prepared-room")?;
                    character::CharacterAdmission::open_with_prepared_idle_status(
                        &save,
                        game_hash,
                        game_token,
                        &mut archives,
                        room,
                        delay,
                    )?
                }
                (Some(room), output, None, None) => match prepared_target {
                    Some(target) => {
                        if let Some(loot) = prepared_target_loot {
                            let output = output.expect("validated prepared target loot snapshot");
                            character::CharacterAdmission::open_with_prepared_encounter_loot(
                                &save,
                                output,
                                game_hash,
                                game_token,
                                &mut archives,
                                room,
                                (target, loot, prepared_target_reward),
                            )?
                        } else if let Some(reward) = prepared_target_reward {
                            let output = output.expect("validated prepared target reward snapshot");
                            character::CharacterAdmission::open_with_prepared_encounter_reward(
                                &save,
                                output,
                                game_hash,
                                game_token,
                                &mut archives,
                                room,
                                (target, reward),
                            )?
                        } else {
                            character::CharacterAdmission::open_with_prepared_encounter_target(
                                &save,
                                output,
                                game_hash,
                                game_token,
                                &mut archives,
                                room,
                                target,
                            )?
                        }
                    }
                    None if prepared_owner_alignment_state && !prepared_room_rects.is_empty() => {
                        character::CharacterAdmission::open_with_prepared_partition_and_owner_alignment(
                            &save,
                            output,
                            game_hash,
                            game_token,
                            &mut archives,
                            room,
                            &prepared_room_rects,
                        )?
                    }
                    None if !prepared_room_rects.is_empty() => {
                        character::CharacterAdmission::open_with_prepared_partition(
                            &save,
                            output,
                            game_hash,
                            game_token,
                            &mut archives,
                            room,
                            &prepared_room_rects,
                        )?
                    }
                    None => character::CharacterAdmission::open_with_prepared_room(
                        &save,
                        output,
                        game_hash,
                        game_token,
                        &mut archives,
                        room,
                    )?,
                },
                (None, Some(output), None, None) => character::CharacterAdmission::open_with_snapshot(
                    &save,
                    output,
                    game_hash,
                    game_token,
                    &mut archives,
                )?,
                (None, None, None, None) => character::CharacterAdmission::open(
                    &save,
                    game_hash,
                    game_token,
                    &mut archives,
                )?,
            };
            if persist && fresh_template.is_none() {
                character.persist_in_place(&save)?;
            }
            if open_host {
                character.host_open_game()?;
            }
            if prepared_owner_alignment_state && prepared_room_rects.is_empty() {
                character.configure_prepared_owner_alignment_state(&mut archives)?;
            }
            if let Some(spec) = prepared_waypoint {
                character.configure_prepared_waypoint(spec)?;
            }
            for (position, unit_id, class_id, object_mode) in prepared_objects {
                character.configure_prepared_object(
                    &mut archives,
                    position,
                    unit_id,
                    class_id,
                    object_mode,
                )?;
            }
            if let Some(lifetime) = prepared_target_loot_sweep_lifetime {
                character.configure_loot_sweep(lifetime)?;
            }
            if let Some((frames, total)) = prepared_idle_experience {
                character.configure_prepared_idle_experience(frames, total)?;
            }
            if prepared_owner_life_from_save {
                character.configure_prepared_owner_life_from_save()?;
            }
            if prepared_equipped_root {
                character.configure_prepared_equipped_root()?;
            }
            if let Some(spec) = prepared_level_link {
                character.configure_prepared_level_link(&mut archives, spec)?;
            }
            if let Some((first_delay, period, amount_q8)) = prepared_owner_life_recurrence {
                character.configure_prepared_owner_life_recurrence(
                    first_delay,
                    period,
                    amount_q8,
                )?;
            }
            if authored_quest_bootstrap {
                character.enable_authored_quest_bootstrap()?;
            }
            if prepared_strength_allocation {
                character.configure_prepared_strength_allocation()?;
            }
            if egress_frames {
                character.enable_egress_frames(&mut archives)?;
            }
            if prepared_den_cleared || prepared_diablo_killed.is_some() {
                character.configure_quest_timer_fixture(
                    prepared_den_cleared,
                    prepared_diablo_killed,
                )?;
            }
            HostedApplication::Single(with_game_name(ticket)?, Box::new(character))
        }
    };
    if mode == "serve-counter" {
        let member = r"data\global\excel\levels.bin";
        let levels = archives.read_gameplay(member)?.ok_or("missing legacy levels.bin")?;
        println!("loaded {member} from {} ({} bytes)", levels.archive, levels.bytes.len());
    }
    drop(archives);

    let listener = TcpListener::bind(listen)?;
    announce(&listener)?;
    let stop = match exit_after {
        Some(duration) => host::StopHandle::after(duration)?,
        None => host::StopHandle::default(),
    };
    if exit_on_input_end {
        let input_end = stop.clone();
        std::thread::Builder::new()
            .name("d2-host-input-end".into())
            .spawn(move || {
                let _ = io::copy(&mut io::stdin().lock(), &mut io::sink());
                input_end.request_stop();
            })?;
    }
    match hosted {
        HostedApplication::Single(ticket, mut application) => host::serve_with_stop(
            listener,
            compression,
            &ticket,
            application.as_mut(),
            session_limit,
            &stop,
        )?,
        HostedApplication::Paired(authorized, mut application) => multi_peer::run_with_options(
            listener,
            compression,
            &authorized,
            application.as_mut(),
            &stop,
            HostOptions {
                session_limit,
                advertise: game_name.as_ref().map(|_| authorized[0].identity),
            },
        )?,
    }
    Ok(())
}

#[test]
fn fresh_template_must_match_the_selected_save_layout() {
    let directory = tempfile::tempdir().unwrap();
    let path = |name| directory.path().join(name);
    let legacy = path("legacy.d2s");
    let converted = path("converted.d2s");
    fs::write(data_source::save_layout_path(&converted), b"d2r\n").unwrap();
    let output = path("initialized.d2s");
    // Both input layouts must be checked before opening the archives or reading either save.
    for (kind, fresh, template) in [
        (DataKind::Legacy, &legacy, &converted),
        (DataKind::D2r, &converted, &legacy),
    ] {
        let args = [
            "--data".into(), kind.name().into(),
            "--data-dir".into(), path("missing").into_os_string(),
            "--game-hash".into(), "1".into(),
            "--game-token".into(), "1".into(),
            "--save".into(), fresh.as_os_str().to_owned(),
            "--initialize-fresh".into(), template.as_os_str().to_owned(),
            "--save-out".into(), output.as_os_str().to_owned(),
        ];
        let error = serve_application("serve-character", args.into_iter()).unwrap_err();
        let mismatch = data_source::check_save_layout(template, kind).unwrap_err();
        assert_eq!(error.to_string(), mismatch.to_string());
        assert!(!output.exists());
        assert!(!data_source::save_layout_path(&output).exists());
    }
}

#[test]
fn failed_data_open_leaves_both_snapshot_layouts_untouched() {
    let directory = tempfile::tempdir().unwrap();
    let path = |name| directory.path().join(name);
    let input = path("input.d2s");
    let peer = path("peer.d2s");
    for save in [&input, &peer] {
        fs::write(save, b"input").unwrap();
        fs::write(data_source::save_layout_path(save), b"d2r\n").unwrap();
    }
    let single = path("classic.d2s");
    let paired = path("winner.d2s");
    let stale = data_source::save_layout_path(&paired);
    fs::write(&single, b"classic").unwrap();
    fs::write(&stale, b"existing marker").unwrap();
    let args = [
        "--live-world".into(),
        "--data".into(), "d2r".into(),
        "--data-dir".into(), path("missing").into_os_string(),
        "--game-hash".into(), "1".into(),
        "--game-token".into(), "1".into(),
        "--save".into(), input.into_os_string(),
        "--peer-save".into(), peer.into_os_string(),
        "--save-out".into(), single.clone().into_os_string(),
        "--paired-save-out".into(), paired.clone().into_os_string(),
    ];
    let error = serve_application("serve-character", args.into_iter()).unwrap_err();
    assert!(error.to_string().contains(&path("missing").display().to_string()), "{error}");
    assert_eq!(fs::read(&single).unwrap(), b"classic");
    assert!(!data_source::save_layout_path(&single).exists());
    assert!(!paired.exists());
    assert_eq!(fs::read(stale).unwrap(), b"existing marker");
}
