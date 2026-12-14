use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};

use crate::{
    multi_peer::{MultiPeerApplication, Peer, PeerIdentity, PeerInput, PeerReply},
    session::{Application, ApplicationLoad},
};
use d2_gs::d2gs_messages::{ClientMessage, ServerMessage, s2c};
use same_file::Handle;
use tempfile::NamedTempFile;

pub struct Counter {
    path: PathBuf,
    _lock: File,
    count: u64,
    checkpoint_count: u64,
}

impl Counter {
    pub fn open(path: PathBuf) -> io::Result<Self> {
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path(&path))?;
        lock.try_lock().map_err(io::Error::from)?;
        Ok(Self {
            path,
            _lock: lock,
            count: 0,
            checkpoint_count: 0,
        })
    }
}

impl Application for Counter {
    fn game_flags(&self) -> s2c::GameFlags {
        s2c::GameFlags {
            expansion: 1,
            ..Default::default()
        }
    }

    fn load(&mut self) -> io::Result<ApplicationLoad> {
        self.count = match fs::read_to_string(&self.path) {
            Ok(saved) => saved
                .strip_prefix("d2r-counter-v1\n")
                .and_then(|count| count.strip_suffix('\n'))
                .and_then(|count| count.parse().ok())
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "invalid counter save")
                })?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => 0,
            Err(error) => return Err(error),
        };
        self.checkpoint_count = self.count;
        Ok(ApplicationLoad::Ready(vec![
            ServerMessage::LoadComplete(s2c::LoadComplete {}),
            reply(self.count, 0),
        ]))
    }

    fn advance(
        &mut self,
        frame: u32,
        commands: &[ClientMessage],
    ) -> io::Result<Vec<ServerMessage>> {
        let (count, replies) = evaluate_commands(self.count, frame, commands)?;
        self.count = count;
        Ok(replies)
    }

    fn save_periodic(&mut self) -> io::Result<()> {
        if self.count == self.checkpoint_count {
            return Ok(());
        }
        self.save()
    }

    fn save(&mut self) -> io::Result<()> {
        let mut staging = NamedTempFile::new_in(save_directory(&self.path))?;
        writeln!(staging, "d2r-counter-v1\n{}", self.count)?;
        staging.as_file().sync_all()?;
        staging.persist(&self.path).map_err(|error| error.error)?;
        self.checkpoint_count = self.count;
        Ok(())
    }
}

pub const PRIMARY_COUNTER: PeerIdentity = PeerIdentity(1);
pub const SECONDARY_COUNTER: PeerIdentity = PeerIdentity(2);

pub struct PairedCounter {
    counters: [Counter; 2],
}

impl PairedCounter {
    pub fn open(primary: PathBuf, secondary: PathBuf) -> io::Result<Self> {
        let locations = [
            SaveLocation::resolve(&primary)?,
            SaveLocation::resolve(&secondary)?,
            SaveLocation::resolve(&lock_path(&primary))?,
            SaveLocation::resolve(&lock_path(&secondary))?,
        ];
        for (index, location) in locations.iter().enumerate() {
            if locations[..index]
                .iter()
                .any(|other| location.aliases(other))
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "paired counter save and lock paths must be distinct",
                ));
            }
        }
        drop(locations);
        Ok(Self {
            counters: [Counter::open(primary)?, Counter::open(secondary)?],
        })
    }

    fn counter(&mut self, identity: PeerIdentity) -> io::Result<&mut Counter> {
        Ok(&mut self.counters[counter_index(identity)?])
    }
}

fn counter_index(identity: PeerIdentity) -> io::Result<usize> {
    match identity {
        PRIMARY_COUNTER => Ok(0),
        SECONDARY_COUNTER => Ok(1),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unknown paired counter identity",
        )),
    }
}

impl MultiPeerApplication for PairedCounter {
    fn game_flags(&self, _peer: Peer) -> s2c::GameFlags {
        self.counters[0].game_flags()
    }

    fn load(&mut self, peer: Peer) -> io::Result<ApplicationLoad> {
        self.counter(peer.identity)?.load()
    }

    fn advance(&mut self, frame: u32, inputs: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
        let mut replies = Vec::new();
        let mut counts = self.counters.each_ref().map(|counter| counter.count);
        for group in inputs.chunk_by(|left, right| left.peer == right.peer) {
            let peer = group[0].peer;
            let count = &mut counts[counter_index(peer.identity)?];
            let commands = group.iter().map(|input| &input.message);
            let (updated, messages) = evaluate_commands(*count, frame, commands)?;
            *count = updated;
            replies.extend(messages.into_iter().map(|message| PeerReply {
                to: peer.connection,
                message,
            }));
        }
        for (counter, count) in self.counters.iter_mut().zip(counts) {
            counter.count = count;
        }
        Ok(replies)
    }

    fn save_periodic(&mut self, _frame: u32, peers: &[Peer]) -> io::Result<()> {
        for peer in peers {
            self.counter(peer.identity)?.save_periodic()?;
        }
        Ok(())
    }

    fn save(&mut self, peer: Peer) -> io::Result<()> {
        self.counter(peer.identity)?.save()
    }
}

fn save_directory(path: &Path) -> &Path {
    path.parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

fn lock_path(path: &Path) -> PathBuf {
    path.with_added_extension("lock")
}

struct SaveLocation {
    path: PathBuf,
    file: Option<Handle>,
}

impl SaveLocation {
    fn resolve(path: &Path) -> io::Result<Self> {
        match fs::canonicalize(path) {
            Ok(path) => Ok(Self {
                file: Some(Handle::from_path(&path)?),
                path,
            }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                match fs::symlink_metadata(path) {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                    Ok(_) => {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            format!("cannot resolve paired counter path {}", path.display()),
                        ));
                    }
                }
                let name = path.file_name().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "expected a counter file name")
                })?;
                Ok(Self {
                    path: fs::canonicalize(save_directory(path))?.join(name),
                    file: None,
                })
            }
            Err(error) => Err(error),
        }
    }

    fn aliases(&self, other: &Self) -> bool {
        if self.path == other.path {
            return true;
        }
        if let (Some(left), Some(right)) = (&self.file, &other.file) {
            return left == right;
        }
        #[cfg(windows)]
        if self.file.is_none()
            && other.file.is_none()
            && let (Some(left), Some(right)) = (self.path.to_str(), other.path.to_str())
        {
            return left.trim_end_matches([' ', '.']).to_uppercase()
                == right.trim_end_matches([' ', '.']).to_uppercase();
        }
        false
    }
}

fn evaluate_commands<'a>(
    mut count: u64,
    frame: u32,
    commands: impl IntoIterator<Item = &'a ClientMessage>,
) -> io::Result<(u64, Vec<ServerMessage>)> {
    let mut replies = Vec::new();
    for command in commands {
        if let ClientMessage::Chat(chat) = command {
            match chat.message.as_slice() {
                b"increment" => {
                    count = count.checked_add(1).ok_or_else(|| {
                        io::Error::new(io::ErrorKind::InvalidData, "counter overflow")
                    })?;
                    replies.push(reply(count, frame));
                }
                b"status" => replies.push(reply(count, frame)),
                _ => {}
            }
        }
    }
    Ok((count, replies))
}

fn reply(count: u64, frame: u32) -> ServerMessage {
    ServerMessage::Chat(s2c::Chat {
        name: b"Counter".to_vec(),
        message: format!("count={count} frame={frame}").into_bytes(),
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use std::{
        fs::FileTimes,
        time::{Duration, UNIX_EPOCH},
    };

    use crate::multi_peer::ConnectionId;
    use d2_gs::d2gs_messages::c2s;

    use super::*;

    #[test]
    fn paired_counters_reject_save_and_lock_aliases_before_opening() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("counter.save");
        let nested = directory.path().join("nested");
        fs::create_dir(&nested).unwrap();
        for alias in [nested.join("..").join("counter.save"), lock_path(&path)] {
            let error = PairedCounter::open(path.clone(), alias)
                .err()
                .expect("alias admitted");
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
            assert!(!lock_path(&path).exists());
        }
        #[cfg(windows)]
        {
            let upper = directory.path().join("COUNTER.SAVE");
            let error = PairedCounter::open(path.clone(), upper)
                .err()
                .expect("case alias admitted");
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
            assert!(!lock_path(&path).exists());
        }
    }

    #[test]
    fn paired_counters_reject_hard_links_to_the_same_save() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("counter.save");
        fs::write(&path, "d2r-counter-v1\n7\n").unwrap();
        let hard = directory.path().join("hard.save");
        fs::hard_link(&path, &hard).unwrap();
        let error = PairedCounter::open(path.clone(), hard)
            .err()
            .expect("hard link admitted");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(!lock_path(&path).exists());
    }

    #[cfg(unix)]
    #[test]
    fn paired_counters_reject_a_symlink_to_the_other_save() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("counter.save");
        fs::write(&path, "d2r-counter-v1\n7\n").unwrap();
        let symbolic = directory.path().join("symbolic.save");
        std::os::unix::fs::symlink(&path, &symbolic).unwrap();
        let error = PairedCounter::open(path.clone(), symbolic)
            .err()
            .expect("symlink admitted");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(!lock_path(&path).exists());
    }

    #[test]
    fn overflow_in_one_peer_keeps_both_counter_states_and_saves_unchanged() {
        let directory = tempfile::tempdir().unwrap();
        let primary_file = directory.path().join("primary.save");
        let secondary_file = directory.path().join("secondary.save");
        let original_primary = "d2r-counter-v1\n7\n";
        let original_secondary = format!("d2r-counter-v1\n{}\n", u64::MAX);
        fs::write(&primary_file, original_primary).unwrap();
        fs::write(&secondary_file, &original_secondary).unwrap();
        let mut app = PairedCounter::open(primary_file.clone(), secondary_file.clone()).unwrap();
        let pair = [
            Peer {
                identity: PRIMARY_COUNTER,
                connection: ConnectionId(11),
            },
            Peer {
                identity: SECONDARY_COUNTER,
                connection: ConnectionId(12),
            },
        ];
        for peer in pair {
            app.load(peer).unwrap();
        }
        let inputs = pair.map(|peer| {
            PeerInput::sent(
                peer,
                ClientMessage::Chat(c2s::Chat {
                    message: b"increment".to_vec(),
                    ..Default::default()
                }),
                true,
            )
        });
        let error = app.advance(19, &inputs).err().expect("overflow accepted");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(error.to_string(), "counter overflow");
        assert_eq!(
            app.counters.each_ref().map(|counter| counter.count),
            [7, u64::MAX]
        );
        app.save_periodic(8_192, &pair).unwrap();
        for peer in pair {
            app.save(peer).unwrap();
        }
        assert_eq!(fs::read_to_string(primary_file).unwrap(), original_primary);
        assert_eq!(
            fs::read_to_string(secondary_file).unwrap(),
            original_secondary
        );
    }

    #[test]
    fn checkpoint_preserves_unchanged_counter_and_persists_changed_count() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("counter.save");
        fs::write(&path, "d2r-counter-v1\n7\n").unwrap();
        let mut counter = Counter::open(path.clone()).unwrap();
        counter.load().unwrap();

        let previous_write = mark_old_write(&path);
        counter.save_periodic().unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().modified().unwrap(),
            previous_write
        );

        increment(&mut counter);
        counter.save_periodic().unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "d2r-counter-v1\n8\n");
        let checkpoint_write = mark_old_write(&path);
        counter.save_periodic().unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().modified().unwrap(),
            checkpoint_write
        );
    }

    #[test]
    fn failed_checkpoint_keeps_counter_dirty() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("counter.save");
        let mut counter = Counter::open(path.clone()).unwrap();
        counter.load().unwrap();
        counter.save_periodic().unwrap();
        assert!(!path.exists());

        increment(&mut counter);
        fs::create_dir(&path).unwrap();
        assert!(counter.save_periodic().is_err());
        fs::remove_dir(&path).unwrap();
        counter.save_periodic().unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "d2r-counter-v1\n1\n");
    }

    fn mark_old_write(path: &Path) -> std::time::SystemTime {
        let file = OpenOptions::new().write(true).open(path).unwrap();
        let times = FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(1_000_000_000));
        file.set_times(times).unwrap();
        file.metadata().unwrap().modified().unwrap()
    }

    fn increment(counter: &mut Counter) {
        counter
            .advance(
                1,
                &[ClientMessage::Chat(c2s::Chat {
                    message: b"increment".to_vec(),
                    ..Default::default()
                })],
            )
            .unwrap();
    }
}
