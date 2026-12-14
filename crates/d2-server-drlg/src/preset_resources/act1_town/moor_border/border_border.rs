//! Type-three border substitution after the east town transition.

pub(crate) use super::substitution_cells::{BorderAction, BorderCallback};
use super::{
    PrimaryBorder,
    secondary_border::{BorderTemplate, shuffled_origins},
    substitution_cells::{apply_callbacks, first_rejection, replacement_callbacks},
    unsupported,
};
use crate::{
    ds1_header::{Ds1Grid, Ds1SubstitutionGroup},
    preset_resources::DataSource,
    seed::Seed,
};
use std::io;

#[derive(Debug)]
pub(crate) struct BorderBorderResult {
    pub(crate) groups: Vec<BorderBorderGroup>,
}

#[derive(Debug)]
pub(crate) struct BorderBorderGroup {
    pub(crate) group: Ds1SubstitutionGroup,
    pub(crate) order: Vec<[u32; 2]>,
    pub(crate) rejections: Vec<[u32; 7]>,
    pub(crate) end_seed: Seed,
    pub(crate) hits: Vec<BorderBorderHit>,
}

#[derive(Debug)]
pub(crate) struct BorderBorderHit {
    pub(crate) origin: [u32; 2],
    pub(crate) variant: u32,
    pub(crate) callbacks: Vec<BorderCallback>,
}

impl PrimaryBorder {
    pub(crate) fn border_border_result(&self) -> Option<&BorderBorderResult> {
        self.border_border.as_ref()
    }

    pub(crate) fn apply_border_border(
        &mut self,
        archives: &mut DataSource,
    ) -> io::Result<&BorderBorderResult> {
        if self.border_border.is_none() {
            if self.town_transitions.is_none() {
                return Err(unsupported(
                    "BorderBorder requires the committed town transitions",
                ));
            }
            let (template, groups) = BorderTemplate::Border.load(archives)?;
            if groups.len() != GROUP_LAYOUT.len() {
                return Err(unsupported("unqualified BorderBorder group count"));
            }
            let mut terrain = PassTerrain {
                dimensions: self.dimensions,
                preset: self.preset.clone(),
                outdoor: self.outdoor.clone(),
                writes: Vec::new(),
                seed: self.level_seed.clone(),
            };
            let mut history = Vec::with_capacity(groups.len());
            // BordType 2 starts with disk group zero, without a selector draw.
            for (group, &(y, width, height, variants)) in groups.into_iter().zip(&GROUP_LAYOUT) {
                if group.origin != [0, y]
                    || group.size != [width, height]
                    || group.variants != variants
                {
                    return Err(unsupported("unqualified BorderBorder group layout"));
                }
                history.push(terrain.apply_group(archives, &template, group)?);
            }
            self.preset = terrain.preset;
            self.outdoor = terrain.outdoor;
            self.level_seed = terrain.seed;
            self.writes.extend(terrain.writes);
            self.border_border = Some(BorderBorderResult { groups: history });
        }
        Ok(self
            .border_border
            .as_ref()
            .expect("type-three pass committed"))
    }
}

struct PassTerrain {
    dimensions: [usize; 2],
    preset: Vec<u32>,
    outdoor: Vec<u32>,
    writes: Vec<[u32; 4]>,
    seed: Seed,
}

impl PassTerrain {
    fn apply_group(
        &mut self,
        archives: &mut DataSource,
        template: &Ds1Grid<'_>,
        group: Ds1SubstitutionGroup,
    ) -> io::Result<BorderBorderGroup> {
        let [cols, rows] = self.dimensions;
        let [width, height] = group.size;
        let order = shuffled_origins(cols - width + 1, rows - height + 1, &mut self.seed);
        let mut rejections = Vec::new();
        let mut hits = Vec::new();
        for &origin in &order {
            let cell_at = |x: u32, y: u32| {
                let i = y as usize * cols + x as usize;
                [self.preset[i], self.outdoor[i]]
            };
            if let Some(record) =
                first_rejection(BorderTemplate::Border, &cell_at, template, group, origin)?
            {
                rejections.push(record);
                continue;
            }
            let variant = self.seed.draw_below(group.variants as i32);
            let callbacks: Vec<BorderCallback> = replacement_callbacks(
                BorderTemplate::Border,
                cell_at,
                archives,
                template,
                group,
                origin,
                variant,
            )?;
            // Update scratch terrain immediately so the next candidate sees this substitution.
            apply_callbacks(
                cols,
                &mut self.preset,
                &mut self.outdoor,
                &mut self.writes,
                callbacks
                    .iter()
                    .filter(|c| c.action != BorderAction::Keep)
                    .map(|c| &c.words),
            );
            hits.push(BorderBorderHit {
                origin,
                variant,
                callbacks,
            });
        }
        Ok(BorderBorderGroup {
            group,
            order,
            rejections,
            hits,
            end_seed: self.seed.clone(),
        })
    }
}

// V17 records in disk order (origin Y, width, height, physical variant count).
const GROUP_LAYOUT: [(usize, usize, usize, usize); 20] = [
    (80, 5, 5, 10),
    (52, 5, 5, 10),
    (28, 5, 5, 10),
    (0, 5, 5, 10),
    (86, 5, 4, 5),
    (58, 4, 5, 5),
    (34, 5, 4, 5),
    (6, 4, 5, 5),
    (95, 4, 4, 1),
    (70, 4, 4, 1),
    (43, 4, 4, 1),
    (18, 4, 4, 1),
    (91, 5, 3, 1),
    (64, 3, 5, 1),
    (39, 5, 3, 1),
    (12, 3, 5, 1),
    (100, 4, 3, 1),
    (75, 3, 4, 1),
    (48, 4, 3, 1),
    (23, 3, 4, 1),
];
