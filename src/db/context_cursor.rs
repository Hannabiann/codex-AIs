//! Native context cursor choice. The record matcher accepts an empty
//! expression (no hits); an index search must take a term from the stack.
//! Decide at execute time, after binding parameters and opening subqueries.
use super::{Contexts, Db4Engine};
use crate::db::schema::Area;
use crate::ks::sql::{self, BoundPredicate as Bound, Comparison, Predicate as P, Select};
use std::ops::Deref;

const DOCUMENT: u16 = u16::MAX;
// Thresholds are inclusive and refer to the input of an index operation.
const TEXT_MIN: usize = 6;
const STRING_MIN: usize = 10;
const NULL_MIN: usize = 41;

fn field_id(area: &Area, name: &str) -> Option<u16> {
    area.fields.values().find(|f| f.name == name).map(|f| f.id)
}

fn context_field(p: &P, area: &Area) -> Option<u16> {
    match p {
        P::Contains(_) => Some(DOCUMENT),
        P::FieldContains {
            name_alias: true, ..
        } => Some(1),
        P::FieldContains { field, .. } => field_id(area, field),
        P::Not(p) => context_field(p, area),
        _ => None,
    }
}

// The optimizer inverts scalar comparisons but emits a separate NOT
// instruction for a relation such as CONTAINS. That instruction consumes
// the result of the cursor, so an index error can take priority. Terms
// that could not be distributed stay together until the cursor opens.
struct CursorExpr {
    filter: P,
    post_not: bool,
}
fn cursor_expr(p: &P, invert: bool) -> CursorExpr {
    match p {
        P::Not(inner) => cursor_expr(inner, !invert),
        P::And(a, b) | P::Or(a, b) => {
            let a = cursor_expr(a, invert);
            let b = cursor_expr(b, invert);
            let post_not = a.post_not || b.post_not;
            let filter = if post_not || (matches!(p, P::And(..)) != invert) {
                P::And(Box::new(a.filter), Box::new(b.filter))
            } else {
                P::Or(Box::new(a.filter), Box::new(b.filter))
            };
            CursorExpr { filter, post_not }
        }
        _ => {
            let post_not = invert && p.post_cursor_not();
            let filter = if invert && !post_not {
                P::Not(Box::new(p.clone()))
            } else {
                p.clone()
            };
            CursorExpr { filter, post_not }
        }
    }
}

// Distribute OR over AND in the native clause order. Share the leaves and
// limit the total number of references, not just the number of clauses.
// One SQL expression can otherwise cause exponential temporary storage.
type Clauses<'a> = Vec<Vec<&'a P>>;
fn clauses(p: &P) -> Option<Clauses<'_>> {
    const MAX_TERMS: usize = 16_384;
    match p {
        P::And(a, b) => {
            let mut left = clauses(a)?;
            let right = clauses(b)?;
            if left.iter().chain(&right).map(Vec::len).sum::<usize>() > MAX_TERMS {
                return None;
            }
            left.extend(right);
            Some(left)
        }
        P::Or(a, b) => {
            let left = clauses(a)?;
            let right = clauses(b)?;
            let size = left.iter().map(Vec::len).sum::<usize>() * right.len()
                + right.iter().map(Vec::len).sum::<usize>() * left.len();
            if size > MAX_TERMS {
                return None;
            }
            let mut result = Vec::with_capacity(left.len() * right.len());
            for lhs in &left {
                for rhs in &right {
                    result.push(lhs.iter().chain(rhs).copied().collect());
                }
            }
            Some(result)
        }
        _ => Some(vec![vec![p]]),
    }
}

// A list literal is already a single condition. Adjacent OR conditions
// with a common string/target index can share one lookup. OID ranges
// and OID equalities stay separate, even when their results overlap.
#[derive(PartialEq, Eq)]
enum Index {
    Link(u16),
    String(u16),
    Context(u16),
}
fn shared_index(p: &P, area: &Area) -> Option<Index> {
    match p {
        P::Link { field, .. }
        | P::Compare {
            field,
            op: Comparison::Eq,
            ..
        } if field != "OID" => {
            let id = field_id(area, field)?;
            (area.fields[&id].kind == 5).then_some(Index::Link(id))
        }
        P::Text {
            field,
            negated: false,
            ..
        } => field_id(area, field).map(Index::String),
        P::InList {
            arms,
            negated: false,
            ..
        } => {
            let mut arm = arms.as_ref();
            while let P::Or(left, _) = arm {
                arm = left;
            }
            shared_index(arm, area)
        }
        P::Not(_) => None,
        _ => context_field(p, area).map(Index::Context),
    }
}

// The innermost pair of a right-associated OR is simplified before the
// groups are built. Literal locations do not participate in equality.
fn same_key(a: &P, b: &P) -> bool {
    match (a, b) {
        (P::Link { field: f, oid: x }, P::Link { field: g, oid: y }) => f == g && x == y,
        (
            P::IsNull {
                field: f,
                name_alias: s,
                negated: n,
            },
            P::IsNull {
                field: g,
                name_alias: t,
                negated: m,
            },
        ) => f == g && s == t && n == m,
        (
            P::Compare {
                field: f,
                op: x,
                value: v,
                literal: l,
                ..
            },
            P::Compare {
                field: g,
                op: y,
                value: w,
                literal: r,
                ..
            },
        ) => f == g && x == y && v == w && l.kind == r.kind,
        (P::Contains(x), P::Contains(y)) => x == y,
        (
            P::FieldContains {
                field: f,
                text: x,
                name_alias: a,
                comparison: c,
                ..
            },
            P::FieldContains {
                field: g,
                text: y,
                name_alias: b,
                comparison: d,
                ..
            },
        ) => f == g && a == b && c == d && x == y,
        (P::Not(a), P::Not(b)) => same_key(a, b),
        _ => false,
    }
}
struct Group<'a> {
    arms: Vec<&'a P>,
    // A single group can join the other fields of an AND template.
    index: Option<Index>,
    single: bool,
    restrict_next: bool,
    empty: Vec<u16>,
}
impl<'a> Group<'a> {
    fn new(mut arms: Vec<&'a P>, area: &Area) -> Self {
        if let [.., a, b] = arms.as_slice() {
            if same_key(a, b) {
                arms.pop();
            }
        }
        let mut single = true;
        let mut restrict_next = true;
        let mut start = 0;
        let mut empty = Vec::new();
        let mut keep = Vec::new();
        while start < arms.len() {
            let key = shared_index(arms[start], area);
            let mut end = start + 1;
            if key.is_some() {
                while end < arms.len() && shared_index(arms[end], area) == key {
                    end += 1;
                }
            }
            if start != 0 {
                // Without a post-filter a union step exchanges the current
                // and saved restriction buffers.
                single = false;
                restrict_next = !restrict_next;
            }
            let block = &arms[start..end];
            if let Some(Index::Context(field)) = key {
                // Alternatives on one context key share the term stack.
                // An empty alternative contributes no term to that stack.
                if block.iter().all(|p| p.has_empty_context()) {
                    empty.push(field);
                    keep.push(block[0]);
                } else {
                    keep.extend(block.iter().copied().filter(|p| !p.has_empty_context()));
                }
            } else {
                keep.extend_from_slice(block);
            }
            start = end;
        }
        let index = shared_index(keep[0], area);
        Group {
            arms: keep,
            index,
            single,
            restrict_next,
            empty,
        }
    }
    fn filter(&self) -> P {
        fn disjunction(arms: &[&P]) -> P {
            if arms.len() == 1 {
                return arms[0].clone();
            }
            let (a, b) = arms.split_at(arms.len() / 2);
            P::Or(Box::new(disjunction(a)), Box::new(disjunction(b)))
        }
        disjunction(&self.arms)
    }
}

// Inclusive, sorted, non-overlapping ranges. Only OID restrictions run
// on the live-key mask *before* selecting rows of the requested area.
type Ranges = Vec<(u32, u32)>;
fn complement(v: &[(u32, u32)]) -> Ranges {
    let mut out = Vec::new();
    let mut start = 0;
    for &(lo, hi) in v {
        if start < lo {
            out.push((start, lo - 1))
        }
        let Some(next) = hi.checked_add(1) else {
            return out;
        };
        start = next;
    }
    out.push((start, u32::MAX));
    out
}
fn union(a: Ranges, b: Ranges) -> Ranges {
    let mut out: Ranges = Vec::new();
    let (mut a, mut b) = (a.into_iter().peekable(), b.into_iter().peekable());
    while a.peek().is_some() || b.peek().is_some() {
        let (lo, hi) = if b.peek().is_none() || (a.peek().is_some() && a.peek() <= b.peek()) {
            a.next().unwrap()
        } else {
            b.next().unwrap()
        };
        if let Some((_, last)) = out.last_mut() {
            if lo <= last.saturating_add(1) {
                *last = (*last).max(hi);
                continue;
            }
        }
        out.push((lo, hi))
    }
    out
}
fn oid_ranges(b: &Bound) -> Option<Ranges> {
    Some(match b {
        Bound::None => vec![],
        Bound::All => vec![(0, u32::MAX)],
        Bound::Oid(id) => vec![(*id, *id)],
        Bound::OidRange { lower, upper } => vec![(*lower, *upper)],
        Bound::Set {
            attribute: None,
            ids,
        } => ids.iter().map(|&i| (i, i)).collect(),
        Bound::Or(a, b) => union(oid_ranges(a)?, oid_ranges(b)?),
        Bound::And(a, b) => complement(&union(
            complement(&oid_ranges(a)?),
            complement(&oid_ranges(b)?),
        )),
        Bound::Not(inner) => complement(&oid_ranges(inner)?),
        _ => return None,
    })
}

impl<E: Deref<Target = Db4Engine>> Contexts<E> {
    pub(super) fn check_context_cursor(
        &self,
        scope: u32,
        area: &Area,
        p: &P,
    ) -> Result<(), String> {
        let plan = cursor_expr(p, false);
        let Some(terms) = clauses(&plan.filter) else {
            return Err(sql::context_stack_error());
        };
        let groups: Vec<_> = terms
            .into_iter()
            .map(|term| Group::new(term, area))
            .collect();
        // A group with several independent keys starts a new cursor.
        // The clauses to its right have already run and restrict its
        // input. Earlier clauses will be combined with its result.
        for (position, group) in groups.iter().enumerate().rev() {
            for &field in &group.empty {
                let mut before = None;
                let mut nulls = Vec::new();
                let mut from_union = false;
                for (i, g) in groups.iter().enumerate() {
                    if !g.empty.is_empty() {
                        continue;
                    }
                    if !group.single {
                        if i <= position || g.single {
                            continue;
                        }
                        from_union = true;
                    } else if !g.single {
                        if i < position && !g.restrict_next {
                            before = None;
                            nulls.clear();
                            break;
                        }
                        from_union = true;
                    } else if let Some(Index::Context(id)) = g.index {
                        // Equal keys retain their SQL order.
                        if (id, i) > (field, position) {
                            continue;
                        }
                    } else if let [term @ P::IsNull {
                        negated: false,
                        field,
                        ..
                    }] = g.arms.as_slice()
                    {
                        if field != "OID" {
                            nulls.push(*term);
                            continue;
                        }
                    }
                    let filter = g.filter();
                    before = Some(match before {
                        Some(p) => P::And(Box::new(p), Box::new(filter)),
                        None => filter,
                    });
                }
                if self.context_uses_index(scope, area, before, &nulls, from_union, field)? {
                    return Err(sql::context_stack_error());
                }
            }
        }
        if plan.post_not {
            return Err(sql::CURSOR_NOT_TYPE.into());
        }
        Ok(())
    }

    fn context_uses_index(
        &self,
        scope: u32,
        area: &Area,
        filter: Option<P>,
        nulls: &[&P],
        from_union: bool,
        field: u16,
    ) -> Result<bool, String> {
        let threshold = if field == DOCUMENT {
            TEXT_MIN
        } else {
            STRING_MIN
        };
        // A per-volume context operation can only use an existing index.
        // Attribute 1 (the name) can use either the title postings or its
        // string index. With neither, the condition remains a row filter.
        let supports = |tree: &crate::db::mainkey::MainKey| -> Result<bool, String> {
            if matches!(field, 1 | DOCUMENT) && tree.word_index_root()?.is_some() {
                return Ok(true);
            }
            Ok(field != DOCUMENT && tree.has_field_index(area.id, field))
        };
        let p = filter.unwrap_or(P::All);
        let bound = if p.has_context() {
            let mut rows = self.query_select(
                scope,
                &Select {
                    area: area.name.clone(),
                    predicate: p,
                    order: vec![],
                    order_kinds: vec![],
                    distinct: false,
                    projection: crate::ks::host::Projection::new(vec![
                        crate::ks::host::Column::Oid,
                    ]),
                },
            )?;
            rows.sort_unstable();
            rows.dedup();
            Bound::Set {
                attribute: None,
                ids: rows.into(),
            }
        } else {
            p.bind_in(area, Some(&self.root))?
        };
        let ranges = if from_union { None } else { oid_ranges(&bound) };
        let (bound, _) = self.resolve_sql_links(scope, area, &bound)?;
        let mounts = self.mounts(scope)?;
        for (i, mount) in mounts.iter().enumerate().rev() {
            if !mount.schema.areas.contains_key(&area.id)
                || !self.text_index(mount, |tree| supports(tree))?
            {
                continue;
            }
            let newer = &mounts[i + 1..];
            if let Some(ranges) = &ranges {
                // The native key mask is applied before selecting the
                // area. Stop as soon as the cursor would use the index.
                if ranges.is_empty() {
                    return Ok(false);
                }
                let mut start = 0;
                let mut needed = threshold;
                loop {
                    let batch = needed.max(32);
                    let ids =
                        self.text_index(mount, |tree| tree.live_key_prefix(ranges, start, batch))?;
                    let Some(&end) = ids.last() else { break };
                    let full = ids.len() == batch;
                    let count = self.visible_count(newer, ids, needed)?;
                    if count >= needed {
                        return Ok(true);
                    }
                    needed -= count;
                    if !full || end == u32::MAX {
                        break;
                    }
                    start = end + 1;
                }
            } else {
                // A union has already been restricted to the area. With a
                // small intermediate set IS NULL is tested on each record.
                let Some((engine, mut ids)) = self.cursor_candidates(mount, area.id, &bound)?
                else {
                    continue;
                };
                let check = if nulls.is_empty() {
                    threshold
                } else {
                    NULL_MIN
                };
                let count = self.visible_count(newer, ids, check)?;
                if count < threshold {
                    continue;
                }
                if nulls.is_empty() || count < NULL_MIN {
                    return Ok(true);
                }
                let mut narrowed = bound.clone();
                for term in nulls {
                    narrowed = Bound::And(
                        Box::new(narrowed),
                        Box::new(term.bind_in(area, Some(&self.root))?),
                    );
                }
                ids = engine
                    .indexed_volume(&mount.key, area.id, &narrowed)?
                    .unwrap_or_default();
                if self.visible_count(newer, ids, threshold)? >= threshold {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    fn cursor_candidates(
        &self,
        mount: &super::Mount,
        area: u16,
        p: &Bound,
    ) -> Result<Option<(&Db4Engine, Vec<u32>)>, String> {
        for engine in [&*self.engine, &self.extra] {
            if let Some(ids) = engine.indexed_volume(&mount.key, area, p)? {
                return Ok(Some((engine, ids)));
            }
        }
        Ok(None)
    }

    // Release the source reader before asking for another volume. Its
    // MainKey overrides old keys even for tombstones and changed areas.
    fn visible_count(
        &self,
        newer: &[super::Mount],
        ids: Vec<u32>,
        limit: usize,
    ) -> Result<usize, String> {
        if newer.is_empty() {
            return Ok(ids.len().min(limit));
        }
        let mut count = 0;
        for chunk in ids.chunks(128) {
            let mut visible = chunk.to_vec();
            for mount in newer.iter().rev() {
                if visible.is_empty() {
                    break;
                }
                let entries = self.text_index(mount, |tree| tree.lookup_many(&visible))?;
                visible.retain(|id| entries.binary_search_by_key(id, |e| e.oid).is_err());
            }
            count += visible.len();
            if count >= limit {
                break;
            }
        }
        Ok(count.min(limit))
    }
}
