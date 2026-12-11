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
            | Value::RegistryKey(_)
            | Value::RegistryValue(_),
        ) => Err(boxed_scalar::mismatch()),
        Some(value) => Ok(Cow::Owned(value.text())),
    }
}

impl Runtime<'_> {
    pub(super) fn string_match(&mut self, text: &str, values: &[Value]) -> Result<Value, Fault> {
        if matches!(values.first(), Some(Value::Regex(_))) {
            return Err(boxed_scalar::mismatch());
        }
        // Missing/null patterns become an empty string, which the native
        // matcher rejects with its regular-expression error. Extra arguments
        // have already been evaluated and do not change the operation.
        let pattern = argument(values.first())?;
        if pattern.is_empty() {
            return Err(Fault::api(781, "Empty match regular expression"));
        }
        if pattern.len() > 16384 {
            return Err("regex pattern limit".into());
        }
        let re = regex::RegexBuilder::new(&legacy_regex_pattern(&pattern))
            .size_limit(1024 * 1024)
            .dfa_size_limit(1024 * 1024)
            .build()
            .map_err(|e| Fault::api(781, format!("Invalid match regular expression: {e}")))?;
        let Some(captures) = re.captures(text) else {
            return Ok(Value::Null);
        };
        // KS returns captured groups only, without the whole match. An absent
        // optional capture is an empty string (used by mp_CFsPath).
        let count = captures.len().saturating_sub(1);
        let mut map = HashMap::with_capacity(count + 1);
        for i in 0..count {
            self.tick()?;
            map.insert(
                i.to_string(),
                Value::String(captures.get(i + 1).map_or("", |m| m.as_str()).into()),
            );
        }
        map.insert("length".into(), Value::numeric(count as f64));
        Ok(Value::Array(Rc::new(RefCell::new(map))))
    }

    pub(super) fn string_replace(&mut self, text: &str, values: &[Value]) -> Result<Value, Fault> {
        // Native dispatch converts the first two arguments and ignores the rest.
        // The caller has already evaluated every argument, including side effects.
        let needle = argument(values.first())?;
        let replacement = argument(values.get(1))?;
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
            value => Some(argument(value)?),
        };
        let mut map = HashMap::new();
        let mut count = 0;
        let mut add = |part: &str| -> Result<(), Fault> {
            self.tick()?;
            if count >= u32::MAX as usize {
                return Err("KS split array limit".into());
            }
            map.insert(count.to_string(), Value::String(part.into()));
            count += 1;
            Ok(())
        };
        if !text.is_empty() {
            if let Some(Value::Regex(re)) = values.first() {
                for part in re.split(text) {
                    add(part)?;
                }
            } else if let Some(sep) = separator.as_deref().filter(|_| !values.is_empty()) {
                if let Some(pattern) = sep.strip_prefix('$').filter(|s| !s.is_empty()) {
                    if pattern.len() > 16384 {
                        return Err("regex pattern limit".into());
                    }
                    let re = regex::RegexBuilder::new(&legacy_regex_pattern(pattern))
                        .size_limit(1024 * 1024)
                        .build()
                        .map_err(|e| {
                            Fault::api(781, format!("Invalid split regular expression: {e}"))
                        })?;
                    for part in re.split(text) {
                        add(part)?;
                    }
                } else if sep.is_empty() {
                    // Preserve the finite compatibility-server behavior for
                    // empty separators; native split can loop indefinitely.
                    for ch in text.chars() {
                        add(ch.encode_utf8(&mut [0; 4]))?;
                    }
                } else {
                    for part in text.split(sep) {
                        add(part)?;
                    }
                }
            } else {
                add(text)?;
            }
        }
        map.insert("length".into(), Value::numeric(count as f64));
        Ok(Value::Array(Rc::new(RefCell::new(map))))
    }
}
