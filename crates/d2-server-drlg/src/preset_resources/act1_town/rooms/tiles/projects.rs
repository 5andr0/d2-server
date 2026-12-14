use std::{collections::HashMap, io};

use crate::data_source::DataSource;

use crate::{
    dt1_record::Dt1CollisionRecord,
    preset_resources::{MemberDeclaration, ResourceMember, invalid_data, read_dt1_records},
    seed::Seed,
};

use super::{TownRooms, unsupported};

const MAX_PROJECT_SLOTS: usize = 32;
const MAX_CANDIDATES: usize = 40;
const ANIMATED: u16 = 0x0100;
const FALLBACK_KEY: TileKey = TileKey(10, 0, 0);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct TileDescriptor {
    pub(crate) project_slot: usize,
    pub(crate) record_index: usize,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct TileKey(i32, i32, i32);

#[derive(Debug)]
struct Project {
    member: ResourceMember,
    records: Vec<Dt1CollisionRecord>,
}

#[derive(Debug)]
pub struct RoomTileProjects {
    projects: Vec<Project>,
    slots: Vec<usize>,
    candidates: HashMap<TileKey, Vec<TileDescriptor>>,
}

impl RoomTileProjects {
    pub(crate) fn load(town: &TownRooms, archives: &mut DataSource) -> io::Result<Self> {
        let declarations = &town.town.dt1;
        if declarations.len() > MAX_PROJECT_SLOTS {
            return Err(invalid_data("Act I room exceeds the native DT1 slot count"));
        }

        let mut projects: Vec<Project> = Vec::new();
        let mut slots = Vec::new();
        let mut candidates: HashMap<_, Vec<_>> = HashMap::new();
        for (project_slot, declaration) in declarations.iter().enumerate() {
            let project_index = match projects
                .iter()
                .position(|project| project.member.name.eq_ignore_ascii_case(&declaration.name))
            {
                Some(index) => index,
                None => {
                    let (member, records) = read_dt1_records(archives, declaration.clone())?;
                    projects.push(Project { member, records });
                    projects.len() - 1
                }
            };
            // Repeated declarations occupy separate slots but share one resource.
            slots.push(project_index);
            for record in projects[project_index].records.iter().rev() {
                let key = TileKey(record.orientation, record.main, record.sub);
                let choices = candidates.entry(key).or_default();
                if choices.len() < MAX_CANDIDATES {
                    choices.push(TileDescriptor {
                        project_slot,
                        record_index: record.index,
                    });
                }
            }
        }

        Ok(Self {
            projects,
            slots,
            candidates,
        })
    }

    /// Return the shared archive resource. TownMap.dt1 retains each slot's declaration.
    pub(crate) fn member_for_slot(&self, slot: usize) -> Option<&ResourceMember> {
        self.slots
            .get(slot)
            .map(|&index| &self.projects[index].member)
    }

    pub(super) fn matches(&self, declarations: &[MemberDeclaration]) -> bool {
        self.slots.len() == declarations.len()
            && declarations.iter().enumerate().all(|(slot, declaration)| {
                self.member_for_slot(slot)
                    .is_some_and(|member| member.name.eq_ignore_ascii_case(&declaration.name))
            })
    }

    pub(super) fn record(&self, descriptor: TileDescriptor) -> &Dt1CollisionRecord {
        &self.projects[self.slots[descriptor.project_slot]].records[descriptor.record_index]
    }

    pub(super) fn same_record(&self, a: TileDescriptor, b: TileDescriptor) -> bool {
        self.slots[a.project_slot] == self.slots[b.project_slot] && a.record_index == b.record_index
    }

    pub(super) fn pick(
        &self,
        orientation: i32,
        grid_flags: u32,
        seed: &mut Seed,
    ) -> io::Result<(TileDescriptor, &Dt1CollisionRecord)> {
        let main = ((grid_flags >> 20) & 0x3f) as i32;
        let sub = i32::from((grid_flags >> 8) as u8);
        let key = TileKey(orientation, main, sub);
        let Some(choices) = self.candidates.get(&key) else {
            let &fallback = self
                .candidates
                .get(&FALLBACK_KEY)
                .and_then(|records| records.first())
                .ok_or_else(|| {
                    invalid_data(format!(
                        "Act I DT1 lookup {key:?} has no match or (10,0,0) fallback"
                    ))
                })?;
            let record = self.record(fallback);
            validate_static(record)?;
            // Use the first fallback tile without a rarity draw.
            return Ok((fallback, record));
        };

        let mut total = 0_i32;
        for &choice in choices {
            let record = self.record(choice);
            validate_static(record)?;
            total = total
                .checked_add(record.rarity)
                .filter(|_| record.rarity >= 0)
                .ok_or_else(|| invalid_data(format!("invalid Act I DT1 rarity sum for {key:?}")))?;
        }

        let mut rank = seed.draw_below(total) as i32;
        let selected = if total == 0 {
            choices[0]
        } else {
            *choices
                .iter()
                .find(|&&choice| {
                    rank -= self.record(choice).rarity;
                    rank < 0
                })
                .expect("positive summed rarity covers every selected rank")
        };
        Ok((selected, self.record(selected)))
    }
}

fn validate_static(record: &Dt1CollisionRecord) -> io::Result<()> {
    if record.flags & ANIMATED != 0 {
        return Err(unsupported("animated Act I DT1 selection"));
    }
    Ok(())
}
