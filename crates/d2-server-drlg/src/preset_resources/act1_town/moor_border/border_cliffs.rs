//! One transactional step of the installed type-0 secondary border pass.

use std::io;

use super::{
    PrimaryBorder,
    secondary_border::{BorderTemplate, shuffled_origins},
    unsupported,
};
use crate::{
    ds1_header::{Ds1Grid, Ds1Plane, Ds1SubstitutionGroup},
    preset_resources::{DataSource, invalid_data},
    seed::Seed,
};

const BASE_PRESET: i32 = 4;
const PREVIOUS_BORDER_SENTINEL: i32 = 62;

#[derive(Debug)]
pub(crate) struct BorderCliffsProgress {
    template: Ds1Grid<'static>,
    groups: Vec<Ds1SubstitutionGroup>,
    /// Origin X/Y, wall mismatch reason (1), template-local X/Y, required and observed Def.
    rejections: Vec<Vec<[u32; 7]>>,
}

impl BorderCliffsProgress {
    pub(crate) fn next_group(&self) -> usize {
        self.rejections.len()
    }
    pub(super) fn is_complete(&self) -> bool {
        self.next_group() == self.groups.len()
    }
    pub(crate) fn group(&self) -> &Ds1SubstitutionGroup {
        &self.groups[self.next_group() - 1]
    }
    pub(crate) fn template(&self) -> &Ds1Grid<'static> {
        &self.template
    }
    pub(crate) fn rejections(&self) -> &[[u32; 7]] {
        self.rejections
            .last()
            .expect("at least one committed group")
    }
    pub(crate) fn rejections_for(&self, index: usize) -> Option<&[[u32; 7]]> {
        self.rejections.get(index).map(Vec::as_slice)
    }
}

impl PrimaryBorder {
    pub(crate) fn border_cliffs_progress(&self) -> Option<&BorderCliffsProgress> {
        self.border_cliffs.as_ref()
    }

    /// Reinspection returns the committed result. All fallible work precedes the
    /// joint publication of the resource, group cursor and continuing level seed.
    pub(crate) fn first_border_cliffs_group(
        &mut self,
        archives: &mut DataSource,
    ) -> io::Result<&BorderCliffsProgress> {
        if self.border_cliffs.is_none() {
            let (template, groups) = load_template(archives)?;
            let (rejections, seed) = self.group_rejections(&template, groups[0])?;
            self.level_seed = seed;
            self.border_cliffs = Some(BorderCliffsProgress {
                template,
                groups,
                rejections: vec![rejections],
            });
        }
        Ok(self.border_cliffs.as_ref().expect("group zero committed"))
    }

    /// Advance the retained template and level stream by one group. Candidate
    /// order and both seed words become visible together after its last rejection.
    pub(crate) fn advance_border_cliffs_group(&mut self) -> io::Result<&BorderCliffsProgress> {
        let progress = self
            .border_cliffs
            .as_ref()
            .ok_or_else(|| unsupported("BorderCliffs group zero has not been committed"))?;
        let cursor = progress.next_group();
        if let Some(&group) = progress.groups.get(cursor) {
            qualify_group(cursor, group)?;
            let (attempts, seed) = self.group_rejections(&progress.template, group)?;
            self.border_cliffs
                .as_mut()
                .expect("group zero committed")
                .rejections
                .push(attempts);
            self.level_seed = seed;
        }
        Ok(self.border_cliffs.as_ref().expect("group zero committed"))
    }

    fn group_rejections(
        &self,
        template: &Ds1Grid<'_>,
        group: Ds1SubstitutionGroup,
    ) -> io::Result<(Vec<[u32; 7]>, Seed)> {
        let [cols, rows] = self.dimensions;
        let [width, height] = group.size;
        // The qualified group fits the 12 by 7 level. Type 0 uses GridSize 1.
        let origins_x = cols
            .checked_sub(width)
            .ok_or_else(|| unsupported("BorderCliffs group too wide"))?
            + 1;
        let origins_y = rows
            .checked_sub(height)
            .ok_or_else(|| unsupported("BorderCliffs group too tall"))?
            + 1;
        let mut seed = self.level_seed.clone();
        let origins = shuffled_origins(origins_x, origins_y, &mut seed);

        // This layout rejects every origin at local (0, 0). Read both planes at full DS1 stride. A
        // match, sentinel or floor-only cell would require further validation.
        let [x, y] = group.origin;
        let floor = template
            .cell(Ds1Plane::Floor(0), x, y)
            .map_err(invalid_data)?;
        let wall = template
            .cell(Ds1Plane::Wall(0), x, y)
            .map_err(invalid_data)?;
        if wall & 1 == 0 {
            return Err(if floor & 2 != 0 {
                unsupported("BorderCliffs needs the floor preset test")
            } else {
                unsupported("BorderCliffs needs another template cell")
            });
        }
        let local = ((wall >> 8) & 255) as i32 - 1;
        if local == PREVIOUS_BORDER_SENTINEL {
            return Err(unsupported(
                "BorderCliffs sentinel needs the free-preset test",
            ));
        }
        let required = (BASE_PRESET + local) as u32;
        let mut rejections = Vec::with_capacity(origins.len());
        for [ox, oy] in origins {
            let observed = self.preset[self.index(ox, oy)];
            if required == observed {
                return Err(unsupported(
                    "BorderCliffs matching wall needs the free-preset test",
                ));
            }
            rejections.push([ox, oy, 1, 0, 0, required, observed]);
        }
        Ok((rejections, seed))
    }
}

fn load_template(
    archives: &mut DataSource,
) -> io::Result<(Ds1Grid<'static>, Vec<Ds1SubstitutionGroup>)> {
    let (grid, groups) = BorderTemplate::Cliffs.load(archives)?;
    if groups.len() != GROUP_LAYOUT.len() {
        return Err(unsupported("unqualified BorderCliffs first group"));
    }
    qualify_group(0, groups[0])?;
    Ok((grid, groups))
}

// Installed v17 records in disk order (origin Y, square extent, variants).
// Qualify an individual record when its turn arrives, including on resumed passes.
const GROUP_LAYOUT: [(usize, usize, usize); 15] = [
    (60, 5, 5),
    (45, 5, 5),
    (30, 5, 7),
    (15, 5, 5),
    (0, 5, 5),
    (66, 4, 3),
    (51, 4, 3),
    (36, 4, 3),
    (21, 4, 3),
    (6, 4, 3),
    (71, 3, 1),
    (56, 3, 1),
    (41, 3, 1),
    (26, 3, 1),
    (11, 3, 1),
];

fn qualify_group(index: usize, group: Ds1SubstitutionGroup) -> io::Result<()> {
    let (y, extent, variants) = GROUP_LAYOUT[index];
    if group.origin != [0, y] || group.size != [extent; 2] || group.variants != variants {
        return Err(unsupported(if index == 0 {
            "unqualified BorderCliffs first group"
        } else {
            "unqualified BorderCliffs group layout"
        }));
    }
    Ok(())
}
