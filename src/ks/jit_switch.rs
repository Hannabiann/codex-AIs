//! Compile only the label comparisons, so case bodies can still call SQL,
//! mutate objects, break, or fall through using normal KS control flow.
use super::{
    enabled, native::Selector, shared_graph, trace, Expr, Number, Program, Runtime, Stmt, Value,
    HOT, MAX_PLANS, STATS,
};
use std::{cell::RefCell, collections::HashMap, time::Instant};

const MAX_CASES: usize = 32;
#[derive(Default)]
struct Site {
    seen: u8,
    code: Option<Selector>,
}
thread_local! {
    static TABLES: RefCell<HashMap<Vec<i64>, Site>> = RefCell::new(HashMap::new());
}

// This encoding is injective, including empty strings and embedded zeros.
// Equality of two KS strings compares their contents, not their addresses.
pub(super) fn packed(text: &str) -> Option<i64> {
    if text.len() > 7 {
        return None;
    }
    let mut bytes = [0u8; 8];
    bytes[..text.len()].copy_from_slice(text.as_bytes());
    bytes[7] = text.len() as u8;
    Some(i64::from_le_bytes(bytes))
}
fn input(value: &Value, strings: bool) -> Option<i64> {
    match value {
        Value::Number(Number::Integer(v)) if !strings => Some(*v),
        Value::Number(Number::Integer(v)) => packed(&v.to_string()),
        Value::String(s) if strings => packed(&s.borrow()),
        _ => None,
    }
}
fn select(keys: &[i64], key: i64) -> Option<usize> {
    if keys.len() < 4 {
        return None;
    }
    TABLES.with(|cell| {
        let mut sites = cell.borrow_mut();
        if !sites.contains_key(keys) {
            if sites.len() >= MAX_PLANS {
                return None;
            }
            sites.insert(keys.to_vec(), Site::default());
        }
        let site = sites.get_mut(keys)?;
        if site.seen < HOT {
            site.seen += 1;
            if site.seen < HOT {
                return None;
            }
            let start = Instant::now();
            site.code = std::panic::catch_unwind(|| Selector::compile(keys))
                .ok()
                .flatten();
            if trace() {
                STATS.with(|s| {
                    let mut s = s.borrow_mut();
                    s.compiled += usize::from(site.code.is_some());
                    s.compile_us += start.elapsed().as_micros();
                });
            }
        }
        Some(site.code.as_ref()?.select(key))
    })
}

// Do not bypass the precise interpreter location on a cancellation or limit.
fn commit(rt: &mut Runtime<'_>, extra: usize) -> Option<()> {
    if (rt.steps & 255) + extra >= 256 && crate::execution::check().is_err() {
        return None;
    }
    rt.steps = rt.steps.saturating_add(extra);
    if trace() {
        STATS.with(|s| {
            let mut s = s.borrow_mut();
            s.switches += 1;
            s.ticks += extra;
        });
    }
    Some(())
}
pub(in crate::ks::runtime) fn local(rt: &Runtime<'_>, name: &str) -> Option<Value> {
    if !enabled() || (rt.scopes.len() == 1 && rt.shared_graph.is_some()) {
        return None;
    }
    let scope = rt.scopes.last()?;
    if shared_graph::is_shared(scope) {
        return None;
    }
    scope.try_borrow().ok()?.get(name).cloned()
}

pub(in crate::ks::runtime) fn source(
    rt: &mut Runtime<'_>,
    value: &Value,
    cases: &[(Option<Expr>, Vec<Stmt>)],
) -> Option<Option<usize>> {
    if !enabled()
        || rt.profile_functions
        || rt.instruction_limit.is_some()
        || !(4..=MAX_CASES + 1).contains(&cases.len())
    {
        return None;
    }
    let strings = matches!(cases.iter().find_map(|(e, _)| e.as_ref())?, Expr::String(_));
    let input = input(value, strings)?;
    let mut keys = [0; MAX_CASES];
    let mut arms = [0; MAX_CASES];
    let mut fallback = None;
    let mut n = 0;
    for (i, (test, _)) in cases.iter().enumerate() {
        let Some(test) = test else {
            fallback = Some(i);
            continue;
        };
        *keys.get_mut(n)? = match test {
            Expr::String(s) if strings => packed(s)?,
            Expr::Number(Number::Integer(x)) if !strings => *x,
            _ => return None,
        };
        arms[n] = i;
        n += 1;
    }
    let selected = select(&keys[..n], input)?;
    commit(rt, (selected + 1).min(n))?;
    Some(arms[..n].get(selected).copied().or(fallback))
}

pub(in crate::ks::runtime) fn bytecode(
    rt: &mut Runtime<'_>,
    p: &Program,
    mut pc: usize,
    value: &Value,
) -> Option<usize> {
    if !enabled() || rt.profile_functions || rt.instruction_limit.is_some() {
        return None;
    }
    let strings = p.instructions.get(pc + 1)?.op == 0x34;
    let input = input(value, strings)?;
    let mut keys = [0; MAX_CASES];
    let mut arms = [0; MAX_CASES + 1];
    let mut n = 0;
    // The native compiler jumps on mismatch past the body to the next test.
    // The local emitter puts all tests first and jumps on match. Both leave
    // the original switch operand on the stack, including at the default arm.
    while n < MAX_CASES {
        let Some([dup, literal, cmp, branch]) = p.instructions.get(pc..pc + 4) else {
            break;
        };
        if dup.op != 0x36 || cmp.op != 0x13 || !matches!(branch.op, 0x1a | 0x1b) {
            break;
        }
        keys[n] = match literal.op {
            0x34 if strings => packed(&literal.text)?,
            3 if !strings => literal.number as i64,
            0x56 if !strings => literal.integer,
            _ => break,
        };
        let dest = p
            .jump(branch.end.checked_add_signed(branch.number as isize)?)
            .ok()?;
        if dest < pc + 4 {
            return None;
        }
        (arms[n], pc) = if branch.op == 0x1a {
            (pc + 4, dest)
        } else {
            (dest, pc + 4)
        };
        n += 1;
    }
    arms[n] = pc;
    let selected = select(&keys[..n], input)?;
    // The interpreter already ticked the first DUP.
    commit(rt, 4 * (selected + 1).min(n) - 1)?;
    Some(arms[selected])
}
