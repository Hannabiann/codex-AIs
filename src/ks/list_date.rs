//! List combines calendar boundaries, but retains independent timestamp tests.
use super::{ConditionDetail, Fault, ListCondition};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Day(i64, i64, i64);

impl Day {
    pub(super) fn new(p: [i64; 7]) -> Self {
        Self(p[0], p[1] + 1, p[2])
    }

    pub(super) fn literal(self) -> String {
        format!("{{d '{:04}-{:02}-{:02}'}}", self.0, self.1, self.2)
    }
}

// Only inclusive comparisons on the same field can replace each other's
// bounds. Strict comparisons and equality remain separate list entries.
pub(super) fn merge(
    conditions: &mut [ListCondition],
    attr: u16,
    col: &str,
    mode: u16,
    day: Day,
) -> bool {
    if !(1..=4).contains(&mode) {
        return false;
    }
    let Some(first) = conditions
        .iter_mut()
        .find(|c| c.attr == attr && c.operation.is_some())
    else {
        return false;
    };
    let ConditionDetail::Calendar {
        mut lower,
        mut upper,
    } = first.detail
    else {
        return false;
    };
    match mode {
        1 => upper = Some(day),
        2 => lower = Some(day),
        // A second range marker alone does not set the opposite bound.
        _ => (),
    }
    let (op, sql) = match (lower, upper) {
        (None, None) => return false,
        (Some(lo), None) => (2, format!("{col} >= {}", lo.literal())),
        (None, Some(hi)) => (1, format!("{col} <= {}", hi.literal())),
        (Some(lo), Some(hi)) if lo == hi => (0, format!("{col} = {}", lo.literal())),
        (Some(lo), Some(hi)) if lo < hi => (
            3,
            format!("({col} >= {} AND {col} <= {})", lo.literal(), hi.literal()),
        ),
        (Some(lo), Some(hi)) => (
            4,
            format!("({col} <= {} OR {col} >= {})", hi.literal(), lo.literal()),
        ),
    };
    first.operation = Some(op);
    first.sql = sql;
    first.detail = if op == 0 {
        ConditionDetail::Plain
    } else {
        ConditionDetail::Calendar { lower, upper }
    };
    true
}

pub(super) fn single(col: &str, literal: &str, mode: u16) -> Result<String, Fault> {
    Ok(match mode {
        0 => format!("{col} = {literal}"),
        1 => format!("{col} <= {literal}"),
        2 => format!("{col} >= {literal}"),
        3 => "OID=0".into(),
        4 => format!("{col} IS NOT NULL"),
        5 => format!("{col} < {literal}"),
        6 => format!("{col} > {literal}"),
        7 => format!("{col} <> {literal}"),
        _ => return Err(Fault::api(7002, "")),
    })
}
