//! One bounded request per process. Reserve stdout for the save or its summary.
use std::{
    error::Error,
    ffi::OsString,
    io::{self, Read, Write},
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

use d2_gs::open_game::D2R_UPLOAD_LIMIT;
use d2_server::{
    character::{native_load::NativeTables, native_starter},
    data_source::DataRoot,
    seed::streams::FORCED_SEED_SENTINEL,
};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Starter {
    name: String,
    class: u8,
    hardcore: bool,
    ladder: bool,
    #[serde(default)]
    edition: Option<u8>,
}

pub(super) enum Action {
    Create,
    Inspect,
}

fn options(mut args: impl Iterator<Item = OsString>) -> Result<DataRoot, &'static str> {
    let mut native = false;
    let mut path = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--d2r") if !native => native = true,
            Some("--data-dir") if path.is_none() => {
                let value = args.next().filter(|v| !v.is_empty()).ok_or("missing --data-dir value")?;
                path = Some(PathBuf::from(value));
            }
            _ => return Err("expected --d2r and --data-dir PATH exactly once"),
        }
    }
    if !native {
        return Err("realm character tools require --d2r");
    }
    Ok(DataRoot::native_d2r(path.ok_or("missing --data-dir PATH")?))
}

fn confirmed_act(towns: &[u8]) -> Option<u8> {
    let mut marked = towns.iter().copied().filter(|town| town & 0x80 != 0);
    let act = marked.next()? & 0x7f;
    (act < 5 && marked.next().is_none()).then_some(act)
}

pub(super) fn run(args: impl Iterator<Item = OsString>, action: Action) -> Result<(), Box<dyn Error>> {
    let root = options(args)?;
    let limit = match action {
        Action::Create => 4097,
        Action::Inspect => u64::from(D2R_UPLOAD_LIMIT),
    };
    let mut input = Vec::new();
    io::stdin().lock().take(limit).read_to_end(&mut input)?;
    if input.is_empty() || input.len() as u64 == limit {
        return Err("invalid realm character request length".into());
    }
    let bytes = match action {
        Action::Create => {
            // Struct deserialization also accepts positional arrays. This command
            // requires named fields so a new field cannot shift an older request.
            if !input.trim_ascii_start().starts_with(b"{") {
                return Err("expected one realm character object".into());
            }
            let req: Starter = serde_json::from_slice(&input)?;
            let edition = req.edition.unwrap_or(d2_save::d2r::game_version::WARLOCK);
            let seconds = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
            let expansion = edition != d2_save::d2r::game_version::CLASSIC;
            let mut source = root.for_native_edition(edition).open(expansion)?;
            native_starter::create_for_edition(
                &mut source, &req.name, req.class, edition, req.hardcore, req.ladder,
                FORCED_SEED_SENTINEL, u32::try_from(seconds)?,
            )?
        }
        Action::Inspect => {
            use d2_save::{
                d2r::game_version,
                layout::d2r_head::{D2rHead, HeaderLadder, Params, Reader},
            };
            let head = D2rHead::read(&mut Reader::new(&input), &Params {})
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid native realm character"))?;
            let HeaderLadder::LadderV104(ladder) = &head.header.ladder else {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid native realm character").into());
            };
            let edition = ladder.game_version;
            if !matches!(edition, game_version::CLASSIC | game_version::EXPANSION | game_version::WARLOCK) {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid native realm character edition").into());
            }
            let expansion = edition != game_version::CLASSIC;
            let mut source = root.for_native_edition(edition).open(expansion)?;
            let tables = NativeTables::read(&mut source)?;
            let save = tables.inspect_realm(&input)?;
            let header = &save.head.header;
            let progression = header.progression & 0x1f;
            // The edition determines expansion. Only the three mode flags
            // below come from the status byte. The gateway packs titles itself.
            let flags = (header.status & (0x04 | 0x08 | 0x40)) | if expansion { 0x20 } else { 0 };
            let acts = if expansion { 5 } else { 4 };
            let summary = serde_json::json!({
                "version": save.version(), "edition": save.game_version(),
                "name": save.name(), "class": save.class(), "level": save.level(),
                "flags": flags, "progression": progression,
                "max_difficulty": (progression / acts).min(2),
                "act": confirmed_act(&header.town),
                "appearance": &header.component[..11], "colors": &header.comp_color[..11],
            });
            let mut bytes = serde_json::to_vec(&summary)?;
            bytes.push(b'\n');
            bytes
        }
    };
    let mut output = io::stdout().lock();
    output.write_all(&bytes)?;
    output.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn realm_character_tools_require_one_native_installation() {
        for args in [
            "", "--data-dir data", "--d2r", "--d2r --data-dir",
            "--d2r --d2r --data-dir data", "--d2r --data-dir a --data-dir b",
            "--d2r --data-dir data --data legacy", "--d2r --data-dir data --d2r-unverified-build",
        ] {
            assert!(options(args.split_whitespace().map(OsString::from)).is_err(), "{args}");
        }
        assert!(options(["--data-dir", "saved data", "--d2r"].into_iter().map(OsString::from))
            .unwrap().is_native_d2r());
        assert_eq!(confirmed_act(&[0x80, 0, 0]), Some(0));
        assert_eq!(confirmed_act(&[0, 0x84, 0]), Some(4));
        for banks in [[0x83, 0, 0x80], [0, 0, 4], [0, 0x85, 0]] {
            assert_eq!(confirmed_act(&banks), None);
        }
    }
}
