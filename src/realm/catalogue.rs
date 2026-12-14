use std::{
    collections::BTreeMap,
    io,
    ops::RangeInclusive,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use crate::session::RealmCatalogue;
use d2_gs::d2gs_messages::s2c;

use super::{MAX_GAME_SLOTS, invalid_input};

#[derive(Clone, Copy)]
struct PublicGame {
    game_id: u16,
    name: [u8; 48],
    client_count: u16,
}

pub(super) struct Catalogue {
    selected: BTreeMap<u16, String>,
    rows: Mutex<[Option<PublicGame>; MAX_GAME_SLOTS]>,
}

impl Catalogue {
    pub(super) fn new(
        selected: BTreeMap<u16, String>,
        game_ids: RangeInclusive<u16>,
    ) -> io::Result<Option<Arc<Self>>> {
        if selected.is_empty() {
            return Ok(None);
        }
        for (&game_id, name) in &selected {
            if !game_ids.contains(&game_id) {
                return Err(invalid_input(
                    "public D2GS game ID must be in the configured game range",
                ));
            }
            if !(1..=15).contains(&name.len())
                || !name.bytes().all(|byte| (0x20..=0x7e).contains(&byte))
            {
                return Err(invalid_input(
                    "public D2GS game name must contain 1 to 15 printable ASCII bytes",
                ));
            }
        }
        Ok(Some(Arc::new(Self {
            selected,
            rows: Mutex::new([None; MAX_GAME_SLOTS]),
        })))
    }

    pub(super) fn reader(catalogue: &Arc<Self>) -> Arc<RealmCatalogue> {
        let catalogue = Arc::clone(catalogue);
        Arc::new(move || catalogue.snapshot())
    }

    pub(super) fn publish(&self, slot: usize, game_id: u16, name: &str, passwordless: bool) {
        let row = (passwordless
            && self
                .selected
                .get(&game_id)
                .is_some_and(|selected| selected == name))
        .then(|| {
            let mut field = [0; 48];
            field[..name.len()].copy_from_slice(name.as_bytes());
            PublicGame {
                game_id,
                name: field,
                client_count: 0,
            }
        });
        self.rows()[slot] = row;
    }

    /// Publish an eligible game in the first free row; without one it stays unlisted.
    pub(super) fn publish_free(&self, game_id: u16, name: &str, passwordless: bool) {
        let free = self.rows().iter().position(Option::is_none);
        if let Some(slot) = free {
            self.publish(slot, game_id, name, passwordless);
        }
    }

    pub(super) fn set_attached_count(&self, game_id: u16, count: usize) {
        if count == 0 {
            self.withdraw(game_id);
        } else if let Some(row) = self
            .rows()
            .iter_mut()
            .flatten()
            .find(|row| row.game_id == game_id)
        {
            row.client_count = count as u16;
        }
    }

    pub(super) fn withdraw(&self, game_id: u16) {
        if let Some(row) = self
            .rows()
            .iter_mut()
            .find(|row| row.as_ref().is_some_and(|game| game.game_id == game_id))
        {
            *row = None;
        }
    }

    pub(super) fn clear(&self) {
        self.rows().fill(None);
    }

    fn snapshot(&self) -> [Option<s2c::GameListEntry>; MAX_GAME_SLOTS] {
        let mut rows = *self.rows();
        rows.sort_unstable_by_key(|row| row.map_or(u16::MAX, |game| game.game_id));
        rows.map(|row| {
            row.map(|game| s2c::GameListEntry {
                game_name: game.name.to_vec(),
                client_count: game.client_count,
                game_id: game.game_id,
            })
        })
    }

    fn rows(&self) -> MutexGuard<'_, [Option<PublicGame>; MAX_GAME_SLOTS]> {
        self.rows.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_public_selection_counts_and_withdraws_only_the_owned_generation() {
        let catalogue = Catalogue::new(
            BTreeMap::from([
                (10, String::from("Alpha")),
                (11, String::from("Beta")),
                (12, String::from("Replacement")),
            ]),
            10..=13,
        )
        .unwrap()
        .unwrap();
        let reader = Catalogue::reader(&catalogue);
        let rows = || reader().map(|row| row.map(|game| (game.game_id, game.client_count)));

        catalogue.publish(0, 13, "Alpha", true);
        catalogue.publish(1, 11, "beta", true);
        assert_eq!(rows(), [None, None]);
        catalogue.publish(1, 11, "Beta", false);
        assert_eq!(rows(), [None, None]);

        catalogue.publish(0, 11, "Beta", true);
        catalogue.publish(1, 10, "Alpha", true);
        assert_eq!(rows(), [Some((10, 0)), Some((11, 0))]);
        catalogue.set_attached_count(11, 2);
        catalogue.set_attached_count(10, 1);
        assert_eq!(rows(), [Some((10, 1)), Some((11, 2))]);

        catalogue.set_attached_count(11, 0);
        catalogue.publish(0, 12, "Replacement", true);
        catalogue.set_attached_count(11, 1);
        catalogue.withdraw(11);
        assert_eq!(rows(), [Some((10, 1)), Some((12, 0))]);
        catalogue.clear();
        catalogue.set_attached_count(12, 1);
        assert_eq!(rows(), [None, None]);
    }
}
