//! Opt-in specializations. The pure loop tier snapshots locals. The mixed
//! bytecode tier commits each access once and never speculates across calls.
use super::{shared_graph, Expr, Number, Runtime, Stmt, Value};
use crate::ks::compiled::Program;
use std::{cell::RefCell, collections::HashMap, rc::Rc, sync::OnceLock, time::Instant};

#[path = "jit_cursor.rs"]
pub(super) mod cursor;
#[path = "jit_mixed.rs"]
pub(super) mod mixed;
#[path = "jit_native.rs"]
mod native;
#[path = "jit_plan.rs"]
mod plan;
#[path = "jit_switch.rs"]
pub(super) mod switch;
use plan::Plan;

const HOT: u8 = 64;
const MAX_PLANS: usize = 64;
const MAX_ELEMENTS: usize = 65_536;
#[derive(Default)]
pub(super) struct HotLoop(u8);
impl HotLoop {
    #[inline]
    fn ready(&mut self) -> bool {
        if self.0 >= HOT {
            return false;
        }
        self.0 += 1;
        self.0 == HOT && enabled()
    }
    #[inline]
    pub(super) fn source(&mut self, rt: &mut Runtime<'_>, s: &Stmt) -> bool {
        self.ready() && attempt(rt, false, || Plan::source(s))
    }
}
#[derive(Default)]
pub(super) struct BackEdges([(usize, HotLoop); 4]);
impl BackEdges {
    #[inline]
    pub(super) fn bytecode(
        &mut self,
        rt: &mut Runtime<'_>,
        p: &Program,
        first: usize,
        end: usize,
    ) -> bool {
        let (key, counter) = &mut self.0[end % 4];
        if *key != end {
            *key = end;
            *counter = HotLoop::default();
        }
        counter.ready() && attempt(rt, true, || Plan::bytecode(p, first, end))
    }
}

fn enabled() -> bool {
    crate::settings::jit_enabled()
}
fn trace() -> bool {
    static TRACE: OnceLock<bool> = OnceLock::new();
    *TRACE.get_or_init(|| std::env::var("KODEKS_JIT_STATS").is_ok_and(|s| s == "1"))
}
#[derive(Default)]
struct Stats {
    source: usize,
    bytecode: usize,
    compiled: usize,
    hits: usize,
    guards: usize,
    finished: usize,
    switches: usize,
    blocks: usize,
    sql: usize,
    next: usize,
    properties: usize,
    documents: usize,
    branches: usize,
    mixed_ticks: usize,
    cursor: cursor::Counts,
    exits: usize,
    ticks: usize,
    compile_us: u128,
    native_us: u128,
    started: Option<Instant>,
}
// Structural keys include constants, control flow, names, tick costs, and array
// positions. They cannot alias another program after its address is reused.
type Cache = HashMap<(Plan, u32), Option<Rc<native::Native>>>;
thread_local! {
    static CACHE: RefCell<Cache> = RefCell::new(Cache::default());
    static STATS: RefCell<Stats> = RefCell::new(Stats::default());
}
pub(super) fn begin() {
    if trace() {
        STATS.with(|s| {
            s.replace(Stats {
                started: Some(Instant::now()),
                ..Stats::default()
            })
        });
    }
}
pub(super) fn report(steps: usize) {
    if trace() {
        let s = STATS.with(|s| s.take());
        let render_us = s.started.map_or(0, |t| t.elapsed().as_micros());
        let c = &s.cursor;
        eprintln!("KS JIT enabled={} steps={steps} source={} bytecode={} compiled={} hits={} guards={} finished={} switches={} native_ticks={} compile_us={} batch_us={} render_us={render_us} mixed={} blocks={} sql={} next={} properties={} documents={} branches={} mixed_ticks={} exits={} loops={} loop_entries={} loop_iterations={} loop_completed={} loop_ticks={} loop_sql={} loop_next={} loop_doc={} loop_blocks={}",
            enabled() as u8,s.source,s.bytecode,s.compiled,s.hits,s.guards,s.finished,s.switches,s.ticks+s.mixed_ticks+c.ticks,s.compile_us,s.native_us,
            mixed::enabled() as u8,s.blocks,s.sql,s.next,s.properties,s.documents,s.branches,s.mixed_ticks,s.exits,
            crate::settings::loop_jit_enabled() as u8,c.entries,c.iterations,c.completed,c.ticks,c.sql,c.next,c.doc,c.blocks);
    }
}

#[repr(C)]
struct Slot {
    value: i64,
    data: *const i64,
}
struct Frame {
    slots: Vec<Slot>,
    arrays: u32,
    storage: Vec<Box<[i64]>>,
}
impl Frame {
    fn new(map: &HashMap<String, Value>, p: &Plan) -> Option<Self> {
        let mut frame = Self {
            slots: Vec::with_capacity(p.names.len()),
            arrays: 0,
            storage: Vec::new(),
        };
        let mut remaining = MAX_ELEMENTS;
        for (i, name) in p.names.iter().enumerate() {
            let slot = match map.get(name)? {
                Value::Number(Number::Integer(value)) => Slot {
                    value: *value,
                    data: std::ptr::null(),
                },
                Value::Array(object) if !shared_graph::is_shared(object) => {
                    let array = object.try_borrow().ok()?;
                    let Value::Number(Number::Integer(length)) = array.get("length")? else {
                        return None;
                    };
                    let n = usize::try_from(*length).ok()?;
                    remaining = remaining.checked_sub(n)?;
                    let mut data = Vec::with_capacity(n);
                    for k in 0..n {
                        let Value::Number(Number::Integer(v)) = array.get(&k.to_string())? else {
                            return None;
                        };
                        data.push(*v);
                    }
                    frame.arrays |= 1 << i;
                    frame.storage.push(data.into_boxed_slice());
                    Slot {
                        value: *length,
                        data: frame.storage.last()?.as_ptr(),
                    }
                }
                _ => return None,
            };
            frame.slots.push(slot);
        }
        Some(frame)
    }
}
#[inline(never)]
fn attempt(rt: &mut Runtime<'_>, bytecode: bool, plan: impl FnOnce() -> Option<Plan>) -> bool {
    if trace() {
        STATS.with(|s| {
            let mut s = s.borrow_mut();
            if bytecode {
                s.bytecode += 1;
            } else {
                s.source += 1;
            }
        });
    }
    if rt.profile_functions
        || rt.instruction_limit.is_some()
        || !rt.with_objects.is_empty()
        || (rt.scopes.len() == 1 && rt.shared_graph.is_some())
    {
        return false;
    }
    let Some(scope) = rt.scopes.last() else {
        return false;
    };
    if shared_graph::is_shared(scope) {
        return false;
    }
    let Some(p) = plan() else { return false };
    let Ok(mut map) = scope.try_borrow_mut() else {
        return false;
    };
    let Some(mut frame) = Frame::new(&map, &p) else {
        return false;
    };
    let names = p.names.clone();
    let key = (p, frame.arrays);
    CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if cache.len() >= MAX_PLANS && !cache.contains_key(&key) {
            return false;
        }
        let mut hit = true;
        let compiled = cache.entry(key).or_insert_with_key(|(p, arrays)| {
            hit = false;
            let start = Instant::now();
            let code = std::panic::catch_unwind(|| native::compile(p, *arrays))
                .ok()
                .flatten();
            if trace() {
                STATS.with(|s| {
                    let mut s = s.borrow_mut();
                    s.compiled += usize::from(code.is_some());
                    s.compile_us += start.elapsed().as_micros();
                });
            }
            code.map(Rc::new)
        });
        let Some(code) = compiled else { return false };
        let start = Instant::now();
        let initial = rt.steps;
        let done = loop {
            let fuel = 256 - (rt.steps & 255);
            // SAFETY: the structural cache key includes the ordered slots and
            // array mask. All snapshot allocations stay alive across the call.
            let status = unsafe { code.run(frame.slots.as_mut_ptr(), fuel as i64) };
            if status == 0 {
                break false;
            }
            let count = status.unsigned_abs() as usize;
            // Publish only whole iterations. If cancellation is pending,
            // replay this uncommitted pure batch through tick() for the
            // original exception location and the correct finally state.
            let mut checkpoint = fuel;
            while checkpoint <= count {
                if crate::execution::check().is_err() {
                    break;
                }
                checkpoint += 256;
            }
            if checkpoint <= count {
                break false;
            }
            for (i, name) in names.iter().enumerate() {
                if frame.arrays & (1 << i) == 0 {
                    *map.get_mut(name).expect("bound loop local") =
                        Value::integer(frame.slots[i].value);
                }
            }
            rt.steps = rt.steps.saturating_add(count);
            if status > 0 {
                break true;
            }
        };
        if trace() {
            STATS.with(|s| {
                let mut s = s.borrow_mut();
                s.hits += usize::from(hit);
                s.guards += usize::from(!done);
                s.finished += usize::from(done);
                s.ticks += rt.steps - initial;
                s.native_us += start.elapsed().as_micros();
            });
        }
        done
    })
}
