//! Keep the parsed character and the first authoritative snapshot together
//! for both open and realm games. Unchanged fields retain their saved form.

mod realm;
pub(super) use realm::RealmSaveImage;

use std::{io, num::NonZeroU32, sync::Arc};

use crate::{
    character::{
        CharacterAdmission, PreparedCharacterTables,
        live_world::{LivePlayer, LiveSave},
        native_items,
        native_load::{NativeAdmission, NativeTables},
        native_write,
    },
    save_transfer::UploadGameSpec,
    session::{Application, ApplicationLoad},
};
use d2_gs::{d2gs_messages::ClientMessage, open_game::D2R_UPLOAD_LIMIT, system_error::code};

pub(super) enum Tables {
    Classic(PreparedCharacterTables),
    Native {
        rotw: Arc<NativeTables>,
        base: Arc<NativeTables>,
    },
}

impl Tables {
    #[cfg(test)]
    pub(super) fn classic(&self) -> &PreparedCharacterTables {
        match self {
            Self::Classic(tables) => tables,
            Self::Native { .. } => panic!("expected classic admission tables"),
        }
    }

    pub(super) fn admit(
        &self,
        data: &[u8],
        spec: &UploadGameSpec<'_>,
        class: u8,
        edition: u8,
    ) -> io::Result<Result<Admission, u32>> {
        match self {
            Self::Classic(tables) => Ok(CharacterAdmission::from_network_save(data, spec, tables)?
                .map(|hero| Admission::Classic(Box::new(hero)))),
            Self::Native { rotw, base } => {
                let tables = if edition == d2_save::d2r::game_version::WARLOCK { rotw } else { base };
                let hero = NativeAdmission::from_network_save(data, spec, edition, tables)?;
                Ok(hero.and_then(|hero| {
                    if hero.saved_class_and_level().0 != class {
                        return Err(code::BAD_CHARACTER);
                    }
                    Ok(Admission::Native(Box::new(NativeSeat::new(hero, spec.difficulty, tables))))
                }))
            }
        }
    }
}

pub(super) struct NativeSeat {
    hero: NativeAdmission,
    original: Option<Arc<LiveSave>>,
    latest: Option<Arc<LiveSave>>,
    difficulty: u8,
    tables: Arc<NativeTables>,
    pub(crate) stash: Option<crate::shared_stash::SharedStash>,
}

impl NativeSeat {
    fn new(hero: NativeAdmission, difficulty: u8, tables: &Arc<NativeTables>) -> Self {
        Self { hero, original: None, latest: None, difficulty, tables: tables.clone(), stash: None }
    }

    fn encode(&self, snapshot: &LiveSave) -> io::Result<Vec<u8>> {
        let original = self.original.as_deref().ok_or_else(||
            io::Error::other("native character is not admitted"))?;
        encode_native(self.hero.save(), original, snapshot, self.difficulty, &self.tables)
    }
}

fn encode_native(
    save: &d2_save::d2r::D2rSave,
    original: &LiveSave,
    snapshot: &LiveSave,
    difficulty: u8,
    tables: &NativeTables,
) -> io::Result<Vec<u8>> {
    let data = native_write::write_native(save, original, snapshot, difficulty, tables.save_tables())?;
    if data.is_empty() || data.len() >= D2R_UPLOAD_LIMIT as usize {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid native save length"));
    }
    Ok(data)
}

pub(super) enum Admission {
    Classic(Box<CharacterAdmission>),
    Native(Box<NativeSeat>),
}

impl Admission {
    pub(crate) fn stash(&self) -> Option<&crate::shared_stash::SharedStash> {
        match self {
            Self::Native(n) => n.stash.as_ref(),
            Self::Classic(_) => None,
        }
    }

    pub(crate) fn stash_mut(&mut self) -> io::Result<&mut crate::shared_stash::SharedStash> {
        if let Self::Native(n) = self && let Some(s) = &mut n.stash {
            return Ok(s);
        }
        Err(io::Error::other("missing shared stash"))
    }

    pub(crate) fn attach_stash(&mut self, bytes: Vec<u8>, revision: Option<u64>) -> io::Result<()> {
        let Self::Native(n) = self else { return Err(io::Error::other("not a native character")) };
        let stash = crate::shared_stash::SharedStash::load(&n.tables, bytes, revision)?;
        n.hero.enable_shared_stash(&n.tables)?;
        n.stash = Some(stash);
        Ok(())
    }

    pub(crate) fn apply_stash(&mut self, world: &mut crate::character::live_world::LiveWorld,
        peer: crate::multi_peer::Peer, request: d2_gs::stash::Request) -> io::Result<bool> {
        let Self::Native(n) = self else { return Err(io::Error::other("not a native character")) };
        let stash = n.stash.as_mut().ok_or_else(|| io::Error::other("missing shared stash"))?;
        stash.apply(world, &n.tables, peer, request)
    }

    pub(super) fn saved_act(&self) -> u8 {
        match self {
            Self::Classic(c) => c.saved_act(),
            Self::Native(n) => n.hero.saved_act(),
        }
    }

    pub(super) fn load_will_be_refused(&self) -> bool {
        match self {
            Self::Classic(c) => c.load_will_be_refused(),
            Self::Native(n) => n.hero.load_will_be_refused(),
        }
    }

    pub(super) fn load_for_peer(&mut self, unit: NonZeroU32) -> io::Result<ApplicationLoad> {
        match self {
            Self::Classic(c) => c.load_for_peer(unit),
            Self::Native(n) => n.hero.load_for_peer(unit),
        }
    }

    pub(super) fn live_player(&self, unit: NonZeroU32) -> io::Result<LivePlayer> {
        match self {
            Self::Classic(c) => c.live_player(unit),
            Self::Native(n) => n.hero.live_player(unit),
        }
    }

    pub(super) fn load_priming_at(&self) -> Option<usize> {
        match self {
            Self::Classic(c) => c.load_priming_at(),
            Self::Native(n) => n.hero.load_priming_at(),
        }
    }

    pub(super) fn queue_active_pongs(&self) -> bool {
        match self {
            Self::Classic(c) => c.queue_active_pongs(),
            Self::Native(_) => true,
        }
    }

    pub(super) fn apply_command(&mut self, command: &ClientMessage) {
        // Only classic saves maintain a second hotkey image in CharacterAdmission.
        // Native bindings come from the same world snapshot as the inventory.
        if let Self::Classic(c) = self {
            c.apply_command(command);
        }
    }

    pub(super) fn establish_baseline(&mut self, original: LiveSave) -> io::Result<()> {
        if let Self::Native(n) = self {
            native_items::validate(&original)?;
            n.original = Some(Arc::new(original));
        }
        Ok(())
    }

    pub(super) fn network_save(&mut self, snapshot: Option<LiveSave>) -> io::Result<Option<Vec<u8>>> {
        match self {
            Self::Classic(c) => {
                if let Some(snapshot) = snapshot {
                    c.set_live_save(snapshot);
                }
                c.network_save()
            }
            Self::Native(n) => {
                let live = snapshot.as_ref().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "missing native live snapshot")
                })?;
                n.encode(live).map(Some)
            }
        }
    }
}
