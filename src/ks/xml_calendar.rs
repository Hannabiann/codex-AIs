//! MSXML calendar datatypes use Automation dates, independently of the KS
//! Date string constructor. In particular, MSXML3 reverses timezone offsets.
use super::*;
use crate::ks::date::Date;

pub(super) fn is_calendar(name: &str) -> bool {
    matches!(name, "date" | "datetime" | "datetime.tz" | "time" | "time.tz")
}
fn digits(text: &str, len: usize) -> Result<i64, Fault> {
    if text.len() != len || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(error("Invalid XML calendar component"));
    }
    text.parse().map_err(error)
}
pub(super) fn parse(name: &str, text: &str, legacy: bool) -> Result<Date, Fault> {
    let mut p = [1899, 11, 30, 0, 0, 0, 0];
    let time = if name.starts_with("date") {
        let (date, time) = text.split_once('T').map_or((text, None), |(d,t)| (d, Some(t)));
        if name == "date" && time.is_some() { return Err(error("Time in an XML date")); }
        let mut parts = date.split('-');
        p[0] = digits(parts.next().unwrap_or(""), 4)?;
        p[1] = parts.next().map(|s| digits(s, 2)).transpose()?.unwrap_or(1) - 1;
        p[2] = parts.next().map(|s| digits(s, 2)).transpose()?.unwrap_or(1);
        if parts.next().is_some() || !(100..=9999).contains(&p[0])
            || !(0..12).contains(&p[1]) || !(1..=31).contains(&p[2]) {
            return Err(error("XML date is out of range"));
        }
        time
    } else { Some(text) };
    let mut offset = 0;
    if let Some(time) = time {
        let (time, zone) = if let Some(t) = time.strip_suffix('Z') { (t, Some("Z")) }
            else if let Some(at) = time.find(['+', '-']) { (&time[..at], Some(&time[at..])) }
            else { (time, None) };
        if let Some(zone) = zone {
            if !name.ends_with(".tz") { return Err(error("Timezone in an unzoned XML date")); }
            if zone != "Z" {
                if zone.len() != 6 || zone.as_bytes()[3] != b':' { return Err(error("Invalid XML timezone")); }
                offset = digits(&zone[1..3], 2)? * 60 + digits(&zone[4..], 2)?;
                if zone.starts_with('-') { offset = -offset; }
                if !legacy { offset = -offset; }
            }
        }
        let mut parts = time.split(':');
        p[3] = digits(parts.next().unwrap_or(""), 2)?;
        p[4] = parts.next().map(|s| digits(s, 2)).transpose()?.unwrap_or(0);
        if let Some(second) = parts.next() {
            let second = if let Some((whole, fraction)) = second.split_once('.') {
                if fraction.is_empty() || !fraction.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(error("Invalid XML fractional second"));
                }
                // Both native generations validate but discard the fraction.
                whole
            } else { second };
            p[5] = digits(second, 2)?;
        }
        if parts.next().is_some() || p[3] > 24 || p[4] > 59 || p[5] > 59
            || (p[3] == 24 && (p[4] != 0 || p[5] != 0)) {
            return Err(error("XML time is out of range"));
        }
    }
    p[4] += offset;
    Date::from_parts(p).map_err(error)
}
pub(super) fn from_variant(value: &Value, date_input: Option<Date>) -> Result<Date, Fault> {
    let date = match value {
        Value::Date(_) => date_input.ok_or_else(|| error("Missing Automation date snapshot"))?,
        Value::Number(Number::Integer(n)) => Date::from_ole(*n as f64),
        Value::Bool(v) => Date::from_ole(if *v { -1.0 } else { 0.0 }),
        // The KS Automation bridge passes reals and non-scalar objects as EMPTY.
        _ => Date::from_ole(0.0),
    };
    date.check_calendar().map_err(error)?;
    Ok(date)
}
pub(super) fn format(name: &str, date: Date) -> String {
    let [y,m,d,h,mi,s,_] = date.parts();
    if name == "date" { format!("{y:04}-{:02}-{d:02}", m + 1) }
    else if name.starts_with("datetime") { format!("{y:04}-{:02}-{d:02}T{h:02}:{mi:02}:{s:02}.000", m + 1) }
    else { format!("{h:02}:{mi:02}:{s:02}.000") }
}
