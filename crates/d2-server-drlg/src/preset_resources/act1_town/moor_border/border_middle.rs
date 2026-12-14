//! Successful type-one substitution on the committed east Blood Moor corner state.

use super::{
    PrimaryBorder,
    secondary_border::{BorderTemplate, shuffled_origins},
    substitution_cells::{apply_callbacks, first_rejection, replacement_callbacks},
    unsupported,
};
use crate::{ds1_header::Ds1SubstitutionGroup, preset_resources::DataSource, seed::Seed};
use std::io;

#[derive(Debug)]
pub(crate) struct BorderMiddleResult {
    pub(crate) group_index: usize,
    pub(crate) group: Ds1SubstitutionGroup,
    pub(crate) order: Vec<[u32; 2]>,
    /// Origin, reason, local coordinates, expected and observed words.
    pub(crate) rejections: Vec<[u32; 7]>,
    pub(crate) origin: [u32; 2],
    pub(crate) variant: u32,
    /// Row-major callbacks, including clears that leave an already empty cell.
    /// Each row holds X, Y, old preset/outdoor, new preset/outdoor.
    pub(crate) callbacks: Vec<[u32; 6]>,
}

impl PrimaryBorder {
    pub(crate) fn border_middle_result(&self) -> Option<&BorderMiddleResult> {
        self.border_middle.as_ref()
    }

    pub(crate) fn apply_border_middle(
        &mut self,
        archives: &mut DataSource,
    ) -> io::Result<&BorderMiddleResult> {
        if self.border_middle.is_none() {
            if self.corner_fill.is_none() || self.wilderness_flags != 0x450 {
                return Err(unsupported(
                    "BorderMiddle requires the committed east Moor corner fill",
                ));
            }
            let mut seed = self.level_seed.clone();
            let result = BorderMiddleResult::evaluate(self, archives, &mut seed)?;
            apply_callbacks(
                self.dimensions[0],
                &mut self.preset,
                &mut self.outdoor,
                &mut self.writes,
                &result.callbacks,
            );
            self.level_seed = seed;
            self.border_middle = Some(result);
        }
        Ok(self
            .border_middle
            .as_ref()
            .expect("type-one pass committed"))
    }
}

impl BorderMiddleResult {
    fn evaluate(
        border: &PrimaryBorder,
        archives: &mut DataSource,
        seed: &mut Seed,
    ) -> io::Result<Self> {
        let (template, groups) = BorderTemplate::Middle.load(archives)?;
        if groups.len() != 9 {
            return Err(unsupported("unqualified BorderMiddle group count"));
        }
        // BordType 0 chooses its starting group and stops at the first successful placement.
        let group_index = seed.draw_below(groups.len() as i32) as usize;
        let group = groups[group_index];
        if group_index != 5
            || group.origin != [0, 14]
            || group.size != [6, 5]
            || group.variants != 6
        {
            return Err(unsupported("unqualified selected BorderMiddle group"));
        }
        // Flags 0x0c are clear and the 7 by 3 origin range is large enough to keep (2, 2).
        let [w, h] = group.size;
        let [cols, rows] = border.dimensions;
        let order = shuffled_origins(cols - w + 1, rows - h + 1, seed);
        let mut rejections = Vec::new();
        let mut accepted = None;
        let cell_at = |x, y| {
            let index = border.index(x, y);
            [border.preset[index], border.outdoor[index]]
        };
        for &origin in &order {
            if let Some(record) =
                first_rejection(BorderTemplate::Middle, &cell_at, &template, group, origin)?
            {
                rejections.push(record);
            } else {
                accepted = Some(origin);
                break;
            }
        }
        let origin =
            accepted.ok_or_else(|| unsupported("BorderMiddle needs another substitution group"))?;
        let variant = seed.draw_below(group.variants as i32);
        let callbacks = replacement_callbacks(
            BorderTemplate::Middle,
            cell_at,
            archives,
            &template,
            group,
            origin,
            variant,
        )?;
        Ok(Self {
            group_index,
            group,
            order,
            rejections,
            origin,
            variant,
            callbacks,
        })
    }
}
