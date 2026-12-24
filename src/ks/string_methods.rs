//! String host arguments follow KS conversion rules, not JavaScript coercion.
use super::*;
use std::borrow::Cow;

pub(super) fn argument(value: Option<&Value>) -> Result<Cow<'_, str>, Fault> {
    match value {
        None | Some(Value::Null) => Ok(Cow::Borrowed("")),
        Some(Value::String(s)) => Ok(Cow::Owned(s.to_string())),
        Some(value) if class::name(value).is_some() => Ok(Cow::Owned(value.text())),
        Some(
            Value::Object(_)
            | Value::Array(_)
            | Value::Arguments(_)
            | Value::Mail(_)
            | Value::RegistryKey(_)
            | Value::RegistryValue(_),
        ) => Err(boxed_scalar::mismatch()),
        Some(value) => Ok(Cow::Owned(value.text())),
    }
}

// The String API reports failed argument conversions with an empty errText.
// The exception itself still converts to the standard KS type error message.
pub(super) fn string_arg_text(value: Option<&Value>) -> Result<Cow<'_, str>, Fault> {
    argument(value).map_err(|_| Fault::api(7002, ""))
}

pub(super) fn uppercase(text: &str) -> String {
    // Micro sign has no uppercase equivalent in CP1251.
    if text.contains('µ') {
        let mut out = String::with_capacity(text.len());
        for ch in text.chars() {
            if ch == 'µ' {
                out.push(ch);
            } else {
                out.extend(ch.to_uppercase());
            }
        }
        out
    } else {
        text.to_uppercase()
    }
}

const MAX_STRING_BYTES: usize = 4 * 1024 * 1024;

fn append(out: &mut String, text: &str) -> Result<(), Fault> {
    if out.len().saturating_add(text.len()) > MAX_STRING_BYTES {
        return Err("KS string limit".into());
    }
    out.push_str(text);
    Ok(())
}

// KS recognizes the argument number as a signed decimal prefix, but consumes
// only digits 0..8 when advancing over a positive marker. Thus %10 becomes
// %9, while %9 becomes %89. Preserve this distinction for chained calls.
fn argument_number(tail: &str) -> i32 {
    let text = tail.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '\x0b');
    let digits = text.strip_prefix('+').unwrap_or(text);
    digits.bytes().take_while(u8::is_ascii_digit).fold(0i32, |n, d| {
        n.saturating_mul(10).saturating_add(i32::from(d - b'0'))
    })
}

impl Runtime<'_> {
    pub(super) fn string_arg(&mut self, mut text: &str, args: &[Value]) -> Result<Value, Fault> {
        let value = string_arg_text(args.first())?;
        let mut out = String::with_capacity(text.len().min(MAX_STRING_BYTES));
        while let Some((prefix, tail)) = text.split_once('%') {
            self.tick()?;
            append(&mut out, prefix)?;
            let n = argument_number(tail);
            if n == 0 {
                // An unrecognized escape quotes exactly one following character.
                let width = tail.chars().next().map_or(0, char::len_utf8);
                append(&mut out, "%")?;
                append(&mut out, &tail[..width])?;
                text = &tail[width..];
            } else {
                if n == 1 {
                    append(&mut out, &value)?;
                } else {
                    append(&mut out, "%")?;
                    append(&mut out, &(n - 1).to_string())?;
                }
                text = tail.trim_start_matches(|ch| matches!(ch, '0'..='8'));
            }
        }
        append(&mut out, text)?;
        Ok(Value::String(out.into()))
    }

    pub(super) fn string_translate(&mut self, text: &str, args: &[Value]) -> Result<Value, Fault> {
        let from = string_arg_text(args.first())?;
        let to = string_arg_text(args.get(1))?;
        // Use character positions so Cyrillic occupies one KS slot. The first
        // occurrence wins, and an unmapped source position deletes the symbol.
        let mut table = HashMap::new();
        let mut replacements = to.chars();
        for ch in from.chars() {
            table.entry(ch).or_insert(replacements.next());
        }
        let mut out = String::with_capacity(text.len().min(MAX_STRING_BYTES));
        for (index, ch) in text.chars().enumerate() {
            if index % 4096 == 0 {
                self.tick()?;
            }
            if let Some(next) = table.get(&ch).copied().unwrap_or(Some(ch)) {
                append(&mut out, next.encode_utf8(&mut [0; 4]))?;
            }
        }
        Ok(Value::String(out.into()))
    }

    // Non-strict comparison between distinct KS objects requests a scalar
    // from each operand. A user-defined toString can run arbitrary KS. Do not
    // invoke it for identity tests, or when the other operand is undefined.
    pub(super) fn object_comparison(&mut self, a: &Value, b: &Value) -> Result<Option<bool>, Fault> {
        fn needs_conversion(v: &Value) -> bool {
            match v {
                Value::Array(_) => true,
                Value::Object(o) => web_request::host_object(v)
                    || o.borrow().contains_key("\0constructor") || object_slots::tracked(&o.borrow()),
                Value::ReadOnlyObject(_) => web_request::host_object(v),
                _ => false,
            }
        }
        let (left, right) = (needs_conversion(a), needs_conversion(b));
        if !left && !right { return Ok(None); }
        if equal(a,b) { return Ok(Some(true)); }
        let first = if left { Value::String(self.required_text(a)?.into()) } else { a.clone() };
        let second = if right { Value::String(self.required_text(b)?.into()) } else { b.clone() };
        Ok(Some(field_equal(&first, &second)))
    }

    // KS distinguishes a failed conversion from an empty string. An object's
    // conversion method may call KS again, so hold no map borrows over invoke.
    pub(super) fn concatenation_text(&mut self, value: &Value) -> Result<Option<String>, Fault> {
        match value {
            Value::Array(_) | Value::Database(_) | Value::Definition(_) | Value::List(_) | Value::Mail(_) | Value::Paths(_) => return Ok(None),
            Value::InetAddr(addr) => return Ok(Some(addr.first())),
            _ if web_request::host_object(value) => return Ok(None),
            Value::ReadOnlyObject(o) if record_list::is_condition(o) => return Ok(None),
            Value::Native(n) if matches!(n.as_str(), "method.unbound" | "Shell") => return Ok(None),
            Value::ReadOnlyObject(o) if shell_host::kind(o).is_some() => return Ok(None),
            Value::Object(o) if class::name(value).is_none() => {
                if let Some(method) = Self::property(o, "toString")? {
                    // An explicitly assigned non-function (even null) shadows
                    // the native method. Dispatch it just like o.toString().
                    let result = match method {
                        Value::Function(f) =>
                            self.invoke_values(f, &[], Some(value.clone()), "toString".into())?,
                        other => self.call_host(other, Vec::new(), Some(value.clone()), "toString".into())?,
                    };
                    return Ok(match result {
                        Value::String(s) => Some(s.to_string()),
                        _ => None,
                    });
                }
                let map = o.borrow();
                if !map.contains_key("\0typename") || map.contains_key("\0constructor")
                    || matches!(map.get("\0typename"), Some(Value::String(n)) if n.borrow().as_str() == "Connection")
                {
                    return Ok(None);
                }
            }
            _ => {}
        }
        Ok(Some(value.text()))
    }

    pub(super) fn required_text(&mut self, value: &Value) -> Result<String, Fault> {
        self.concatenation_text(value)?
            .ok_or_else(boxed_scalar::mismatch)
    }

    pub(super) fn array_join(&mut self, owner: Object, args: &[Value]) -> Result<Value, Fault> {
        let sep = match args.first() {
            Some(v) => self.required_text(v)?,
            None => String::new(),
        };
        let map = owner.borrow();
        let len = map["length"].number()? as usize;
        let mut present: Vec<_> = map
            .iter()
            .filter_map(|(key, value)| array_index(key, len).map(|i| (i, value.clone())))
            .collect();
        drop(map);
        present.sort_unstable_by_key(|(i, _)| *i);
        let mut out = String::new();
        let mut append = |count: usize, item: &str| -> Result<(), Fault> {
            let size = count
                .checked_mul(sep.len())
                .and_then(|n| n.checked_add(item.len()))
                .and_then(|n| n.checked_add(out.len()));
            if size.is_none_or(|n| n > 4 * 1024 * 1024) {
                return Err("KS string limit".into());
            }
            if !sep.is_empty() && count != 0 {
                if count == 1 {
                    out.push_str(&sep);
                } else {
                    out.push_str(&sep.repeat(count));
                }
            }
            out.push_str(item);
            Ok(())
        };
        // A hole or null contributes an empty slot. An unconvertible object
        // is omitted altogether, including its separator.
        let (mut skipped, mut separators) = (0, 0);
        for (i, value) in present {
            self.tick()?;
            let Some(text) = self.concatenation_text(&value)? else {
                skipped += 1;
                continue;
            };
            append(i - skipped - separators, &text)?;
            separators = i - skipped;
        }
        append((len - skipped).saturating_sub(1 + separators), "")?;
        Ok(Value::String(out.into()))
    }

    pub(super) fn string_match(&mut self, text: &str, values: &[Value]) -> Result<Value, Fault> {
        if matches!(values.first(), Some(Value::Regex(_))) {
            return Err(Fault::api(7002, ""));
        }
        let pattern = string_arg_text(values.first())?;
        let Some(groups) = self.with_string_pattern(&pattern, |_, re| re.groups(text))? else {
            return Ok(Value::Null);
        };
        // Only capturing groups are returned. An unmatched group is "".
        let count = groups.len();
        let mut map = HashMap::with_capacity(count + 1);
        for (i, span) in groups.into_iter().enumerate() {
            self.tick()?;
            map.insert(i.to_string(), Value::String(text[span.start..span.end].into()));
        }
        map.insert("length".into(), Value::numeric(count as f64));
        Ok(Value::Array(Rc::new(RefCell::new(map))))
    }

    pub(super) fn string_replace(&mut self, text: &str, values: &[Value]) -> Result<Value, Fault> {
        // Native dispatch converts the first two arguments and ignores the rest.
        // The caller has already evaluated every argument, including side effects.
        let needle = string_arg_text(values.first())?;
        let replacement = string_arg_text(values.get(1))?;
        if needle.is_empty() {
            // Native replace does not advance for an empty pattern. Retain the
            // explicit failure instead of reproducing that nonterminating loop.
            return Err("String.replace cannot advance with an empty pattern".into());
        }
        let count = text.matches(needle.as_ref()).count();
        let size = text
            .len()
            .checked_sub(count * needle.len())
            .and_then(|n| {
                replacement
                    .len()
                    .checked_mul(count)
                    .and_then(|extra| n.checked_add(extra))
            })
            .filter(|n| *n <= 4 * 1024 * 1024)
            .ok_or("KS string limit")?;
        let mut out = String::with_capacity(size);
        let mut end = 0;
        for (i, _) in text.match_indices(needle.as_ref()) {
            self.tick()?;
            out.push_str(&text[end..i]);
            out.push_str(&replacement);
            end = i + needle.len();
        }
        out.push_str(&text[end..]);
        Ok(Value::String(out.into()))
    }

    pub(super) fn string_split(&mut self, text: &str, values: &[Value]) -> Result<Value, Fault> {
        // KS has no JavaScript-style limit argument. Validate the separator even
        // for an empty receiver; ordinary objects must throw KS7002 in that case.
        let separator = match values.first() {
            Some(Value::Regex(_)) => None,
            value => Some(string_arg_text(value)?),
        };
        let mut map = HashMap::new();
        let mut count = 0;
        let mut add = |rt: &mut Self, part: &str| -> Result<(), Fault> {
            rt.tick()?;
            if count >= u32::MAX as usize {
                return Err("KS split array limit".into());
            }
            map.insert(count.to_string(), Value::String(part.into()));
            count += 1;
            Ok(())
        };
        if !text.is_empty() {
            if let Some(Value::Regex(re)) = values.first() {
                for part in re.inner.split(text) {
                    add(self, part)?;
                }
            } else if let Some(sep) = separator.as_deref().filter(|_| !values.is_empty()) {
                if let Some(pattern) = sep.strip_prefix('$') {
                    self.with_string_pattern(pattern, |rt, re| re.split(text, |s| add(rt, s)))?;
                } else if sep.is_empty() {
                    // Preserve the finite compatibility-server behavior for
                    // empty separators; native split can loop indefinitely.
                    for ch in text.chars() {
                        add(self, ch.encode_utf8(&mut [0; 4]))?;
                    }
                } else {
                    for part in text.split(sep) {
                        add(self, part)?;
                    }
                }
            } else {
                add(self, text)?;
            }
        }
        map.insert("length".into(), Value::numeric(count as f64));
        Ok(Value::Array(Rc::new(RefCell::new(map))))
    }
}
