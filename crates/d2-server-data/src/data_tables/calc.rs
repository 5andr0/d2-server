//! Formula cells compiled into the stack bytecode the game evaluates.
//!
//! A formula is read left to right into postfix form with an operator stack. Numbers and
//! resolved names become constants, other names become parameters the evaluator asks for, and
//! `name(` calls a function. A formula without parameters or calls is folded into one constant.
//! A formula that does not compile yields no bytecode; the caller stores -1 for it.

use super::link::{LinkId, Links, pad_code};

/// The largest bytecode one formula may compile to.
pub(crate) const MAX_CODE: usize = 0x400;
const STACK: usize = 64;

const OP_END: u8 = 0;
const OP_CALL: u8 = 1;
const OP_PAREN: u8 = 2;
const OP_SEPARATOR: u8 = 3;
const OP_PARAM: u8 = 4;
const OP_CONST: u8 = 7;
const OP_LT: u8 = 10;
const OP_GT: u8 = 11;
const OP_LE: u8 = 12;
const OP_GE: u8 = 13;
const OP_EQ: u8 = 14;
const OP_NE: u8 = 15;
const OP_ADD: u8 = 16;
const OP_SUB: u8 = 17;
const OP_MUL: u8 = 18;
const OP_DIV: u8 = 19;
const OP_POW: u8 = 20;
const OP_NEG: u8 = 21;
const OP_TERNARY: u8 = 22;
const OP_COLON: u8 = 23;

/// Binding strength of each operator that may wait on the stack.
const BINDING: [u8; 24] =
    [0x17, 1, 2, 3, 9, 9, 9, 9, 9, 9, 0xf, 0xf, 0xf, 0xf, 0xf, 0xf, 0x11, 0x11, 0x13, 0x13, 0x14, 0x15, 0x16, 0];

/// The vocabulary of a formula column: function names, their argument counts and how plain
/// names resolve.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CalcKind {
    /// Skill and skill description formulas.
    Skills,
    /// Missile formulas.
    Missiles,
    /// Item property formulas.
    Items,
}

impl CalcKind {
    fn function(self, name: &[u8]) -> i32 {
        let names: &[&[u8]] = match self {
            Self::Skills => &[b"min", b"max", b"rand", b"skill", b"miss", b"stat", b"sklvl"],
            Self::Missiles => &[b"min", b"max", b"rand", b"skill", b"miss"],
            Self::Items => &[b"min", b"max", b"rand", b"stat"],
        };
        names.iter().position(|n| n.eq_ignore_ascii_case(name)).map_or(-1, |i| i as i32)
    }

    /// Operands a call takes when its closing parenthesis is reached.
    fn arg_count(self, function: u32) -> i32 {
        match self {
            Self::Skills if function == 6 => 3,
            _ => 2,
        }
    }

    /// Resolves a name read as an operand. `op` and `value` describe the top of the operator
    /// stack, so a name inside `skill(...)` resolves as a skill. Returns the value and whether it
    /// is a constant (otherwise it is a parameter).
    fn operand(self, links: &Links, name: &[u8], op: u8, value: u32) -> (i32, bool) {
        let in_call = op == OP_CALL;
        let calc_code = |id: LinkId| links.code_index(id, pad_code(name));
        let stat = || {
            let index = links.name_index(LinkId::ItemStatCost, name);
            if index >= 0 {
                (index, true)
            } else if name.eq_ignore_ascii_case(b"base") {
                (1, false)
            } else if name.eq_ignore_ascii_case(b"mod") {
                (2, false)
            } else {
                (0, false)
            }
        };
        match self {
            Self::Skills => match (in_call, value) {
                (true, 3 | 6) => match links.name_index(LinkId::Skills, name) {
                    -1 => (calc_code(LinkId::SkillCalc), false),
                    index => (index, true),
                },
                (true, 4) => match links.name_index(LinkId::Missiles, name) {
                    -1 => (calc_code(LinkId::MissCalc), false),
                    index => (index, true),
                },
                (true, 5) => stat(),
                _ => (calc_code(LinkId::SkillCalc), false),
            },
            Self::Missiles => match (in_call, value) {
                (true, 3) if links.get(LinkId::SkillsHeader).is_some() => {
                    match links.name_index(LinkId::SkillsHeader, name) {
                        -1 => (calc_code(LinkId::SkillCalc), false),
                        index => (index, true),
                    }
                }
                (true, 4) => match links.name_index(LinkId::Missiles, name) {
                    -1 => (calc_code(LinkId::MissCalc), false),
                    index => (index, true),
                },
                _ => (calc_code(LinkId::MissCalc), false),
            },
            Self::Items => {
                if in_call && value == 3 {
                    stat()
                } else {
                    (0, false)
                }
            }
        }
    }
}

fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

#[derive(Debug, PartialEq, Eq)]
enum Token {
    Open,
    Close,
    Comma,
    Plus,
    Minus,
    Star,
    Slash,
    Question,
    Colon,
    Caret,
    LessEq,
    Less,
    GreaterEq,
    Greater,
    Equal,
    NotEqual,
    Constant(i32),
    Parameter(i32),
    Function(i32),
}

struct OpStack {
    ops: [u8; STACK],
    values: [u32; STACK],
    top: usize,
    depth: i32,
}

impl OpStack {
    /// The operator on top and its value; an empty stack reads as no operator.
    fn peek(&self) -> (u8, u32) {
        if self.top == 0 { (0, 0) } else { (self.ops[self.top - 1], self.values[self.top - 1]) }
    }
}

struct Compiler<'a> {
    text: &'a [u8],
    kind: CalcKind,
    links: &'a Links,
    stack: OpStack,
    out: Vec<u8>,
}

/// Marks a formula that does not compile.
struct Failed;

impl Compiler<'_> {
    fn byte(&self, at: usize) -> u8 {
        self.text.get(at).copied().unwrap_or(0)
    }

    /// Reads a name: the first byte unconditionally, then bytes while `more` holds, up to 255.
    fn name(&self, mut at: usize, more: impl Fn(u8) -> bool) -> (Vec<u8>, usize) {
        let mut name = vec![self.byte(at)];
        at += 1;
        while more(self.byte(at)) {
            if name.len() < 255 {
                name.push(self.byte(at));
            }
            at += 1;
        }
        let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
        name.truncate(end);
        (name, at)
    }

    fn resolve(&self, name: &[u8]) -> (i32, bool) {
        let (op, value) = self.stack.peek();
        self.kind.operand(self.links, name, op, value)
    }

    /// The next token and the position after it, or `None` at the end of the formula.
    fn token(&self, mut at: usize) -> Option<(Token, usize)> {
        while self.byte(at) != 0 && (is_space(self.byte(at)) || self.byte(at) == b'"') {
            at += 1;
        }
        let first = self.byte(at);
        if first.is_ascii_digit() {
            let mut value = (first - b'0') as i32;
            at += 1;
            while self.byte(at).is_ascii_digit() {
                value = value.wrapping_mul(10).wrapping_add((self.byte(at) - b'0') as i32);
                at += 1;
            }
            return Some((Token::Constant(value), at));
        }
        if first == b'\'' {
            let (name, mut at) = self.name(at + 1, |b| b != 0 && b != b'\'');
            if self.byte(at) != 0 {
                at += 1;
            }
            let (value, constant) = self.resolve(&name);
            let token = match (value >= 0, constant) {
                (true, true) => Token::Constant(value),
                (true, false) => Token::Parameter(value),
                (false, _) => Token::Constant(0),
            };
            return Some((token, at));
        }
        if first.is_ascii_alphabetic() {
            let (name, mut after) = self.name(at, |b| b.is_ascii_alphanumeric());
            while self.byte(after) != 0 && is_space(self.byte(after)) {
                after += 1;
            }
            if self.byte(after) == b'(' {
                // Native missile formulas can explicitly request the source's
                // skill. The missile VM's skill callback already uses its owner.
                if self.kind == CalcKind::Missiles && self.links.is_native() && name.eq_ignore_ascii_case(b"sksrc") {
                    return Some((Token::Function(3), after + 1));
                }
                let function = self.kind.function(&name);
                if function >= 0 {
                    return Some((Token::Function(function), after + 1));
                }
            }
            let (value, constant) = self.resolve(&name);
            let token = match (value >= 0, constant) {
                (true, true) => Token::Constant(value),
                (true, false) => Token::Parameter(value),
                (false, _) => Token::Constant(0),
            };
            return Some((token, after));
        }
        let next = self.byte(at + 1);
        let token = match first {
            b'(' => Token::Open,
            b')' => Token::Close,
            b'+' => Token::Plus,
            b'-' => Token::Minus,
            b'*' => Token::Star,
            b'/' => Token::Slash,
            b'?' => Token::Question,
            b':' => Token::Colon,
            b'^' => Token::Caret,
            b',' => Token::Comma,
            b'<' if next == b'=' => return Some((Token::LessEq, at + 2)),
            b'<' => Token::Less,
            b'>' if next == b'=' => return Some((Token::GreaterEq, at + 2)),
            b'>' => Token::Greater,
            b'!' if next == b'=' => return Some((Token::NotEqual, at + 2)),
            b'=' if next == b'=' => return Some((Token::Equal, at + 2)),
            b'.' => {
                let (name, at) = self.name(at + 1, |b| b.is_ascii_alphanumeric());
                let (value, _) = self.resolve(&name);
                return (value >= 0).then_some((Token::Constant(value), at));
            }
            _ => return None,
        };
        Some((token, at + 1))
    }

    fn operands(&self, op: u8, value: u32, call_args: bool) -> i32 {
        match op {
            OP_TERNARY => 3,
            OP_LT..=OP_POW => 2,
            OP_NEG => 1,
            OP_CALL if call_args => self.kind.arg_count(value),
            OP_CALL => 2,
            _ => 0,
        }
    }

    fn write_value(&mut self, base: u8, value: i32) -> Result<(), Failed> {
        let len = self.out.len();
        if (value as u32).wrapping_add(0x80) <= 0xff {
            if len >= MAX_CODE {
                return Err(Failed);
            }
            self.out.extend_from_slice(&[base, value as u8]);
        } else if (value as u32).wrapping_add(0x8000) <= 0xffff {
            if len + 3 >= MAX_CODE {
                return Err(Failed);
            }
            self.out.push(base + 1);
            self.out.extend_from_slice(&(value as i16).to_le_bytes());
        } else {
            if len + 5 >= MAX_CODE {
                return Err(Failed);
            }
            self.out.push(base + 2);
            self.out.extend_from_slice(&value.to_le_bytes());
        }
        self.stack.depth += 1;
        Ok(())
    }

    /// Moves every waiting operator that binds at least as tightly as `op` to the output, then
    /// queues `op`; `OP_END` instead terminates the output.
    fn emit(&mut self, op: u8) -> Result<(), Failed> {
        while self.stack.top > 0 {
            let (prev, _) = self.stack.peek();
            if prev == OP_CALL || op == OP_CALL || prev >= 0x17 || BINDING[prev as usize] < op {
                break;
            }
            let count = self.operands(prev, 0, false);
            if self.stack.depth < count || self.out.len() >= MAX_CODE {
                return Err(Failed);
            }
            self.out.push(prev);
            self.stack.top -= 1;
            self.stack.depth += 1 - count;
        }
        if op != OP_COLON && op != OP_SEPARATOR && op != OP_END {
            if self.stack.top >= STACK {
                return Err(Failed);
            }
            self.stack.ops[self.stack.top] = op;
            self.stack.values[self.stack.top] = 0;
            self.stack.top += 1;
        }
        if op == OP_END {
            if self.out.is_empty() || self.out.len() >= MAX_CODE {
                return Err(Failed);
            }
            self.out.push(OP_END);
        }
        Ok(())
    }

    fn close(&mut self) -> Result<(), Failed> {
        if self.stack.top == 0 {
            return Err(Failed);
        }
        while self.stack.top > 0 {
            let (op, value) = self.stack.peek();
            if op == OP_PAREN {
                break;
            }
            let count = self.operands(op, value, true);
            if self.stack.depth < count || self.out.len() >= MAX_CODE {
                return Err(Failed);
            }
            self.stack.depth += 1 - count;
            self.out.push(op);
            if op == OP_CALL {
                if self.out.len() >= MAX_CODE {
                    return Err(Failed);
                }
                self.out.push(value as u8);
                break;
            }
            self.stack.top -= 1;
        }
        if self.stack.top == 0 {
            return Err(Failed);
        }
        match self.stack.peek().0 {
            OP_PAREN | OP_CALL => {
                self.stack.top -= 1;
                Ok(())
            }
            _ => Err(Failed),
        }
    }

    fn run(&mut self) -> Result<(), Failed> {
        let mut at = 0;
        let mut last_was_value = false;
        let mut has_reference = false;
        while let Some((token, next)) = self.token(at) {
            at = next;
            match token {
                Token::Open => {
                    if self.stack.top >= STACK {
                        return Err(Failed);
                    }
                    self.stack.ops[self.stack.top] = OP_PAREN;
                    self.stack.top += 1;
                }
                Token::Close => self.close()?,
                Token::Constant(value) => {
                    self.write_value(OP_CONST, value)?;
                    last_was_value = true;
                }
                Token::Parameter(value) => {
                    self.write_value(OP_PARAM, value)?;
                    last_was_value = true;
                    has_reference = true;
                }
                Token::Function(value) => {
                    if self.stack.top >= STACK {
                        return Err(Failed);
                    }
                    self.stack.ops[self.stack.top] = OP_CALL;
                    self.stack.values[self.stack.top] = value as u32;
                    self.stack.top += 1;
                    last_was_value = true;
                    has_reference = true;
                }
                Token::Question => self.emit(OP_TERNARY)?,
                Token::Colon => self.emit(OP_COLON)?,
                Token::Comma => self.emit(OP_SEPARATOR)?,
                other => {
                    let op = match other {
                        Token::Plus => OP_ADD,
                        Token::Minus if last_was_value => OP_SUB,
                        Token::Minus => OP_NEG,
                        Token::Star => OP_MUL,
                        Token::Slash => OP_DIV,
                        Token::Caret => OP_POW,
                        Token::Less => OP_LT,
                        Token::LessEq => OP_LE,
                        Token::Greater => OP_GT,
                        Token::GreaterEq => OP_GE,
                        Token::Equal => OP_EQ,
                        Token::NotEqual => OP_NE,
                        _ => unreachable!("handled above"),
                    };
                    self.emit(op)?;
                    last_was_value = false;
                }
            }
        }
        self.emit(OP_END)?;
        if !has_reference {
            let value = evaluate(&self.out);
            self.out.clear();
            self.write_value(OP_CONST, value)?;
            self.emit(OP_END)?;
        }
        Ok(())
    }
}

/// Compiles a formula cell; an empty result means it does not compile.
pub(crate) fn compile(text: &[u8], kind: CalcKind, links: &Links) -> Vec<u8> {
    let end = text.iter().position(|&b| b == 0).unwrap_or(text.len());
    let mut compiler = Compiler {
        text: &text[..end],
        kind,
        links,
        stack: OpStack { ops: [0; STACK], values: [0; STACK], top: 0, depth: 0 },
        out: Vec::new(),
    };
    match compiler.run() {
        Ok(()) => compiler.out,
        Err(Failed) => Vec::new(),
    }
}

/// Evaluates bytecode without parameters or functions: a parameter ends evaluation with 0 and a
/// call yields 0.
pub(crate) fn evaluate(code: &[u8]) -> i32 {
    fn pop(stack: &mut Vec<i32>) -> i32 {
        stack.pop().unwrap_or(0)
    }
    fn push(stack: &mut Vec<i32>, value: i32) {
        if stack.len() < STACK {
            stack.push(value);
        }
    }
    let byte = |at: usize| code.get(at).copied().unwrap_or(0);
    let mut stack = Vec::with_capacity(STACK);
    let mut at = 0;
    while at < code.len() {
        let op = code[at];
        at += 1;
        match op {
            4..=6 => return 0,
            OP_CONST..=9 => {
                if at >= code.len() {
                    return 0;
                }
                let value = match op {
                    OP_CONST => byte(at) as i8 as i32,
                    8 => i16::from_le_bytes([byte(at), byte(at + 1)]) as i32,
                    _ => i32::from_le_bytes([byte(at), byte(at + 1), byte(at + 2), byte(at + 3)]),
                };
                at += 1 << (op - OP_CONST);
                push(&mut stack, value);
            }
            OP_CALL => {
                at += 1;
                push(&mut stack, 0);
            }
            OP_NEG => {
                let value = pop(&mut stack);
                push(&mut stack, value.wrapping_neg());
            }
            OP_TERNARY => {
                let no = pop(&mut stack);
                let yes = pop(&mut stack);
                let condition = pop(&mut stack);
                push(&mut stack, if condition != 0 { yes } else { no });
            }
            OP_LT..=OP_POW => {
                let right = pop(&mut stack);
                let left = pop(&mut stack);
                let value = match op {
                    OP_ADD => left.wrapping_add(right),
                    OP_SUB => left.wrapping_sub(right),
                    OP_MUL => left.wrapping_mul(right),
                    OP_DIV => {
                        if right == 0 {
                            0
                        } else {
                            left.wrapping_div(right)
                        }
                    }
                    OP_POW => {
                        if right > 0 {
                            (1..right).fold(left, |acc, _| acc.wrapping_mul(left))
                        } else {
                            1
                        }
                    }
                    OP_LT => (left < right) as i32,
                    OP_LE => (left <= right) as i32,
                    OP_GT => (left > right) as i32,
                    OP_GE => (left >= right) as i32,
                    OP_EQ => (left == right) as i32,
                    _ => (left != right) as i32,
                };
                push(&mut stack, value);
            }
            _ => return stack.pop().unwrap_or(0),
        }
    }
    0
}
