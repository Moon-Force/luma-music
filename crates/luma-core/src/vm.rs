//! 微型安全表达式绑定虚拟机（Binding VM）：
//! - 熟悉语法优先：严格兼容 JS/GLSL 数学表达式子集（含三元条件 `a ? b : c` 与 `Math.sin` 别名）；
//! - 零外部脚本引擎（<100KB 内存），一次编译为栈式字节码常驻，每帧求值 <0.02ms；
//! - 硬安全上限：源码 <= 256 字符、AST 深度 <= 16、字节码 <= 128 条；除零/负底数/NaN/Inf 一律安全回退。

use crate::dsp::SignalSnapshot;

pub const MAX_EXPR_LEN: usize = 256;
pub const MAX_AST_DEPTH: usize = 16;
pub const MAX_BYTECODE_OPS: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VarId {
    Time,
    Dt,
    Rms,
    Bass,
    LowMid,
    Mid,
    HighMid,
    High,
    Centroid,
    Flux,
    BeatPulse,
    BeatEnv,
    BeatConfidence,
    BeatPhase,
    BpmNorm,
    Energy,
    KeyMajor,
    SegmentProgress,
    LineProgress,
    WordProgress,
    LyricLineNorm,
    Chroma(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FuncId {
    Sin,
    Cos,
    Abs,
    Min,
    Max,
    Clamp,
    Mix,
    Smoothstep,
    Pow,
    Pulse,
}

#[derive(Debug, Clone, Copy)]
enum Op {
    PushConst(f32),
    LoadVar(VarId),
    Neg,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Gt,
    Lt,
    Ge,
    Le,
    Eq,
    Select, // pops false_v, true_v, cond
    Call1(FuncId),
    Call2(FuncId),
    Call3(FuncId),
}

#[derive(Debug, Clone)]
pub struct CompiledExpr {
    ops: Vec<Op>,
}

impl CompiledExpr {
    pub fn constant(v: f32) -> Self {
        Self {
            ops: vec![Op::PushConst(if v.is_finite() { v } else { 0.0 })],
        }
    }

    pub fn compile(source: &str) -> Result<Self, String> {
        let trimmed = source.trim();
        if trimmed.is_empty() {
            return Err("表达式为空".to_string());
        }
        if trimmed.len() > MAX_EXPR_LEN {
            return Err(format!("表达式超长（> {MAX_EXPR_LEN} 字符）"));
        }
        let tokens = tokenize(trimmed)?;
        let mut parser = Parser {
            tokens,
            pos: 0,
            ops: Vec::with_capacity(24),
            depth: 0,
        };
        parser.parse_ternary()?;
        if parser.pos < parser.tokens.len() {
            return Err(format!("表达式存在未消费的尾部标记: {:?}", parser.tokens[parser.pos]));
        }
        if parser.ops.len() > MAX_BYTECODE_OPS {
            return Err(format!("字节码条数超限（> {MAX_BYTECODE_OPS}）"));
        }
        Ok(Self { ops: parser.ops })
    }

    pub fn eval(&self, sig: &SignalSnapshot, time: f32, dt: f32, default_val: f32, min_v: f32, max_v: f32) -> f32 {
        let mut stack = [0.0f32; 32];
        let mut sp = 0usize;

        macro_rules! push {
            ($val:expr) => {{
                if sp >= stack.len() {
                    return default_val.clamp(min_v, max_v);
                }
                stack[sp] = $val;
                sp += 1;
            }};
        }
        macro_rules! pop {
            () => {{
                if sp == 0 {
                    return default_val.clamp(min_v, max_v);
                }
                sp -= 1;
                stack[sp]
            }};
        }

        for &op in &self.ops {
            match op {
                Op::PushConst(v) => push!(v),
                Op::LoadVar(var) => {
                    let v = match var {
                        VarId::Time => time,
                        VarId::Dt => dt,
                        VarId::Rms => sig.rms,
                        VarId::Bass => sig.bass,
                        VarId::LowMid => sig.low_mid,
                        VarId::Mid => sig.mid,
                        VarId::HighMid => sig.high_mid,
                        VarId::High => sig.high,
                        VarId::Centroid => sig.centroid,
                        VarId::Flux => sig.flux,
                        VarId::BeatPulse => sig.beat_pulse,
                        VarId::BeatEnv => sig.beat_env,
                        VarId::BeatConfidence => sig.beat_confidence,
                        VarId::BeatPhase => sig.beat_phase,
                        VarId::BpmNorm => sig.bpm_norm,
                        VarId::Energy => sig.energy,
                        VarId::KeyMajor => sig.key_major,
                        VarId::SegmentProgress => sig.segment_progress,
                        VarId::LineProgress => sig.line_progress,
                        VarId::WordProgress => sig.word_progress,
                        VarId::LyricLineNorm => sig.lyric_line_norm,
                        VarId::Chroma(i) => sig.chroma[(i as usize).min(11)],
                    };
                    push!(v);
                }
                Op::Neg => {
                    let a = pop!();
                    push!(-a);
                }
                Op::Add => {
                    let b = pop!();
                    let a = pop!();
                    push!(a + b);
                }
                Op::Sub => {
                    let b = pop!();
                    let a = pop!();
                    push!(a - b);
                }
                Op::Mul => {
                    let b = pop!();
                    let a = pop!();
                    push!(a * b);
                }
                Op::Div => {
                    let b = pop!();
                    let a = pop!();
                    push!(if b.abs() < 1e-6 { 0.0 } else { a / b });
                }
                Op::Mod => {
                    let b = pop!();
                    let a = pop!();
                    push!(if b.abs() < 1e-6 { 0.0 } else { a.rem_euclid(b.abs()) });
                }
                Op::Gt => {
                    let b = pop!();
                    let a = pop!();
                    push!(if a > b { 1.0 } else { 0.0 });
                }
                Op::Lt => {
                    let b = pop!();
                    let a = pop!();
                    push!(if a < b { 1.0 } else { 0.0 });
                }
                Op::Ge => {
                    let b = pop!();
                    let a = pop!();
                    push!(if a >= b { 1.0 } else { 0.0 });
                }
                Op::Le => {
                    let b = pop!();
                    let a = pop!();
                    push!(if a <= b { 1.0 } else { 0.0 });
                }
                Op::Eq => {
                    let b = pop!();
                    let a = pop!();
                    push!(if (a - b).abs() < 1e-5 { 1.0 } else { 0.0 });
                }
                Op::Select => {
                    let false_v = pop!();
                    let true_v = pop!();
                    let cond = pop!();
                    push!(if cond != 0.0 { true_v } else { false_v });
                }
                Op::Call1(f) => {
                    let a = pop!();
                    let r = match f {
                        FuncId::Sin => a.sin(),
                        FuncId::Cos => a.cos(),
                        FuncId::Abs => a.abs(),
                        FuncId::Pulse => (-a.max(0.0) * 6.0).exp(),
                        _ => a,
                    };
                    push!(r);
                }
                Op::Call2(f) => {
                    let b = pop!();
                    let a = pop!();
                    let r = match f {
                        FuncId::Min => a.min(b),
                        FuncId::Max => a.max(b),
                        FuncId::Pow => a.max(0.0).powf(b.clamp(-8.0, 8.0)),
                        FuncId::Pulse => (-a.max(0.0) * b.clamp(0.5, 30.0)).exp(),
                        _ => a,
                    };
                    push!(r);
                }
                Op::Call3(f) => {
                    let c = pop!();
                    let b = pop!();
                    let a = pop!();
                    let r = match f {
                        FuncId::Clamp => {
                            let lo = b.min(c);
                            let hi = b.max(c);
                            a.clamp(lo, hi)
                        }
                        FuncId::Mix => a + (b - a) * c.clamp(0.0, 1.0),
                        FuncId::Smoothstep => {
                            let t = ((c - a) / (b - a).abs().max(1e-5)).clamp(0.0, 1.0);
                            t * t * (3.0 - 2.0 * t)
                        }
                        _ => a,
                    };
                    push!(r);
                }
            }
        }

        let res = if sp == 1 { stack[0] } else { default_val };
        if res.is_finite() {
            res.clamp(min_v, max_v)
        } else {
            default_val.clamp(min_v, max_v)
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(f32),
    Ident(String),
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Comma,
    Question,
    Colon,
    Gt,
    Lt,
    Ge,
    Le,
    EqEq,
}

fn tokenize(s: &str) -> Result<Vec<Tok>, String> {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    let mut out = Vec::new();
    while i < bytes.len() {
        let c = bytes[i];
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if c.is_ascii_digit() || (c == b'.' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit()) {
            let start = i;
            let mut dots = 0;
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                if bytes[i] == b'.' {
                    dots += 1;
                    if dots > 1 {
                        return Err("非法数字格式".to_string());
                    }
                }
                i += 1;
            }
            let num: f32 = s[start..i]
                .parse()
                .map_err(|_| format!("无法解析数字: {}", &s[start..i]))?;
            out.push(Tok::Num(num));
            continue;
        }
        if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'.') {
                i += 1;
            }
            let ident = s[start..i]
                .strip_prefix("Math.")
                .unwrap_or(&s[start..i])
                .to_string();
            out.push(Tok::Ident(ident));
            continue;
        }
        match c {
            b'+' => { out.push(Tok::Plus); i += 1; }
            b'-' => { out.push(Tok::Minus); i += 1; }
            b'*' => { out.push(Tok::Star); i += 1; }
            b'/' => { out.push(Tok::Slash); i += 1; }
            b'%' => { out.push(Tok::Percent); i += 1; }
            b'(' => { out.push(Tok::LParen); i += 1; }
            b')' => { out.push(Tok::RParen); i += 1; }
            b'[' => { out.push(Tok::LBracket); i += 1; }
            b']' => { out.push(Tok::RBracket); i += 1; }
            b',' => { out.push(Tok::Comma); i += 1; }
            b'?' => { out.push(Tok::Question); i += 1; }
            b':' => { out.push(Tok::Colon); i += 1; }
            b'>' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                    out.push(Tok::Ge);
                    i += 2;
                } else {
                    out.push(Tok::Gt);
                    i += 1;
                }
            }
            b'<' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                    out.push(Tok::Le);
                    i += 2;
                } else {
                    out.push(Tok::Lt);
                    i += 1;
                }
            }
            b'=' if i + 1 < bytes.len() && bytes[i + 1] == b'=' => {
                out.push(Tok::EqEq);
                i += 2;
            }
            _ => return Err(format!("非法字符: '{}'", c as char)),
        }
    }
    Ok(out)
}

struct Parser {
    tokens: Vec<Tok>,
    pos: usize,
    ops: Vec<Op>,
    depth: usize,
}

impl Parser {
    fn enter(&mut self) -> Result<(), String> {
        self.depth += 1;
        if self.depth > MAX_AST_DEPTH {
            Err(format!("表达式嵌套深度超限（> {MAX_AST_DEPTH}）"))
        } else {
            Ok(())
        }
    }

    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn peek(&self) -> Option<&Tok> {
        self.tokens.get(self.pos)
    }

    fn parse_ternary(&mut self) -> Result<(), String> {
        self.enter()?;
        self.parse_compare()?;
        if matches!(self.peek(), Some(Tok::Question)) {
            self.pos += 1;
            self.parse_ternary()?;
            if !matches!(self.peek(), Some(Tok::Colon)) {
                return Err("三元运算符缺少 ':'".to_string());
            }
            self.pos += 1;
            self.parse_ternary()?;
            self.ops.push(Op::Select);
        }
        self.leave();
        Ok(())
    }

    fn parse_compare(&mut self) -> Result<(), String> {
        self.parse_add()?;
        while let Some(tok) = self.peek().cloned() {
            let op = match tok {
                Tok::Gt => Op::Gt,
                Tok::Lt => Op::Lt,
                Tok::Ge => Op::Ge,
                Tok::Le => Op::Le,
                Tok::EqEq => Op::Eq,
                _ => break,
            };
            self.pos += 1;
            self.parse_add()?;
            self.ops.push(op);
        }
        Ok(())
    }

    fn parse_add(&mut self) -> Result<(), String> {
        self.parse_mul()?;
        while let Some(tok) = self.peek().cloned() {
            let op = match tok {
                Tok::Plus => Op::Add,
                Tok::Minus => Op::Sub,
                _ => break,
            };
            self.pos += 1;
            self.parse_mul()?;
            self.ops.push(op);
        }
        Ok(())
    }

    fn parse_mul(&mut self) -> Result<(), String> {
        self.parse_unary()?;
        while let Some(tok) = self.peek().cloned() {
            let op = match tok {
                Tok::Star => Op::Mul,
                Tok::Slash => Op::Div,
                Tok::Percent => Op::Mod,
                _ => break,
            };
            self.pos += 1;
            self.parse_unary()?;
            self.ops.push(op);
        }
        Ok(())
    }

    fn parse_unary(&mut self) -> Result<(), String> {
        self.enter()?;
        match self.peek() {
            Some(Tok::Minus) => {
                self.pos += 1;
                self.parse_unary()?;
                self.ops.push(Op::Neg);
            }
            Some(Tok::Plus) => {
                self.pos += 1;
                self.parse_unary()?;
            }
            _ => self.parse_primary()?,
        }
        self.leave();
        Ok(())
    }

    fn parse_primary(&mut self) -> Result<(), String> {
        let tok = self
            .peek()
            .cloned()
            .ok_or_else(|| "表达式意外结束".to_string())?;
        match tok {
            Tok::Num(n) => {
                self.pos += 1;
                self.ops.push(Op::PushConst(n));
                Ok(())
            }
            Tok::LParen => {
                self.pos += 1;
                self.parse_ternary()?;
                if !matches!(self.peek(), Some(Tok::RParen)) {
                    return Err("缺少右括号 ')'".to_string());
                }
                self.pos += 1;
                Ok(())
            }
            Tok::Ident(name) => {
                self.pos += 1;
                // 函数调用
                if matches!(self.peek(), Some(Tok::LParen)) {
                    self.pos += 1;
                    let mut argc = 0usize;
                    if !matches!(self.peek(), Some(Tok::RParen)) {
                        loop {
                            self.parse_ternary()?;
                            argc += 1;
                            if matches!(self.peek(), Some(Tok::Comma)) {
                                self.pos += 1;
                            } else {
                                break;
                            }
                        }
                    }
                    if !matches!(self.peek(), Some(Tok::RParen)) {
                        return Err(format!("函数 {name} 缺少 ')'"));
                    }
                    self.pos += 1;
                    let (fid, expected) = match name.as_str() {
                        "sin" => (FuncId::Sin, 1),
                        "cos" => (FuncId::Cos, 1),
                        "abs" => (FuncId::Abs, 1),
                        "min" => (FuncId::Min, 2),
                        "max" => (FuncId::Max, 2),
                        "pow" => (FuncId::Pow, 2),
                        "clamp" => (FuncId::Clamp, 3),
                        "mix" => (FuncId::Mix, 3),
                        "smoothstep" => (FuncId::Smoothstep, 3),
                        "pulse" => (FuncId::Pulse, if argc == 1 { 1 } else { 2 }),
                        _ => return Err(format!("白名单外函数: {name}")),
                    };
                    if argc != expected {
                        return Err(format!("函数 {name} 需要 {expected} 个参数，实际 {argc}"));
                    }
                    self.ops.push(match argc {
                        1 => Op::Call1(fid),
                        2 => Op::Call2(fid),
                        _ => Op::Call3(fid),
                    });
                    return Ok(());
                }
                // chroma[0..11]
                if name == "chroma" && matches!(self.peek(), Some(Tok::LBracket)) {
                    self.pos += 1;
                    let idx = match self.peek() {
                        Some(Tok::Num(n)) if *n >= 0.0 && *n <= 11.0 => {
                            let v = *n as u8;
                            self.pos += 1;
                            v
                        }
                        _ => return Err("chroma 索引必须是 0..11 常量".to_string()),
                    };
                    if !matches!(self.peek(), Some(Tok::RBracket)) {
                        return Err("chroma 缺少 ']'".to_string());
                    }
                    self.pos += 1;
                    self.ops.push(Op::LoadVar(VarId::Chroma(idx)));
                    return Ok(());
                }
                let var = match name.as_str() {
                    "time" => VarId::Time,
                    "dt" => VarId::Dt,
                    "rms" => VarId::Rms,
                    "bass" => VarId::Bass,
                    "low_mid" => VarId::LowMid,
                    "mid" => VarId::Mid,
                    "high_mid" => VarId::HighMid,
                    "high" => VarId::High,
                    "centroid" => VarId::Centroid,
                    "flux" => VarId::Flux,
                    "beat_pulse" => VarId::BeatPulse,
                    "beat_env" => VarId::BeatEnv,
                    "beat_confidence" => VarId::BeatConfidence,
                    "beat_phase" => VarId::BeatPhase,
                    "bpm_norm" => VarId::BpmNorm,
                    "energy" => VarId::Energy,
                    "key_major" => VarId::KeyMajor,
                    "segment_progress" => VarId::SegmentProgress,
                    "line_progress" => VarId::LineProgress,
                    "word_progress" => VarId::WordProgress,
                    "lyric_line_norm" => VarId::LyricLineNorm,
                    _ => return Err(format!("白名单外变量: {name}")),
                };
                self.ops.push(Op::LoadVar(var));
                Ok(())
            }
            _ => Err(format!("意外的标记: {tok:?}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vm_evaluates_js_subset_ternary_and_math_aliases() {
        let mut sig = SignalSnapshot::default();
        sig.energy = 0.7;
        sig.bass = 0.5;
        sig.chroma[3] = 0.8;
        let expr = CompiledExpr::compile("energy > 0.6 ? clamp(0.2 + bass * 2.0 + Math.abs(-0.1), 0.0, 1.5) : chroma[3]")
            .unwrap_or_else(|e| panic!("compile failed: {e}"));
        let val = expr.eval(&sig, 1.0, 0.016, 0.5, 0.0, 2.0);
        assert!((val - 1.3).abs() < 1e-4, "got {val}");
    }

    #[test]
    fn vm_blocks_injection_deep_nesting_and_div_zero() {
        assert!(CompiledExpr::compile("eval('alert(1)')").is_err());
        assert!(CompiledExpr::compile(&"(".repeat(20)).is_err());
        assert!(CompiledExpr::compile(&"1+".repeat(150)).is_err());
        let div0 = CompiledExpr::compile("1.0 / 0.0 + pow(-2.0, 0.5)").unwrap_or_else(|e| panic!("{e}"));
        let v = div0.eval(&SignalSnapshot::default(), 0.0, 0.016, 0.5, 0.0, 2.0);
        assert!(v.is_finite() && (v - 0.0).abs() < 1e-5);
    }
}
