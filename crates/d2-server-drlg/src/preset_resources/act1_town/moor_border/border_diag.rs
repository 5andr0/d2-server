//! Type-two diagonal borders use the corner template. BordType 1
//! tries one placement per group and continues with the next group's live grids.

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
pub(crate) struct BorderDiagResult {
    pub(crate) groups: Vec<BorderDiagGroup>,
}

#[derive(Debug)]
pub(crate) struct BorderDiagGroup {
    pub(crate) group: Ds1SubstitutionGroup,
    pub(crate) order: Vec<[u32; 2]>,
    pub(crate) rejections: Vec<[u32; 7]>,
    pub(crate) end_seed: Seed,
    pub(crate) hit: Option<BorderDiagHit>,
}

#[derive(Debug)]
pub(crate) struct BorderDiagHit {
    pub(crate) origin: [u32; 2],
    pub(crate) variant: u32,
    pub(crate) callbacks: Vec<[u32; 6]>,
}

impl PrimaryBorder {
    pub(crate) fn border_diag_result(&self) -> Option<&BorderDiagResult> {
        self.border_diag.as_ref()
    }

    pub(crate) fn apply_border_diag(
        &mut self,
        archives: &mut DataSource,
    ) -> io::Result<&BorderDiagResult> {
        if self.border_diag.is_none() {
            if self.border_middle.is_none() {
                return Err(unsupported(
                    "BorderDiag requires the committed BorderMiddle pass",
                ));
            }
            let (template, groups) = BorderTemplate::Diag.load(archives)?;
            if groups.len() != GROUP_LAYOUT.len() {
                return Err(unsupported("unqualified BorderDiag group count"));
            }
            // Later groups see earlier substitutions. Keep this scratch terrain
            // private until the last group has completed all fallible work.
            let mut preset = self.preset.clone();
            let mut outdoor = self.outdoor.clone();
            let mut writes = Vec::new();
            let mut seed = self.level_seed.clone();
            let mut history = Vec::with_capacity(groups.len());
            let [cols, rows] = self.dimensions;
            for (index, group) in groups.into_iter().enumerate() {
                let (y, extent, variants) = GROUP_LAYOUT[index];
                if group.origin != [0, y] || group.size != [extent; 2] || group.variants != variants
                {
                    return Err(unsupported("unqualified BorderDiag group layout"));
                }
                let [width, height] = group.size;
                let order = shuffled_origins(cols - width + 1, rows - height + 1, &mut seed);
                let result =
                    evaluate_group(archives, &template, group, order, &mut seed, |x, y| {
                        let i = y as usize * cols + x as usize;
                        [preset[i], outdoor[i]]
                    })?;
                if let Some(hit) = &result.hit {
                    apply_callbacks(cols, &mut preset, &mut outdoor, &mut writes, &hit.callbacks);
                }
                history.push(result);
            }
            self.preset = preset;
            self.outdoor = outdoor;
            self.writes.extend(writes);
            self.level_seed = seed;
            self.border_diag = Some(BorderDiagResult { groups: history });
        }
        Ok(self.border_diag.as_ref().expect("type-two pass committed"))
    }
}

fn evaluate_group(
    archives: &mut DataSource,
    template: &Ds1Grid<'_>,
    group: Ds1SubstitutionGroup,
    order: Vec<[u32; 2]>,
    seed: &mut Seed,
    cell_at: impl Fn(u32, u32) -> [u32; 2],
) -> io::Result<BorderDiagGroup> {
    let mut rejections = Vec::new();
    let mut hit = None;
    for &origin in &order {
        if let Some(record) =
            first_rejection(BorderTemplate::Diag, &cell_at, template, group, origin)?
        {
            rejections.push(record);
        } else {
            // A positive bound of one still consumes one level draw.
            let variant = seed.draw_below(group.variants as i32);
            let callbacks = replacement_callbacks(
                BorderTemplate::Diag,
                &cell_at,
                archives,
                template,
                group,
                origin,
                variant,
            )?;
            hit = Some(BorderDiagHit {
                origin,
                variant,
                callbacks,
            });
            break;
        }
    }
    Ok(BorderDiagGroup {
        group,
        order,
        rejections,
        hit,
        end_seed: seed.clone(),
    })
}

// V17 records in disk order (origin Y, square size, number of variants).
const GROUP_LAYOUT: [(usize, usize, usize); 8] = [
    (15, 4, 2),
    (10, 4, 2),
    (5, 4, 2),
    (0, 4, 2),
    (32, 3, 1),
    (28, 3, 1),
    (24, 3, 1),
    (20, 3, 1),
];
