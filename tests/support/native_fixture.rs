//! Native data and an initialized character shared by the open and realm loopback clients.

use std::{
    env, io,
    io::{Read, Write},
    net::TcpStream,
    path::{Path, PathBuf},
};

use d2_gs::d2r;
use d2_save::{
    d2r::{D2rSave, game_version},
    layout::{
        char_stats::CharStat as NativeStat,
        d2r_head::{HeaderLadder, LadderV104, QuestRecord, SkillKey, WaypointRecord},
        d2r_item_lists::DemonSection,
    },
};
use d2_server::{character::native_load::NativeTables, data_source::DataSource};

/// A level-two character with one rank in the first class skill and five free stat points.
pub(super) fn initialized_character(name: &str, class: u8) -> D2rSave {
    let mut save = D2rSave::default();
    let h = &mut save.head.header;
    h.version = d2r::SAVE_VERSION;
    h.class = class;
    h.level = 2;
    h.stats = 16;
    h.skills = 30;
    h.skill_keys = vec![SkillKey { skill: u16::MAX, key: 0 }; 16];
    h.selected_skills.resize(4, Default::default());
    h.component = vec![0; 16];
    h.comp_color = vec![0; 16];
    h.town = vec![0x80, 0, 0];
    h.ladder = HeaderLadder::LadderV104(LadderV104 {
        game_version: game_version::WARLOCK,
        save_times: vec![13; 6],
        experiences: vec![37; 6],
        ..Default::default()
    });
    h.preview_items.resize(4, Default::default());
    h.preview_name = vec![0; 96];
    h.preview_name[..name.len()].copy_from_slice(name.as_bytes());
    h.reserved = 0x1234_5678;
    save.head.quests.version = 6;
    save.head.quests.size = 298;
    save.head.quests.records = vec![QuestRecord { words: vec![0; 48] }; 3];
    save.head.waypoints.unk_02 = 1;
    save.head.waypoints.size = 80;
    save.head.waypoints.records = vec![WaypointRecord {
        history: vec![0x102, 1, 0, 0, 0, 0, 0, 0],
        ..Default::default()
    }; 3];
    save.head.intro.size = 52;
    save.head.intro.quest_intro = vec![vec![0; 8]; 3];
    save.head.intro.npc_intro = vec![vec![0; 8]; 3];
    let values = [
        20, 15, 25, 20, 5, 0, // attributes and unspent points
        52 << 8, 52 << 8, 16 << 8, 16 << 8, 85 << 8, 85 << 8, // current and maximum vitals
        2, 500, 123, 0, // level, experience, carried and stashed gold
    ];
    for (id, value) in values.into_iter().enumerate() {
        save.stats.stats.push(NativeStat { id: id as u16, param: Some(0), value: Some(value) });
    }
    save.stats.stats.push(NativeStat { id: 511, ..Default::default() });
    save.skills.ranks = vec![0; 30];
    save.skills.ranks[0] = 1;

    save.items.tail.get_or_insert_default().demon = Some(DemonSection {
        section_version: 1,
        padding: 9,
        ..Default::default()
    });
    save.items.trailing = vec![0x51, 0x37];
    save
}

pub(super) fn native_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for variable in ["D2_SERVER_TEST_DATA_D2R", "D2_SERVER_TEST_DATA_D2R_INSTALL"] {
        if let Some(value) = env::var_os(variable) {
            paths.extend(env::split_paths(&value).filter(|path| !path.as_os_str().is_empty()));
        }
    }
    if paths.is_empty() {
        eprintln!("skipped: set D2_SERVER_TEST_DATA_D2R or D2_SERVER_TEST_DATA_D2R_INSTALL");
    }
    paths
}

pub(super) fn native_tables(path: &Path) -> (d2r::Profile, NativeTables) {
    let mut source = DataSource::open_native_d2r(path).unwrap();
    let build = source.data_build().unwrap().unwrap();
    let profile = d2r::Profile::new(build, d2r::ALL_CAPABILITIES);
    assert_eq!((profile.layout, profile.capabilities), (2, 0x39f));
    profile.validate().unwrap();
    eprintln!("native D2R build {build} in {}", path.display());
    (profile, NativeTables::read(&mut source).unwrap())
}

pub(super) fn reject_profiles(profile: d2r::Profile, connect: impl Fn() -> TcpStream) {
    let other_build = if profile.build == 95032 { 93847 } else { 95032 };
    for other in [
        d2r::Profile::new(other_build, d2r::ALL_CAPABILITIES),
        d2r::Profile::new(profile.build, d2r::REQUIRED_CAPABILITIES),
    ] {
        let mut socket = connect();
        let mut block = [0; d2r::PROFILE_LEN];
        socket.read_exact(&mut block).unwrap();
        assert_eq!(block, profile.hello().unwrap());
        // A conforming client would stop locally. Send a well-formed selection
        // for the other profile to exercise rejection by the host.
        socket.write_all(&other.select(&other.hello().unwrap()).unwrap()).unwrap();
        socket.read_exact(&mut block).unwrap();
        assert_eq!(other.accepted(&block).unwrap_err().kind(), io::ErrorKind::ConnectionRefused);
        assert_eq!(socket.read(&mut [0]).unwrap(), 0, "no greeting after rejection");
    }
}
