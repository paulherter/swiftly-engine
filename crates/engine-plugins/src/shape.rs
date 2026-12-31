//! What a module costs to translate, looked up before it is translated. The translation can not be
//! interrupted, and its time and memory grow with the size of single functions, with their
//! variables, and with variables times branches. The size of the file says little about them.

use wasmparser::{
    FuncValidatorAllocations, MemArg, Operator, Parser, Payload, ValidPayload, Validator,
    WasmFeatures,
};

use crate::Refusal;

/// What the runtime takes too (see `Runtime::new`), and no more.
const FEATURES: WasmFeatures = WasmFeatures::WASM2
    .union(WasmFeatures::TAIL_CALL)
    .union(WasmFeatures::EXTENDED_CONST);

const MAX_CODE: usize = 1 << 20;
const MAX_FUNCTIONS: usize = 5_000;
/// Bytes of one function.
const MAX_FUNCTION: usize = 64 << 10;
/// Variables of one function with its parameters, and of all.
const MAX_LOCALS: usize = 1_000;
const MAX_ALL_LOCALS: usize = 100_000;
const MAX_PARAMS: usize = 50;
/// Branches times variables, of one function and of all.
const MAX_WEIGHT: usize = 400_000;
const MAX_ALL_WEIGHT: usize = 3_000_000;

fn no(why: impl Into<String>) -> Refusal {
    Refusal::Invalid(why.into())
}

/// How many of what a module can declare outside of its functions.
const MAX_TYPES: u32 = 200;
const MAX_IMPORTS: u32 = 2;
const MAX_GLOBALS: u32 = 100;
const MAX_TABLES: u32 = 4;
const MAX_ELEMENTS: u32 = 20;
const MAX_EXPORTS: u32 = 100;
const MAX_DATA: u32 = 100;

pub(crate) fn check(wasm: &[u8]) -> Result<(), Refusal> {
    weigh(wasm).map(|_| ())
}

/// The heaviest function, and all together.
fn weigh(wasm: &[u8]) -> Result<(usize, usize), Refusal> {
    let broken = |e: wasmparser::BinaryReaderError| no(format!("not a WebAssembly module: {e}"));
    let (mut code, mut count, mut all_locals, mut all_weight) = (0, 0, 0_usize, 0_usize);
    let mut heaviest = 0;
    // Bytes the memory always has: what a load asks for within them needs one check, not two.
    let mut sure = 0_u64;
    let mut validator = Validator::new_with_features(FEATURES);
    for part in Parser::new(0).parse_all(wasm) {
        let part = part.map_err(broken)?;
        let few = match &part {
            Payload::TypeSection(r) => r.count() <= MAX_TYPES,
            Payload::ImportSection(r) => r.count() <= MAX_IMPORTS,
            Payload::GlobalSection(r) => r.count() <= MAX_GLOBALS,
            Payload::TableSection(r) => r.count() <= MAX_TABLES,
            Payload::ElementSection(r) => r.count() <= MAX_ELEMENTS,
            Payload::ExportSection(r) => r.count() <= MAX_EXPORTS,
            Payload::DataSection(r) => r.count() <= MAX_DATA,
            Payload::FunctionSection(r) => r.count() as usize <= MAX_FUNCTIONS,
            _ => true,
        };
        if !few {
            return Err(no("too many types, imports, tables or functions"));
        }
        if let Payload::MemorySection(all) = &part {
            for m in all.clone() {
                sure = m.map_err(broken)?.initial.saturating_mul(1 << 16);
            }
        }
        if let Payload::TypeSection(types) = &part {
            for t in types.clone().into_iter_err_on_gc_types() {
                let t = t.map_err(broken)?;
                // One call with many results is two bytes and many values.
                if t.params().len() > MAX_PARAMS || t.results().len() > 1 {
                    return Err(no("a function with too many parameters or results"));
                }
            }
        }
        if let Payload::CodeSectionEntry(body) = &part {
            let size = body.as_bytes().len();
            count += 1;
            code += size;
            if count > MAX_FUNCTIONS || size > MAX_FUNCTION || code > MAX_CODE {
                return Err(no("too many functions, or too large ones"));
            }
        }
        let ValidPayload::Func(func, body) = validator.payload(&part).map_err(broken)? else {
            continue;
        };
        let mut func = func.into_validator(FuncValidatorAllocations::default());
        let mut reader = body.get_locals_reader().map_err(broken)?;
        let mut locals = 0_usize;
        for _ in 0..reader.get_count() {
            let at = reader.original_position();
            let (n, kind) = reader.read().map_err(broken)?;
            locals = locals.saturating_add(n as usize);
            if locals > MAX_LOCALS {
                return Err(no("too many variables"));
            }
            func.define_locals(at, n, kind).map_err(broken)?;
        }
        let (mut branches, mut stack) = (1_usize, 0);
        let mut ops = body.get_operators_reader().map_err(broken)?;
        while !ops.eof() {
            let (op, at) = ops.read_with_offset().map_err(broken)?;
            branches += forks(&op, sure);
            func.op(at, &op).map_err(broken)?;
            // What lies on the stack across a branch is a variable without a name.
            stack = stack.max(func.operand_stack_height() as usize);
        }
        let weight = branches.saturating_mul(locals + stack + MAX_PARAMS);
        all_locals = all_locals.saturating_add(locals);
        all_weight = all_weight.saturating_add(weight);
        heaviest = heaviest.max(weight);
        if all_locals > MAX_ALL_LOCALS {
            return Err(no("too many variables"));
        }
        if weight > MAX_WEIGHT || all_weight > MAX_ALL_WEIGHT {
            return Err(no("too many branches for so many variables"));
        }
    }
    Ok((heaviest, all_weight))
}

/// Branches an instruction becomes. What can fail checks first, and every check is two more.
fn forks(op: &Operator<'_>, sure: u64) -> usize {
    if let Some(m) = memarg(op) {
        return if m.offset.saturating_add(16) <= sure {
            2
        } else {
            4
        };
    }
    match op {
        Operator::BrTable { targets } => targets.len() as usize + 1,
        Operator::Block { .. }
        | Operator::If { .. }
        | Operator::Else
        | Operator::BrIf { .. }
        | Operator::Call { .. } => 1,
        // With a look at the clock and at the fuel.
        Operator::Loop { .. } => 3,
        Operator::I32TruncF32S
        | Operator::I32TruncF32U
        | Operator::I32TruncF64S
        | Operator::I32TruncF64U
        | Operator::I64TruncF32S
        | Operator::I64TruncF32U
        | Operator::I64TruncF64S
        | Operator::I64TruncF64U => 6,
        Operator::CallIndirect { .. }
        | Operator::ReturnCallIndirect { .. }
        | Operator::MemoryCopy { .. }
        | Operator::MemoryFill { .. }
        | Operator::MemoryInit { .. }
        | Operator::TableGrow { .. }
        | Operator::TableFill { .. }
        | Operator::TableCopy { .. }
        | Operator::TableInit { .. } => 8,
        Operator::I32DivS | Operator::I32RemS | Operator::I64DivS | Operator::I64RemS => 4,
        Operator::I32DivU
        | Operator::I32RemU
        | Operator::I64DivU
        | Operator::I64RemU
        | Operator::MemoryGrow { .. }
        | Operator::DataDrop { .. }
        | Operator::TableGet { .. }
        | Operator::TableSet { .. }
        | Operator::ElemDrop { .. }
        | Operator::RefFunc { .. } => 2,
        _ => 0,
    }
}

/// Where a load or a store goes.
fn memarg<'a>(op: &'a Operator<'_>) -> Option<&'a MemArg> {
    match op {
        Operator::I32Load { memarg }
        | Operator::I64Load { memarg }
        | Operator::F32Load { memarg }
        | Operator::F64Load { memarg }
        | Operator::I32Load8S { memarg }
        | Operator::I32Load8U { memarg }
        | Operator::I32Load16S { memarg }
        | Operator::I32Load16U { memarg }
        | Operator::I64Load8S { memarg }
        | Operator::I64Load8U { memarg }
        | Operator::I64Load16S { memarg }
        | Operator::I64Load16U { memarg }
        | Operator::I64Load32S { memarg }
        | Operator::I64Load32U { memarg }
        | Operator::I32Store { memarg }
        | Operator::I64Store { memarg }
        | Operator::F32Store { memarg }
        | Operator::F64Store { memarg }
        | Operator::I32Store8 { memarg }
        | Operator::I32Store16 { memarg }
        | Operator::I64Store8 { memarg }
        | Operator::I64Store16 { memarg }
        | Operator::I64Store32 { memarg }
        | Operator::V128Load { memarg }
        | Operator::V128Load8x8S { memarg }
        | Operator::V128Load8x8U { memarg }
        | Operator::V128Load16x4S { memarg }
        | Operator::V128Load16x4U { memarg }
        | Operator::V128Load32x2S { memarg }
        | Operator::V128Load32x2U { memarg }
        | Operator::V128Load8Splat { memarg }
        | Operator::V128Load16Splat { memarg }
        | Operator::V128Load32Splat { memarg }
        | Operator::V128Load64Splat { memarg }
        | Operator::V128Load32Zero { memarg }
        | Operator::V128Load64Zero { memarg }
        | Operator::V128Store { memarg }
        | Operator::V128Load8Lane { memarg, .. }
        | Operator::V128Load16Lane { memarg, .. }
        | Operator::V128Load32Lane { memarg, .. }
        | Operator::V128Load64Lane { memarg, .. }
        | Operator::V128Store8Lane { memarg, .. }
        | Operator::V128Store16Lane { memarg, .. }
        | Operator::V128Store32Lane { memarg, .. }
        | Operator::V128Store64Lane { memarg, .. } => Some(memarg),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wat(body: &str) -> Vec<u8> {
        wat::parse_str(format!("(module {body})")).unwrap()
    }

    #[test]
    fn what_costs_too_much_to_translate_is_refused_before_it_is() {
        let one = "local.get 0 drop ";
        let func = |inner: &str| wat(&format!("(func (param i32) {inner})"));
        for (what, wasm) in [
            ("a large function", func(&one.repeat(25_000))),
            ("many functions", wat(&"(func)".repeat(5_001))),
            (
                "much code",
                wat(&format!("(func (param i32) {})", one.repeat(20_000)).repeat(20)),
            ),
            (
                "variables",
                func(&format!("(local {})", "i32 ".repeat(1_001))),
            ),
            (
                "variables of all",
                wat(&format!("(func (local {}))", "i32 ".repeat(900)).repeat(130)),
            ),
            (
                "branches",
                func(&format!(
                    "(local {}) {} {}",
                    "i32 ".repeat(900),
                    "loop ".repeat(1_000),
                    "end ".repeat(1_000)
                )),
            ),
            (
                "loads",
                wat(&format!(
                    "(memory 1) (func (param i32) (local {}) {})",
                    "i32 ".repeat(900),
                    "local.get 0 i32.load drop ".repeat(8_000)
                )),
            ),
            (
                "loads far away",
                wat(&format!(
                    "(memory 1) (func (param i32) {})",
                    "local.get 0 v128.load offset=65536 drop ".repeat(2_000)
                )),
            ),
            (
                "conversions",
                func(&"f64.const 1 i32.trunc_f64_s drop ".repeat(1_400)),
            ),
            (
                "divisions with a sign",
                func(&"local.get 0 local.get 0 i32.div_s drop ".repeat(2_000)),
            ),
            (
                "memory filled",
                wat(&format!(
                    "(memory 1) (func (param i32) {})",
                    "local.get 0 local.get 0 local.get 0 memory.fill ".repeat(1_000)
                )),
            ),
            (
                "tables copied",
                wat(&format!(
                    "(table 1 funcref) (func (param i32) {})",
                    "local.get 0 local.get 0 local.get 0 table.copy ".repeat(1_000)
                )),
            ),
            (
                "results",
                wat("(func (result i32 i32) (i32.const 1) (i32.const 2))"),
            ),
            (
                "divisions",
                func(&format!(
                    "(local {}) {}",
                    "i32 ".repeat(900),
                    "local.get 0 i32.const 3 i32.div_u drop ".repeat(220)
                )),
            ),
            (
                "a deep stack",
                func(&format!(
                    "{} {} {}",
                    "local.get 0 ".repeat(900),
                    "local.get 0 br_if 0 ".repeat(440),
                    "drop ".repeat(900)
                )),
            ),
            (
                "types",
                wat(&(0..201)
                    .map(|n| {
                        format!(
                            "(type (func (param {}{})))",
                            "i32 ".repeat(n % 20),
                            "i64 ".repeat(n / 20)
                        )
                    })
                    .collect::<String>()),
            ),
            (
                "imports",
                wat(&"(import \"swiftly\" \"call\" (func))".repeat(3)),
            ),
            ("globals", wat(&"(global i32 (i32.const 1))".repeat(101))),
            ("tables", wat(&"(table 1 funcref)".repeat(5))),
            (
                "data",
                wat(&format!(
                    "(memory 1) {}",
                    "(data (i32.const 1) \"a\")".repeat(101)
                )),
            ),
            (
                "parameters",
                wat(&format!("(func (param {}))", "i32 ".repeat(101))),
            ),
        ] {
            assert!(check(&wasm).is_err(), "{what}");
        }
        assert!(check(&func(&one.repeat(1_000))).is_ok());
        assert!(check(b"MZ").is_err());
    }

    #[test]
    fn our_own_plugins_are_far_below() {
        let dir = std::env::var("PLUGINS_FILES").unwrap_or_else(|_| {
            concat!(env!("CARGO_MANIFEST_DIR"), "/../../plugins/files").to_owned()
        });
        for f in std::fs::read_dir(dir).unwrap() {
            let f = std::fs::read(f.unwrap().path()).unwrap();
            let (heaviest, all) = weigh(&f).unwrap();
            println!("WEIGHT {heaviest} of {MAX_WEIGHT}, {all} of {MAX_ALL_WEIGHT}");
            assert!(f.len() < MAX_CODE / 4);
            assert!(heaviest < MAX_WEIGHT / 2 && all < MAX_ALL_WEIGHT / 2);
        }
    }
}
