//! Evaluate compiled item formulas with minimum, maximum, random range and stat lookup functions.
//! Parameter reads always yield zero.

use crate::seed::Seed;

/// The 64-entry value stack with its count in the 65th slot.
struct Stack {
    values: [i32; 64],
    count: i32,
}

impl Stack {
    /// Discard values pushed onto a full stack.
    fn push(&mut self, value: i32) {
        if self.count >= 0x40 {
            return;
        }
        self.values[self.count as usize] = value;
        self.count += 1;
    }

    /// Popping an empty stack yields zero.
    fn pop(&mut self) -> i32 {
        if self.count <= 0 {
            return 0;
        }
        self.count -= 1;
        self.values[self.count as usize]
    }
}

/// Unit and item inputs for formula evaluation.
pub(crate) trait ItemCalcContext {
    /// Unit seed for random ranges.
    fn seed(&mut self) -> &mut Seed;
    /// Hit chance reads attack rate. Mode 1 reads base stats and other modes read full stats.
    fn stat_by_type(&mut self, stat: i32, mode: i32) -> i32;
}

fn call(function: u8, a: i32, b: i32, ctx: &mut dyn ItemCalcContext) -> i32 {
    match function {
        // Minimum.
        0 => a.min(b),
        // Maximum.
        1 => a.max(b),
        // Inclusive random range using the unit seed.
        2 => {
            if a >= b {
                a
            } else {
                (ctx.seed().draw_below(b.wrapping_sub(a).wrapping_add(1)) as i32).wrapping_add(a)
            }
        }
        // Stat lookup.
        _ => ctx.stat_by_type(a, b),
    }
}

/// All four functions take two arguments.
const ITEM_FUNCTION_ARGS: [i32; 4] = [2, 2, 2, 2];

/// Evaluate a compiled expression.
pub(crate) fn evaluate(code: &[u8], ctx: &mut dyn ItemCalcContext) -> i32 {
    let size = code.len();
    if size == 0 {
        return 0;
    }
    let mut stack = Stack { values: [0; 64], count: 0 };
    let byte = |at: usize| code.get(at).copied().unwrap_or(0);
    let i16_at = |at: usize| i16::from_le_bytes([byte(at), byte(at + 1)]);
    let i32_at = |at: usize| i32::from_le_bytes([byte(at), byte(at + 1), byte(at + 2), byte(at + 3)]);
    let mut at = 0usize;
    loop {
        let op = code[at];
        let operand = at + 1;
        // Operand reads check only that the first operand byte lies inside the formula.
        let in_range = operand < size;
        let next = match op {
            // Parameter reads of every width push zero.
            4 | 5 | 6 => {
                if !in_range {
                    return 0;
                }
                stack.push(0);
                at + [2, 3, 5][usize::from(op - 4)]
            }
            7 => {
                if !in_range {
                    return 0;
                }
                stack.push(i32::from(byte(operand) as i8));
                at + 2
            }
            8 => {
                if !in_range {
                    return 0;
                }
                stack.push(i32::from(i16_at(operand)));
                at + 3
            }
            9 => {
                if !in_range {
                    return 0;
                }
                stack.push(i32_at(operand));
                at + 5
            }
            // Dispatch a formula function.
            1 => {
                let function = byte(operand);
                if usize::from(function) >= ITEM_FUNCTION_ARGS.len() {
                    stack.push(0);
                } else {
                    // The right operand is on top.
                    debug_assert_eq!(ITEM_FUNCTION_ARGS[usize::from(function)], 2);
                    let b = stack.pop();
                    let a = stack.pop();
                    let value = call(function, a, b, ctx);
                    stack.push(value);
                }
                at + 2
            }
            0x0A..=0x13 | 0x14 => {
                let b = stack.pop();
                let a = stack.pop();
                let value = match op {
                    0x0A => i32::from(a < b),
                    0x0B => i32::from(a > b),
                    0x0C => i32::from(a <= b),
                    0x0D => i32::from(a >= b),
                    0x0E => i32::from(a == b),
                    0x0F => i32::from(a != b),
                    0x10 => a.wrapping_add(b),
                    0x11 => a.wrapping_sub(b),
                    0x12 => a.wrapping_mul(b),
                    // Division by zero pushes zero.
                    0x13 => {
                        if b == 0 {
                            0
                        } else {
                            a.wrapping_div(b)
                        }
                    }
                    // A nonpositive exponent gives one.
                    _ => {
                        if b > 0 {
                            let mut v = a;
                            for _ in 1..b {
                                v = v.wrapping_mul(a);
                            }
                            v
                        } else {
                            1
                        }
                    }
                };
                stack.push(value);
                at + 1
            }
            // Negate the top operand.
            0x15 => {
                let a = stack.pop();
                stack.push(a.wrapping_neg());
                at + 1
            }
            // Pop the false branch, true branch and condition in that order. A missing condition
            // selects the false branch.
            0x16 => {
                let otherwise = stack.pop();
                let then = stack.pop();
                let value = if stack.count <= 0 {
                    otherwise
                } else if stack.pop() == 0 {
                    otherwise
                } else {
                    then
                };
                stack.push(value);
                at + 1
            }
            // Anything else ends the formula with the top of the stack.
            _ => {
                return if stack.count > 0 { stack.pop() } else { 0 };
            }
        };
        if next >= size {
            return 0;
        }
        at = next;
    }
}

/// Evaluate a formula at its offset in the item code buffer.
pub(crate) fn evaluate_item_formula(items_code: &[u8], offset: u32, ctx: &mut dyn ItemCalcContext) -> i32 {
    if items_code.is_empty() || offset as usize >= items_code.len() {
        return 0;
    }
    evaluate(&items_code[offset as usize..], ctx)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Ctx {
        seed: Seed,
        stats: Vec<(i32, i32, i32)>,
    }

    impl ItemCalcContext for Ctx {
        fn seed(&mut self) -> &mut Seed {
            &mut self.seed
        }
        fn stat_by_type(&mut self, stat: i32, mode: i32) -> i32 {
            self.stats.iter().find(|s| s.0 == stat && s.1 == mode).map_or(0, |s| s.2)
        }
    }

    fn ctx() -> Ctx {
        Ctx { seed: Seed::from_words(0x1234_5678, 666), stats: vec![(3, 1, 25), (3, 2, 40)] }
    }

    fn eval(code: &[u8]) -> i32 {
        evaluate(code, &mut ctx())
    }

    /// Check operand order, division by zero, powers, negation, conditionals, calls and buffer
    /// termination.
    #[test]
    fn calc_opcodes_follow_fog_evaluate_calc_expression() {
        // `07 05 00`: push 5, end.
        assert_eq!(eval(&[7, 5, 0]), 5);
        assert_eq!(eval(&[7, 0xFB, 0]), -5);
        assert_eq!(eval(&[8, 0xEE, 0x02, 0]), 750);
        assert_eq!(eval(&[9, 0x88, 0x13, 0, 0, 0]), 5000);
        // 7 - 3, 7 / 2, 7 / 0, 2 ^ 5, 2 ^ 0, -(7).
        assert_eq!(eval(&[7, 7, 7, 3, 0x11, 0]), 4);
        assert_eq!(eval(&[7, 7, 7, 2, 0x13, 0]), 3);
        assert_eq!(eval(&[7, 7, 7, 0, 0x13, 0]), 0);
        assert_eq!(eval(&[7, 2, 7, 5, 0x14, 0]), 32);
        assert_eq!(eval(&[7, 2, 7, 0, 0x14, 0]), 1);
        assert_eq!(eval(&[7, 7, 0x15, 0]), -7);
        // Comparisons: 3 < 4, 4 <= 3, 3 == 3.
        assert_eq!(eval(&[7, 3, 7, 4, 0x0A, 0]), 1);
        assert_eq!(eval(&[7, 4, 7, 3, 0x0C, 0]), 0);
        assert_eq!(eval(&[7, 3, 7, 3, 0x0E, 0]), 1);
        // Ternary: 1 ? 10 : 20, 0 ? 10 : 20, and without a condition the else value.
        assert_eq!(eval(&[7, 1, 7, 10, 7, 20, 0x16, 0]), 10);
        assert_eq!(eval(&[7, 0, 7, 10, 7, 20, 0x16, 0]), 20);
        assert_eq!(eval(&[7, 10, 7, 20, 0x16, 0]), 20);
        // min(3, 9), max(3, 9), stat(vitality, base) and an unknown function (0).
        assert_eq!(eval(&[7, 3, 7, 9, 1, 0, 0]), 3);
        assert_eq!(eval(&[7, 3, 7, 9, 1, 1, 0]), 9);
        assert_eq!(eval(&[7, 3, 7, 1, 1, 3, 0]), 25);
        assert_eq!(eval(&[7, 3, 7, 9, 1, 9, 0]), 0);
        // Parameters are nullsub (0); popping an empty stack yields 0.
        assert_eq!(eval(&[4, 7, 7, 1, 0x10, 0]), 1);
        assert_eq!(eval(&[0x10, 0]), 0);
        // A formula without a terminator inside the buffer evaluates to 0.
        assert_eq!(eval(&[7, 5]), 0);
        assert_eq!(eval(&[7, 5, 7, 6]), 0);
        assert_eq!(eval(&[]), 0);
    }

    /// An inclusive random range consumes one draw. An empty range preserves the seed.
    #[test]
    fn random_range_draws_from_the_unit_seed() {
        let mut c = ctx();
        let mut expected = c.seed.clone();
        let want = expected.draw_below(10) as i32 + 5;
        assert_eq!(evaluate(&[7, 5, 7, 14, 1, 2, 0], &mut c), want);
        assert_eq!(c.seed.words(), expected.words());
        let before = c.seed.words();
        assert_eq!(evaluate(&[7, 9, 7, 9, 1, 2, 0], &mut c), 9);
        assert_eq!(c.seed.words(), before);
    }

    #[test]
    fn item_formula_offsets_index_the_code_buffer() {
        let code = [7, 5, 0, 8, 0xEE, 0x02, 0];
        assert_eq!(evaluate_item_formula(&code, 0, &mut ctx()), 5);
        assert_eq!(evaluate_item_formula(&code, 3, &mut ctx()), 750);
        assert_eq!(evaluate_item_formula(&code, 7, &mut ctx()), 0);
        assert_eq!(evaluate_item_formula(&[], 0, &mut ctx()), 0);
    }
}
