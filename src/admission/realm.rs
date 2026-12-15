//! Realm tickets and snapshots use the same validated character and first live
//! state as the open host. Only the realm control worker seals a stored image.
use std::{io, sync::Arc, time::SystemTime};

use super::{Admission, NativeSeat, Tables};
use crate::{
    character::{CharacterAdmission, RealmSaveImage as ClassicImage, live_world::LiveSave, native_load::{NativeAdmission, NativeTables}},
    save_transfer::UploadGameSpec,
    session::{Application, ApplicationLoad, JoinTicket},
};
use d2_gs::d2gs_messages::{ClientMessage, ServerMessage, s2c};
use d2_save::d2r::{D2rSave, game_version};

impl Admission {
    pub(crate) fn from_realm_mode_save(
        bytes: Vec<u8>,
        game_id: u16,
        name: &str,
        expansion: bool,
        hardcore: bool,
        difficulty: u8,
        ladder: bool,
        edition: u8,
        tables: &Tables,
    ) -> io::Result<(JoinTicket, Self)> {
        match tables {
            Tables::Classic(tables) => {
                let (ticket, hero) = CharacterAdmission::from_realm_mode_save(
                    bytes, game_id, name, expansion, hardcore, difficulty, ladder, tables,
                )?;
                Ok((ticket, Self::Classic(Box::new(hero))))
            }
            Tables::Native { rotw, base } => {
                let tables = if edition == game_version::WARLOCK { rotw } else { base };
                let spec = UploadGameSpec {
                    char_name: name,
                    expansion,
                    hardcore,
                    difficulty,
                    ladder,
                    is_bnet: true,
                };
                let hero = NativeAdmission::from_network_save(&bytes, &spec, edition, tables)?
                    .map_err(|code| io::Error::new(io::ErrorKind::InvalidData,
                        format!("invalid native realm save (code {code:#x})")))?;
                let ticket = JoinTicket::for_character(0, game_id, name, hero.saved_class_and_level().0)?
                    .with_hardcore(hardcore);
                Ok((ticket, Self::Native(Box::new(NativeSeat::new(hero, difficulty, tables)))))
            }
        }
    }

    pub(crate) fn saved_class_and_level(&self) -> (u8, u8) {
        match self {
            Self::Classic(c) => c.saved_class_and_level(),
            Self::Native(n) => n.hero.saved_class_and_level(),
        }
    }

    pub(crate) fn game_flags(&self) -> s2c::GameFlags {
        match self {
            Self::Classic(c) => c.game_flags(),
            Self::Native(n) => n.hero.game_flags(),
        }
    }

    // Only the classic standalone admission probe runs without a live world.
    pub(crate) fn load(&mut self) -> io::Result<ApplicationLoad> {
        match self {
            Self::Classic(c) => c.load(),
            Self::Native(_) => Err(io::Error::other("native realm requires live admission")),
        }
    }

    pub(crate) fn advance(&mut self, frame: u32, commands: &[ClientMessage]) -> io::Result<Vec<ServerMessage>> {
        match self {
            Self::Classic(c) => c.advance(frame, commands),
            Self::Native(_) => Err(io::Error::other("native realm requires live play")),
        }
    }

    pub(crate) fn set_live_save(&mut self, snapshot: LiveSave) {
        match self {
            Self::Classic(c) => c.set_live_save(snapshot),
            Self::Native(n) => n.latest = Some(Arc::new(snapshot)),
        }
    }

    pub(crate) fn realm_save_image(&self) -> Option<RealmSaveImage> {
        match self {
            Self::Classic(c) => c.realm_save_image().map(RealmSaveImage::Classic),
            Self::Native(n) => n.image(n.latest.clone()?),
        }
    }

    pub(crate) fn take_realm_save_image(&mut self) -> Option<RealmSaveImage> {
        match self {
            Self::Classic(c) => c.take_realm_save_image().map(RealmSaveImage::Classic),
            Self::Native(n) => {
                let snapshot = n.latest.take()?;
                n.image(snapshot)
            }
        }
    }
}

impl NativeSeat {
    fn image(&self, snapshot: Arc<LiveSave>) -> Option<RealmSaveImage> {
        Some(RealmSaveImage::Native {
            source: self.hero.shared_save(),
            original: self.original.clone()?,
            snapshot,
            difficulty: self.difficulty,
            tables: self.tables.clone(),
            stash: self.stash.as_ref().map(|s| s.image()),
        })
    }
}

pub(crate) enum RealmSaveImage {
    Classic(ClassicImage),
    Native {
        source: Arc<D2rSave>,
        original: Arc<LiveSave>,
        snapshot: Arc<LiveSave>,
        difficulty: u8,
        tables: Arc<NativeTables>,
        stash: Option<crate::shared_stash::StashImage>,
    },
}

impl RealmSaveImage {
    pub(crate) fn seal_with_checksum(
        &self,
        baseline: &[u8],
        cached_checksum: u32,
        at: SystemTime,
    ) -> io::Result<Option<(Vec<u8>, u32)>> {
        match self {
            Self::Classic(image) => image.seal_with_checksum(baseline, cached_checksum, at),
            Self::Native { source, original, snapshot, difficulty, tables, .. } => {
                // Native snapshots preserve the source timestamps. Compare the entire
                // encoded record without applying classic header normalization.
                let bytes = super::encode_native(source, original, snapshot, *difficulty, tables)?;
                Ok((bytes != baseline).then_some((bytes, 0)))
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn loaded_checksum(bytes: &[u8]) -> u32 {
        ClassicImage::loaded_checksum(bytes)
    }

    #[cfg(test)]
    pub(crate) fn from_fixture_records(records: [u8; 64]) -> Self {
        Self::Classic(ClassicImage::from_fixture_records(records))
    }
}
