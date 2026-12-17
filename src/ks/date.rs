//! KS local-calendar dates. Local setters return this; UTC setters return zero.
#[derive(Debug, Clone, Copy)]
pub struct Date {
    pub millis: f64,
    // Calendar methods use the original Automation day. Converting a day
    // to Unix milliseconds and back can move it across a rounding boundary.
    ole_day: f64,
    // SQL represents a physically present zero DATE as OLE day zero,
    // but its text differs from a genuine 30 December 1899.
    pub(super) empty_field: bool,
}

/// Keep projected dates compact. DB4 calendar components always produce
/// finite milliseconds, leaving a separate tag for an all-zero field.
/// A missing field is still represented by an empty column vector.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SqlDate(f64);

impl SqlDate {
    pub(super) const EMPTY: Self = Self(f64::NEG_INFINITY);

    pub(super) fn from_parts(parts: [i64; 7]) -> Result<Self, String> {
        Ok(Self(Date::from_parts(parts)?.millis))
    }

    pub(super) fn as_date(self) -> Date {
        if self == Self::EMPTY {
            Date { empty_field: true, ..Date::from_ole(0.0) }
        } else {
            Date::from_millis(self.0)
        }
    }
}
/// Date has no thread-affine resources. A shared cell preserves mutations and
/// aliases; read access takes a copy so comparing a date to itself cannot lock
/// the same mutex twice.
#[derive(Debug)]
pub struct Cell { pub(crate) shared: std::sync::Arc<std::sync::Mutex<Date>> }
pub type Handle = std::rc::Rc<Cell>;
impl Cell {
    pub fn borrow(&self) -> Date { *self.shared.lock().unwrap_or_else(|e|e.into_inner()) }
    pub fn try_borrow(&self) -> Result<Date,()> { self.shared.try_lock().map(|v|*v).map_err(|_|()) }
    pub fn borrow_mut(&self) -> std::sync::MutexGuard<'_,Date> {self.shared.lock().unwrap_or_else(|e|e.into_inner())}
}
impl Date {
    pub fn handle(self) -> Handle { std::rc::Rc::new(Cell { shared: std::sync::Arc::new(std::sync::Mutex::new(self)) }) }
}
const DAY: i64 = 86_400_000;
const OLE_EPOCH: f64 = 25569.0;
pub(super) fn method(name: &str) -> bool {
    if matches!(name, "UTC" | "parse" | "toString" | "toLocaleString" | "toGMTString" | "toUTCString"
        | "getTime" | "valueOf" | "getTimezoneOffset" | "setTime") { return true; }
    if let Some(component) = name.strip_prefix("getUTC").or_else(|| name.strip_prefix("get")) {
        return matches!(component, "FullYear" | "Month" | "Date" | "Day" | "Hours"
            | "Minutes" | "Seconds" | "Milliseconds");
    }
    name.strip_prefix("setUTC").or_else(|| name.strip_prefix("set"))
        .is_some_and(|component| matches!(component, "FullYear" | "Month" | "Date"
            | "Hours" | "Minutes" | "Seconds" | "Milliseconds"))
}
fn days(y: i64, m: i64, d: i64) -> i64 {
    let y = y - if m <= 2 { 1 } else { 0 };
    let era = y.div_euclid(400);
    let yo = y - era * 400;
    let mp = m + if m > 2 { -3 } else { 9 };
    era * 146097 + yo * 365 + yo / 4 - yo / 100 + (153 * mp + 2) / 5 + d - 1 - 719468
}
fn civil(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yo = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let mut y = yo + era * 400;
    let doy = doe - (365 * yo + yo / 4 - yo / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    y += if m <= 2 { 1 } else { 0 };
    (y, m, d)
}
impl Date {
    // KS dates pass through OLE Automation's double precision day value.
    // Keep that rounding, including fractions of a millisecond. Before the
    // OLE epoch, the fractional part is the *absolute* time of day.
    pub(super) fn from_ole(ole: f64) -> Self {
        Self { millis: (ole - OLE_EPOCH) * DAY as f64, ole_day: ole, empty_field: false }
    }
    // DB and KJSON supply milliseconds directly, unlike new Date(number).
    pub(super) fn from_millis(millis: f64) -> Self {
        Self { millis, ole_day: millis / DAY as f64 + OLE_EPOCH, empty_field: false }
    }
    pub(super) fn local_text(&self) -> String {
        if self.empty_field {
            return "00.00.   0".into();
        }
        let [year, month, day, ..] = self.parts();
        format!("{day:02}.{:02}.{year:4}", month + 1)
    }
    pub(super) fn locale_text(&self) -> String {
        // The KS host includes seconds even at midnight. Unlike JavaScript,
        // its format is independent of the browser's requested locale.
        let [year, month, day, hour, minute, second, _] = self.parts();
        format!("{day:02}.{:02}.{year:04} {hour:02}:{minute:02}:{second:02}", month + 1)
    }
    pub(super) fn ole(&self) -> f64 { self.ole_day }

    fn incomplete(text: &str) -> bool {
        let components = text.split(|c: char| c.is_whitespace()
            || matches!(c, '.' | '/' | '-' | ':' | ',' | 'T')).filter(|s| !s.is_empty()).take(3).count();
        components < 3
    }

    pub(super) fn from_field_text(text: &str) -> Result<Self, u32> {
        Self::from_text(text).map_err(|_| if Self::incomplete(text) { 787 } else { 786 })
    }

    /// List.AddCondition consumes three numeric runs in local D/M/Y order.
    /// Underscores are placeholders. The last run may be followed by a
    /// separator, but a fourth run (e.g. a time) is not part of a Date.
    pub(super) fn list_parts(text: &str) -> Option<[i64; 7]> {
        let mut input = text.as_bytes();
        let mut dmy = [0i64; 3];
        for part in &mut dmy {
            let mut digits = 0;
            for _ in 0..10 {
                match input.first().copied() {
                    Some(c @ b'0'..=b'9') => {
                        *part = *part * 10 + i64::from(c - b'0');
                        digits += 1;
                    }
                    Some(b'_') => (),
                    _ => break,
                }
                input = &input[1..];
            }
            if digits == 0 { return None; }
            while input.first().is_some_and(|c| *c != b'_' && !c.is_ascii_digit()) {
                input = &input[1..];
            }
        }
        let [day, month, mut year] = dmy;
        if !input.is_empty() || !(1..=12).contains(&month) || !(1..=31).contains(&day)
            || year > 9999 {
            return None;
        }
        // In K5 the end of the rolling century is the current year.
        if year < 100 {
            let now = Self::now().ok()?.parts()[0];
            year += now / 100 * 100 - if year > now % 100 { 100 } else { 0 };
        }
        let parts = [year, month - 1, day, 0, 0, 0, 0];
        (Self::from_parts(parts).ok()?.parts()[..3] == parts[..3]).then_some(parts)
    }

    pub(super) fn from_script_text(text: &str) -> Result<Self, u32> {
        if Self::incomplete(text) { return Err(787); }
        // The KS parser reads day/month/year, unlike the ISO form accepted by
        // internal import helpers. A year-first ISO date is not a KS calendar.
        if text.trim().as_bytes().get(4) == Some(&b'-') { return Err(786); }
        Self::from_text(text).map_err(|_| 786)
    }
    /// Native UTC takes packed calendar components (signed year/byte fields),
    /// then converts an OLE Automation date to milliseconds. Keep its floating
    /// point rounding; integer millisecond arithmetic gives different results.
    pub fn utc(args: &[i64]) -> Result<f64, &'static str> {
        let year = args[0] as i16 as i64;
        let month = args[1] as i8 as i64;
        let day = args[2] as i8 as i64;
        let hour = args.get(3).copied().unwrap_or(0) as i8 as i64;
        let minute = args.get(4).copied().unwrap_or(0) as i8 as i64;
        let second = args.get(5).copied().unwrap_or(0) as i8 as i64;
        let millis = args.get(6).copied().unwrap_or(0) as i8 as i64;
        if year > 9999 { return Err("year"); }
        if !(0..12).contains(&month) { return Err("month"); }
        let calendar = days(year, month + 1, day);
        if day < 1 || civil(calendar) != (year, month + 1, day) { return Err("day"); }
        if !(0..24).contains(&hour) { return Err("hour"); }
        if !(0..60).contains(&minute) { return Err("minute"); }
        if !(0..60).contains(&second) { return Err("second"); }
        if millis < 0 { return Err("milisecond"); }
        // Native calendar arithmetic truncates signed year divisions toward
        // zero. The normal Date helpers use Euclidean Gregorian arithmetic.
        let calendar = calendar + (year / 4 - year / 100 + year / 400)
            - (year.div_euclid(4) - year.div_euclid(100) + year.div_euclid(400));
        let time = (hour * 3600000 + minute * 60000 + second * 1000 + millis) as f64;
        Ok(((calendar + 25569) as f64 + time / DAY as f64 - 25569.0) * DAY as f64)
    }

    pub fn from_text(text: &str) -> Result<Self, String> {
        let text = text.trim();
        // Registry scripts pass Date.parse strings such as "Oct 01, 2026".
        // Normalize this explicit native format before numeric calendar parsing.
        let words = text
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>();
        // Statistical-card inputs use the native long Russian date format.
        if matches!(words.len(),3|4) && (words.len()==3 || matches!(words[3],"г."|"г")) {
            if let Some(month)=["января","февраля","марта","апреля","мая","июня","июля","августа","сентября","октября","ноября","декабря"].iter().position(|m| words[1].eq_ignore_ascii_case(m)) {
                let day=words[0].trim_matches('"');
                return Self::from_text(&format!("{}.{}.{}",day,month+1,words[2]));
            }
        }
        // The duration calculator clones dates through toUTCString(). Dates
        // internally use local calendar milliseconds, so invert gmt_string's
        // offset after parsing the explicit GMT representation.
        if words.len() == 6 && (words[5].eq_ignore_ascii_case("GMT") || words[5].eq_ignore_ascii_case("UTC")) {
            let month = [
                "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
            ]
            .iter()
            .position(|m| m.eq_ignore_ascii_case(words[2]))
            .ok_or("invalid Date GMT month")?;
            if !["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"]
                .iter()
                .any(|d| d.eq_ignore_ascii_case(words[0]))
            {
                return Err("invalid Date GMT weekday".into());
            }
            let utc = Self::from_text(&format!(
                "{}.{}.{} {}",
                words[1],
                month + 1,
                words[3],
                words[4]
            ))?;
            return Ok(Self::from_ole(utc.ole() - Self::offset()? as f64 / 1440.0));
        }
        if words.len() == 3 {
            if let Some(month) = [
                "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
            ]
            .iter()
            .position(|m| m.eq_ignore_ascii_case(words[0]))
            {
                return Self::from_text(&format!("{}.{}.{}", words[1], month + 1, words[2]));
            }
        }
        let p = text
            .split(|c: char| matches!(c, '.' | '/' | '-' | ':' | ' ' | 'T'))
            .filter(|s| !s.is_empty())
            .map(str::parse::<i64>)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| "invalid Date string")?;
        if !(3..=7).contains(&p.len()) {
            return Err("invalid Date string parts".into());
        }
        let (year, month, day) = if text.as_bytes().get(4) == Some(&b'-') {
            (p[0], p[1], p[2])
        } else {
            (p[2], p[1], p[0])
        };
        let mut parts = [year, month - 1, day, 0, 0, 0, 0];
        parts[3..p.len()].copy_from_slice(&p[3..]);
        let date = Self::from_parts(parts)?;
        date.check_calendar()?;
        if date.parts() != parts {
            return Err("invalid Date calendar string".into());
        }
        Ok(date)
    }
    pub fn gmt_string(&self) -> Result<String, String> {
        self.zone_string("GMT")
    }
    pub(super) fn utc_string(&self) -> Result<String, String> {
        self.zone_string("UTC")
    }
    fn zone_string(&self, zone: &str) -> Result<String, String> {
        let utc = Self::from_ole(self.ole() + Self::offset()? as f64 / 1440.0);
        utc.check_calendar()?;
        let p = utc.parts();
        let weekday =
            ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"][utc.get("getDay")? as usize];
        let month = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ][p[1] as usize];
        Ok(format!(
            "{weekday}, {:02} {month} {} {:02}:{:02}:{:02} {zone}",
            p[2], p[0], p[3], p[4], p[5]
        ))
    }
    pub fn from_parts(p: [i64; 7]) -> Result<Self, String> {
        if p.iter().any(|n| !(-10_000_000..=10_000_000).contains(n)) {
            return Err("Date component range".into());
        }
        let y = p[0] + p[1].div_euclid(12);
        let m = p[1].rem_euclid(12) + 1;
        // Native calendar arithmetic uses truncating signed year divisions.
        let signed_year_adjustment = y / 4 - y / 100 + y / 400
            - (y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400));
        let n = (days(y, m, 1) + signed_year_adjustment) * DAY
                + (p[2] - 1) * DAY
                + p[3] * 3600000
                + p[4] * 60000
                + p[5] * 1000
                + p[6];
        let calendar = n.div_euclid(DAY) as f64 + OLE_EPOCH;
        let fraction = n.rem_euclid(DAY) as f64 / DAY as f64;
        Ok(Self::from_ole(calendar + if calendar < 0.0 { -fraction } else { fraction }))
    }
    /// Stored DB calendar components are validated on Field.Value access.
    /// They must not be normalized like arithmetic performed by Date setters.
    pub(super) fn from_stored_parts(p: [i64; 7]) -> Result<Self, &'static str> {
        if p[0] > 9999 { return Err("year"); }
        if !(0..12).contains(&p[1]) { return Err("month"); }
        if p[2] < 1 || civil(days(p[0], p[1] + 1, p[2])) != (p[0], p[1] + 1, p[2]) {
            return Err("day");
        }
        if !(0..24).contains(&p[3]) { return Err("hour"); }
        if !(0..60).contains(&p[4]) { return Err("minute"); }
        if !(0..60).contains(&p[5]) { return Err("second"); }
        if !(0..1000).contains(&p[6]) { return Err("milisecond"); }
        Self::from_parts(p).map_err(|_| "year")
    }
    pub fn from_number(n: f64) -> Result<Self, String> {
        // Numeric construction does not validate the calendar. mp_jobs uses
        // Date(Number.MAX_value) as an upper-bound sentinel.
        if !n.is_finite() {
            return Err("non-finite Date is not implemented".into());
        }
        // Keep the native operation order: add the epoch in milliseconds
        // before dividing. Dividing first changes the last bits of getTime().
        let rounded = Self::from_ole((n + OLE_EPOCH * DAY as f64) / DAY as f64);
        // Multiplying a maximum finite sentinel back can overflow by rounding.
        Ok(if rounded.millis.is_finite() { rounded } else { Self::from_millis(n) })
    }
    pub(super) fn check_calendar(&self) -> Result<(), String> {
        if !self.valid_calendar() {
            return Err("Date calendar outside supported years 100..9999".into());
        }
        Ok(())
    }
    pub(super) fn valid_calendar(&self) -> bool {
        let ole = self.ole();
        ole.trunc() >= days(100, 1, 1) as f64 + OLE_EPOCH
            && ole <= days(9999, 12, 31) as f64 + OLE_EPOCH
    }
    pub fn parts(&self) -> [i64; 7] {
        let ole = self.ole();
        // Native calendar extraction adds half a millisecond to the OLE day
        // value before splitting it, then truncates the time. Rounding the
        // final millisecond count is different near half-millisecond inputs.
        let ole = ole + (0.5 / DAY as f64).copysign(ole);
        let n = (ole.trunc() as i64).saturating_sub(OLE_EPOCH as i64).saturating_mul(DAY)
            .saturating_add((ole.fract().abs() * DAY as f64) as i64);
        let (y, m, d) = civil(n.div_euclid(DAY));
        let t = n.rem_euclid(DAY);
        [
            y,
            m - 1,
            d,
            t / 3600000,
            t / 60000 % 60,
            t / 1000 % 60,
            t % 1000,
        ]
    }
    pub fn now() -> Result<Self, String> {
        #[cfg(unix)]
        let p = unsafe {
            let t = libc::time(std::ptr::null_mut());
            let mut tm = std::mem::MaybeUninit::<libc::tm>::uninit();
            if libc::localtime_r(&t, tm.as_mut_ptr()).is_null() {
                return Err("Date localtime failed".into());
            }
            let t = tm.assume_init();
            [
                t.tm_year as i64 + 1900,
                t.tm_mon as i64,
                t.tm_mday as i64,
                t.tm_hour as i64,
                t.tm_min as i64,
                t.tm_sec as i64,
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_err(|e| e.to_string())?
                    .subsec_millis() as i64,
            ]
        };
        #[cfg(windows)]
        let p = unsafe {
            #[repr(C)]
            struct SystemTime {
                year: u16,
                month: u16,
                weekday: u16,
                day: u16,
                hour: u16,
                minute: u16,
                second: u16,
                millis: u16,
            }
            #[link(name = "kernel32")]
            extern "system" {
                fn GetLocalTime(t: *mut SystemTime);
            }
            let mut t = std::mem::MaybeUninit::<SystemTime>::uninit();
            GetLocalTime(t.as_mut_ptr());
            let t = t.assume_init();
            [
                t.year as i64,
                t.month as i64 - 1,
                t.day as i64,
                t.hour as i64,
                t.minute as i64,
                t.second as i64,
                t.millis as i64,
            ]
        };
        Self::from_parts(p)
    }
    pub fn offset() -> Result<i64, String> {
        #[cfg(unix)]
        unsafe {
            let t = libc::time(std::ptr::null_mut());
            let mut tm = std::mem::MaybeUninit::<libc::tm>::uninit();
            if libc::localtime_r(&t, tm.as_mut_ptr()).is_null() {
                return Err("timezone lookup failed".into());
            }
            Ok(-(tm.assume_init().tm_gmtoff as i64) / 60)
        }
        #[cfg(windows)]
        unsafe {
            #[repr(C)]
            struct Zone {
                bias: i32,
                standard_name: [u16; 32],
                standard_date: [u16; 8],
                standard_bias: i32,
                daylight_name: [u16; 32],
                daylight_date: [u16; 8],
                daylight_bias: i32,
            }
            #[link(name = "kernel32")]
            extern "system" {
                fn GetTimeZoneInformation(t: *mut Zone) -> u32;
            }
            let mut z = std::mem::MaybeUninit::<Zone>::uninit();
            let state = GetTimeZoneInformation(z.as_mut_ptr());
            if state == u32::MAX {
                return Err("timezone lookup failed".into());
            }
            let z = z.assume_init();
            Ok(z.bias as i64
                + if state == 2 {
                    z.daylight_bias as i64
                } else {
                    0
                })
        }
    }
    pub fn get(&self, name: &str) -> Result<f64, String> {
        if name == "getTime" || name == "valueOf" {
            return Ok(self.millis);
        }
        if name == "getTimezoneOffset" {
            return Ok(Self::offset()? as f64);
        }
        if let Some(n) = name.strip_prefix("getUTC") {
            let utc = Self::from_ole(self.ole() + Self::offset()? as f64 / 1440.0);
            return utc.get(&format!("get{n}"));
        }
        self.check_calendar()?;
        let p = self.parts();
        Ok(match name {
            "getTime" | "valueOf" => self.millis,
            "getFullYear" => p[0] as f64,
            "getMonth" => p[1] as f64,
            "getDate" => p[2] as f64,
            "getHours" => p[3] as f64,
            "getMinutes" => p[4] as f64,
            "getSeconds" => p[5] as f64,
            "getMilliseconds" => p[6] as f64,
            "getDay" => (days(p[0], p[1] + 1, p[2]) + 4).rem_euclid(7) as f64,
            _ => return Err(format!("Date.{name} not implemented")),
        })
    }
    pub fn set(&mut self, name: &str, args: &[f64]) -> Result<(), String> {
        if let Some(n) = name.strip_prefix("setUTC") {
            let offset = Self::offset()? as f64 * 60000.0;
            // The native setters shift OLE days via milliseconds. Replacing
            // this with an addition of fractional days changes rounding.
            let mut utc = Self::from_ole((self.ole() * DAY as f64 + offset) / DAY as f64);
            utc.set(&format!("set{n}"), args)?;
            *self = Self::from_ole((utc.ole() * DAY as f64 - offset) / DAY as f64);
            return Ok(());
        }
        if name == "setTime" {
            if args.len() != 1 {
                return Err("setTime requires one argument".into());
            }
            *self = Self::from_number(args[0])?;
            return Ok(());
        }
        self.check_calendar()?;
        let (start, max) = match name {
            "setFullYear" => (0, 3),
            "setMonth" => (1, 2),
            // Extra setDate arguments are evaluated but ignored by native KS.
            "setDate" => (2, 1),
            "setHours" => (3, 4),
            "setMinutes" => (4, 3),
            "setSeconds" => (5, 2),
            "setMilliseconds" => (6, 1),
            _ => return Err(format!("Date.{name} not implemented")),
        };
        if args.is_empty()
            || args.len() > max
            || args
                .iter()
                .any(|n| !n.is_finite() || n.abs() > 10_000_000.0)
        {
            return Err("invalid Date setter arguments".into());
        }
        let mut p = self.parts();
        for (i, n) in args.iter().enumerate() {
            p[start + i] = n.trunc() as i64;
        }
        *self = Self::from_parts(p)?;
        Ok(())
    }
}
