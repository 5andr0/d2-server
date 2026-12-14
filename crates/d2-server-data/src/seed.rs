//! Portable arithmetic for a deterministic stream with two explicit seed words.

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Seed {
    low: u32,
    high: u32,
}

impl Seed {
    pub const fn from_words(low: u32, high: u32) -> Self {
        Self { low, high }
    }

    /// Start with the default words `(1, 666)`.
    pub const fn initial_default() -> Self {
        Self::from_words(1, INITIAL_HIGH)
    }

    /// Pair the supplied low word with the initial high word, 666.
    pub const fn from_initial(low: u32) -> Self {
        Self::from_words(low, INITIAL_HIGH)
    }

    /// Both words as `(low, high)`.
    pub const fn words(&self) -> (u32, u32) {
        (self.low, self.high)
    }

    /// Read the low word without advancing the stream.
    pub const fn low(&self) -> u32 {
        self.low
    }

    /// Consume one draw to start an independent stream at `(draw, 666)`.
    pub fn fork(&mut self) -> Self {
        Self::from_initial(self.draw())
    }

    pub fn draw(&mut self) -> u32 {
        let next = u64::from(self.low) * 0x6AC6_90C5 + u64::from(self.high);
        self.low = next as u32;
        self.high = (next >> 32) as u32;
        self.low
    }

    /// A positive bound consumes one draw, including a bound of one.
    /// A nonpositive bound returns zero without advancing the seed.
    pub fn draw_below(&mut self, bound: i32) -> u32 {
        if bound <= 0 {
            return 0;
        }

        let bound = bound as u32;
        let value = self.draw();
        if bound.is_power_of_two() {
            value & (bound - 1)
        } else {
            value % bound
        }
    }

    /// Always draw and mask with `max - 1`. The subtraction wraps, so
    /// `max == 0` keeps the entire low word.
    pub fn draw_masked(&mut self, max: u32) -> u32 {
        self.draw() & max.wrapping_sub(1)
    }

    /// Add one bounded draw to `min` with 32-bit wrap. If `bound` is zero
    /// or negative when read as `i32`, return `min` without drawing.
    pub fn roll_offset(&mut self, min: i32, bound: u32) -> i32 {
        if bound as i32 <= 0 {
            return min;
        }
        (self.draw_below(bound as i32) as i32).wrapping_add(min)
    }

    /// Draw from `[min, max)`, allowing unsigned widths above `i32::MAX`.
    /// An empty range returns `min` without advancing the stream.
    pub fn roll_range(&mut self, min: i32, max: i32) -> i32 {
        if max <= min {
            return min;
        }
        let width = max.wrapping_sub(min) as u32;
        let value = self.draw();
        let offset = if width.is_power_of_two() {
            value & (width - 1)
        } else {
            value % width
        };
        (offset as i32).wrapping_add(min)
    }

    /// Draw from `[min, max]`. Return `min` without drawing if `min >= max`
    /// or the inclusive width wraps to a nonpositive `i32`.
    pub fn roll_range_inclusive(&mut self, min: i32, max: i32) -> i32 {
        if min >= max {
            return min;
        }
        let width = max.wrapping_sub(min).wrapping_add(1);
        (self.draw_below(width) as i32).wrapping_add(min)
    }
}

/// High word for new streams initialized from a single seed word.
pub const INITIAL_HIGH: u32 = 666;

pub mod streams;

/// The game's object-control fork drives the object timer callbacks.
impl crate::object_timers::ObjectControlStream for Seed {
    fn draw(&mut self) -> u32 {
        Seed::draw(self)
    }
}

#[cfg(test)]
mod tests {
    use super::Seed;

    // Row numbers match the one-based cases in `draw_vector_tests.rs`.
    #[test]
    fn draws_keep_both_unsigned_words() {
        // Rows 20 and 90 cover both maximal inputs and carry across draws.
        let mut seed = Seed::from_words(u32::MAX, u32::MAX);
        assert_eq!(seed.draw(), 0x9539_6F3A);
        assert_eq!(seed, Seed::from_words(0x9539_6F3A, 0x6AC6_90C5));

        let mut seed = Seed::from_words(2, u32::MAX);
        assert_eq!(seed.draw(), 0xD58D_2189);
        assert_eq!(seed.draw_below(0), 0);
        assert_eq!(seed.draw_below(13), 11);
        assert_eq!(seed, Seed::from_words(0x626D_DE6E, 0x5912_13CE));
    }

    #[test]
    fn guards_signed_bounds_and_uses_unsigned_low_word() {
        // Rows 43 through 51 cover draw count, power-of-two masking and remainder.
        let mut seed = Seed::from_words(2, u32::MAX);
        for bound in [0, i32::MIN, -1] {
            assert_eq!(seed.draw_below(bound), 0);
            assert_eq!(seed, Seed::from_words(2, u32::MAX));
        }

        for (bound, expected) in [(1, 0), (2, 1), (8, 1), (100, 69), (i32::MAX, 0x558D_218A)] {
            let mut seed = Seed::from_words(2, u32::MAX);
            assert_eq!(seed.draw_below(bound), expected, "bound {bound}");
            assert_eq!(seed, Seed::from_words(0xD58D_2189, 1), "bound {bound}");
        }
    }
}

#[cfg(test)]
mod draw_vector_tests;
#[cfg(test)]
mod range_vector_tests;
