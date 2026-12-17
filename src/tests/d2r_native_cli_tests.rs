use super::super::{
    DataKind, DataRoot, parse_control_config, parse_realm_config, parse_realm_options, parse_tcpip_config,
};
use std::ffi::OsString;
use std::net::SocketAddr;

fn host_roots(options: &[&str]) -> [Result<DataRoot, String>; 2] {
    let args = || options.iter().copied().map(OsString::from);
    let listen = ["-ip", "127.0.0.1"].map(OsString::from);
    [
        parse_tcpip_config(listen.into_iter().chain(args()))
            .map(|(config, _, _, _)| config.data_root)
            .map_err(|error| error.to_string()),
        parse_control_config(args())
            .map(|(root, _, _, _)| root)
            .map_err(|error| error.to_string()),
    ]
}

#[test]
fn native_is_opt_in_even_for_a_d2r_installation() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().to_str().unwrap();
    for root in host_roots(&["--data-dir", path]) {
        assert_eq!(root.unwrap(), DataRoot::legacy(path));
    }
    // Explicit paths need no markers at parse time.
    for options in [
        &["--d2r", "--data-dir", path][..],
        &["--data", "d2r", "--data-dir", path, "--d2r"],
        &["--d2r", "--data", "d2r", "--data-dir", path],
    ] {
        for root in host_roots(options) {
            assert_eq!(root.unwrap(), DataRoot::native_d2r(path));
        }
    }
    for root in host_roots(&["--data", "d2r", "--data-dir", path]) {
        assert_eq!(root.unwrap(), DataRoot::new(DataKind::D2r, path));
    }
    std::fs::write(tmp.path().join(".build.info"), "").unwrap();
    for root in host_roots(&["--data-dir", path]) {
        assert_eq!(root.unwrap(), DataRoot::new(DataKind::D2r, path));
    }
    for root in host_roots(&["--data-dir", path, "--d2r"]) {
        assert_eq!(root.unwrap(), DataRoot::native_d2r(path));
    }
}

#[test]
fn native_without_a_path_uses_installation_discovery() {
    let expected = DataRoot::from_options(Some(DataKind::D2rNative), None);
    for root in host_roots(&["--d2r"]) {
        assert_eq!(root, expected);
    }
}

#[test]
fn native_rejects_conflicting_options_before_discovery() {
    for (options, conflict) in [
        (&["--d2r", "--data", "legacy"][..], "--data legacy"),
        (&["--data", "legacy", "--d2r"], "--data legacy"),
        (&["--data", "legacy", "--data", "d2r", "--d2r"], "--data legacy"),
        (&["--mod-dir", "tables", "--d2r"], "--mod-dir"),
        (&["--d2r", "--config-dir", "tables"], "--config-dir"),
        (&["--d2r", "--d2r-unverified-build"], "--d2r-unverified-build"),
        (&["--data", "d2r-native"], "unknown data layout"),
        (&["--d2r", "--data-dir", ""], "nonempty path"),
    ] {
        for root in host_roots(options) {
            let error = root.unwrap_err();
            assert!(error.contains(conflict), "{options:?}: {error}");
        }
    }
}

#[test]
fn native_hosts_keep_their_own_options_and_support_all_three_editions() {
    let args = [
        "-ip", "127.0.0.1", "--data-dir", "Game Files", "--game-name", "Native",
        "--hardcore", "--d2r", "--exit-on-input-end",
    ];
    let (config, exit, _, _) = parse_tcpip_config(args.into_iter().map(OsString::from)).unwrap();
    assert!(exit);
    assert_eq!(config.data_root, DataRoot::native_d2r("Game Files"));
    let hosted = config.hosted.unwrap();
    assert!(hosted.hardcore && hosted.expansion && hosted.edition == 3);

    for (extra, expected_edition, expected_expansion) in [
        (&["--classic"][..], 1, false),
        (&["--edition", "1"], 1, false),
        (&["--edition", "classic"], 1, false),
        (&["--edition", "1", "--classic"], 1, false),
        (&["--edition", "2"], 2, true),
        (&["--edition", "expansion"], 2, true),
        (&["--edition", "3"], 3, true),
        (&["--edition", "rotw"], 3, true),
    ] {
        let (config, _, _, _) =
            parse_tcpip_config(args.into_iter().chain(extra.iter().copied()).map(OsString::from)).unwrap();
        let hosted = config.hosted.unwrap();
        assert_eq!((hosted.edition, hosted.expansion), (expected_edition, expected_expansion), "{extra:?}");
    }
    for bad in [
        &["--edition", "2", "--classic"][..],
        &["--edition", "rotw", "--classic"],
        &["--edition", "4"],
        &["--edition", "1", "--edition", "2"],
    ] {
        assert!(parse_tcpip_config(args.into_iter().chain(bad.iter().copied()).map(OsString::from)).is_err(), "{bad:?}");
    }
    for bad in ["--game-name Game --edition 2", "--d2r --edition 2"] {
        assert!(parse_tcpip_config(tcpip_args(bad)).is_err(), "{bad}");
    }

    let args = ["--debug-commands", "--d2r", "--data-dir", "Game Files"];
    let (root, debug, _, _) = parse_control_config(args.into_iter().map(OsString::from)).unwrap();
    assert!(debug);
    assert_eq!(root, config.data_root);
}

fn tcpip_args(options: &str) -> impl Iterator<Item = OsString> {
    ["-ip", "127.0.0.1", "--data-dir", "base"]
        .into_iter()
        .chain(options.split_ascii_whitespace())
        .map(OsString::from)
}

#[test]
fn terror_zones_default_on_for_named_games_and_accept_native_choices() {
    for (options, expected) in [
        ("--d2r --game-name Game", true),
        ("--d2r --game-name Game --terror-zones on", true),
        ("--terror-zones off --game-name Game --d2r", false),
        ("--data d2r --game-name Game", true),
    ] {
        let (config, _, _, _) = parse_tcpip_config(tcpip_args(options)).unwrap();
        assert_eq!(config.hosted.unwrap().terror_zones, expected, "{options}");
    }
}

#[test]
fn terror_zones_reject_invalid_repeated_or_misplaced_choices() {
    for options in [
        "--game-name Game --terror-zones off",
        "--data d2r --game-name Game --terror-zones on",
        "--d2r --terror-zones off",
        "--d2r --game-name Game --terror-zones",
        "--d2r --game-name Game --terror-zones true",
        "--d2r --game-name Game --terror-zones off --terror-zones on",
        "--d2r --game-name Game --terror-zones on --terror-zones on",
    ] {
        let error = parse_tcpip_config(tcpip_args(options)).err().unwrap().to_string();
        assert!(error.contains("--terror-zones"), "{options}: {error}");
    }
    let args = ["--d2r", "--data-dir", "base", "--terror-zones", "off"];
    let error = parse_control_config(args.into_iter().map(OsString::from)).unwrap_err();
    assert!(error.to_string().contains("--terror-zones"));
}

#[test]
fn compatibility_options_still_apply_without_native_mode() {
    let args = ["--data", "d2r", "--data-dir", "base", "--d2r-unverified-build"];
    let (root, _, _, _) = parse_control_config(args.into_iter().map(OsString::from)).unwrap();
    assert_eq!(root, DataRoot::new(DataKind::D2r, "base").with_unverified_build(true));
    let args = ["-ip", "127.0.0.1", "--data-dir", "base", "--game-name", "Game", "--classic"];
    let (config, _, _, _) = parse_tcpip_config(args.into_iter().map(OsString::from)).unwrap();
    assert!(!config.hosted.unwrap().expansion);
}

#[test]
fn other_game_hosts_refuse_native_mode() {
    let expected = "--d2r requires serve-tcpip or serve-control";
    for mode in ["serve-character", "serve-counter"] {
        super::assert_error(mode, &["--data d2r --d2r"], expected);
    }
}

fn realm_args(options: &str) -> impl Iterator<Item = OsString> {
    ["--store", "127.0.0.1:6380", "--gsid", "7", "--game-id", "40001"]
        .into_iter()
        .chain(options.split_ascii_whitespace())
        .map(OsString::from)
}

#[test]
fn private_realm_selects_native_data_and_keeps_live_options() {
    let args = realm_args("--d2r --data-dir base --listen 127.0.0.1:4100");
    let config = parse_realm_config(args).unwrap();
    assert_eq!(config.data_root, DataRoot::native_d2r("base"));
    assert!(config.live_world);
    assert_eq!(config.store_addr, SocketAddr::from(([127, 0, 0, 1], 6380)));
    assert_eq!(config.listen, SocketAddr::from(([127, 0, 0, 1], 4100)));
    assert_eq!((config.gsid, config.game_id), (7, 40001));

    let config = parse_realm_config(realm_args(
        "--data-dir base --live-world --game-count 6 --game-slots 4 --seats 8 \
         --game-seed 1234 --write-saves --exit-on-input-end --d2r",
    ))
    .unwrap();
    assert_eq!(config.data_root, DataRoot::native_d2r("base"));
    assert!(config.live_world && config.write_saves && config.exit_on_input_end);
    assert_eq!((config.game_count.get(), config.game_slots, config.seats), (6, 4, 8));
    assert_eq!(config.game_seed, Some(1234));
}

#[test]
fn private_realm_requires_an_explicit_root_and_rejects_conflicts() {
    for (options, conflict) in [
        ("--d2r", "--data-dir"),
        ("--d2r --data-dir base --d2r", "--d2r"),
        ("--d2r --data-dir base --admission-probe", "--admission-probe"),
        ("--data-dir base --data legacy --d2r", "--data"),
        ("--d2r --data-dir base --data d2r", "--data"),
        ("--mod-dir tables --d2r --data-dir base", "--mod-dir"),
        ("--d2r --data-dir base --config-dir tables", "--config-dir"),
        ("--d2r --data-dir base --d2r-unverified-build", "--d2r-unverified-build"),
    ] {
        let error = parse_realm_config(realm_args(options)).err().unwrap().to_string();
        assert!(error.contains(conflict), "{options}: {error}");
    }
    let args = realm_args("--d2r --data-dir").chain([OsString::new()]);
    let error = parse_realm_config(args).err().unwrap();
    assert!(error.to_string().contains("nonempty path"));
}

#[test]
fn realm_without_native_flag_keeps_legacy_data_rules() {
    let config = parse_realm_config(realm_args("--data-dir base")).unwrap();
    assert_eq!(config.data_root, DataRoot::legacy("base"));
    let config = parse_realm_config(realm_args(
        "--data-dir base --data legacy --mod-dir tables --admission-probe",
    ))
    .unwrap();
    assert!(!config.live_world);
    assert_eq!(
        config.data_root,
        DataRoot::legacy("base").with_mod_dir(Some("tables".into())),
    );
    let args = realm_args("--data-dir base --data d2r");
    let error = parse_realm_config(args).err().unwrap();
    assert!(error.to_string().contains("serve-realm cannot use --data d2r"));
}

#[test]
fn shared_stash_is_explicit_for_each_native_host() {
    for (flag, expected) in [("", false), ("--shared-stash", true)] {
        let options = format!("{flag} --d2r --data-dir base");
        let (_, exit, stash, _) = parse_tcpip_config(tcpip_args(&format!("--d2r {flag}"))).unwrap();
        assert_eq!((exit, stash), (false, expected));
        let (_, debug, stash, _) = parse_control_config(options.split_whitespace().map(OsString::from)).unwrap();
        assert_eq!((debug, stash), (false, expected));
        let (config, stash, _) = parse_realm_options(realm_args(&format!("--write-saves {options}"))).unwrap();
        assert!(config.write_saves);
        assert_eq!(stash, expected);
    }
}

#[test]
fn shared_stash_rejects_missing_native_mode_duplicates_and_conflicts() {
    for (options, conflict) in [
        ("--shared-stash", "--d2r"),
        ("--data d2r --shared-stash", "--d2r"),
        ("--shared-stash --d2r --shared-stash", "--shared-stash"),
        ("--d2r --shared-stash --d2r", "--d2r"),
        ("--shared-stash --d2r --mod-dir tables", "--mod-dir"),
        ("--d2r --shared-stash --d2r-unverified-build", "--d2r-unverified-build"),
    ] {
        for root in host_roots(&options.split_whitespace().collect::<Vec<_>>()) {
            let error = root.unwrap_err();
            assert!(error.contains(conflict), "{options}: {error}");
        }
        let args = format!("--data-dir base --write-saves {options}");
        let error = parse_realm_options(realm_args(&args)).err().unwrap().to_string();
        assert!(error.contains(conflict), "{options}: {error}");
    }
    for (extra, expected_edition, expected_expansion) in [
        ("--classic", 1u8, false),
        ("--edition 1", 1, false),
        ("--edition 2", 2, true),
        ("--edition 3", 3, true),
    ] {
        let line = format!("--d2r --shared-stash --game-name Game {extra}");
        let args = tcpip_args(&line);
        let (config, _, shared_stash, _) = parse_tcpip_config(args).unwrap();
        assert!(shared_stash);
        let hosted = config.hosted.unwrap();
        assert_eq!(hosted.edition, expected_edition);
        assert_eq!(hosted.expansion, expected_expansion);
    }
    for (flags, conflict) in [
        ("", "--write-saves"),
        ("--write-saves --write-saves", "--write-saves"),
        ("--write-saves --admission-probe", "--admission-probe"),
    ] {
        let args = format!("--data-dir base --d2r --shared-stash {flags}");
        let error = parse_realm_options(realm_args(&args)).err().unwrap().to_string();
        assert!(error.contains(conflict), "{flags}: {error}");
    }
}
