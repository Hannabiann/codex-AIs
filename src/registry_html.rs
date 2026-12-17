//! Compatibility for browser controls emitted by the registry templates.
//! Leave the KS sources, document data and HTTP parameter names intact.
use std::sync::LazyLock;

/// Explain missing menu targets only when the lookup that failed was for
/// the requested definition itself. A broken reference inside a case is a
/// different error and must still reach the ordinary KS diagnostic handler.
pub(super) fn missing_definition(target: &str, object: &str, error: &str) -> Option<String> {
    if !object.eq_ignore_ascii_case("convertToExcel") {
        return None;
    }
    let (_, query) = target.split_once('?')?;
    let mut args = query.split('&').filter(|s| !s.is_empty());
    if !args.next()?.eq_ignore_ascii_case(object) {
        return None;
    }
    let (key, value) = args.next()?.split_once('=')?;
    if !key.eq_ignore_ascii_case("reestroid")
        || !matches!(args.next(), None | Some("viewtoolbar=1"))
        || args.next().is_some()
    {
        return None;
    }
    let id = value.parse::<u32>().ok()?;
    if id == 0 || error != format!("{object}: KS throw: Record not found ({id})") {
        return None;
    }
    Some(format!(
        r#"<!doctype html><html lang="ru"><meta charset="utf-8">
<title>Не найдено описание реестра</title>
<main style="font:16px/1.5 system-ui,sans-serif;max-width:45em;margin:4em auto;padding:0 1em">
<h1 style="font-size:1.4em">Не найдено описание реестра № {id}</h1>
<p>В подключённых томах нет объекта {id}. Для формирования таблицы требуется описание реестра.</p>
<p>Администратору следует проверить подключение тома генератора и комплект обновления АИС.
При необходимости восстановите описание из проверенного файла .kod с этим номером.</p>
<p><a href="?gen_reestrz&amp;">К списку реестров</a> · <a href="?ispravlenieForm&amp;codex_restore=1">Восстановление для администратора</a></p>
</main></html>"#
    ))
}

// A VirtualText.copyTo(Output()) switches the renderer to bytes even for
// ordinary HTML. Only re-enter the page renderer for forms in the legacy
// encoding. Never decode a document download or a different response type.
pub(super) fn streamed_form(bytes: &[u8], headers: &[(String, String)]) -> Option<String> {
    for (name, value) in headers {
        if name.eq_ignore_ascii_case("content-disposition") && !value.trim().is_empty() {
            return None;
        }
        if name.eq_ignore_ascii_case("content-type") {
            let mut parts = value.split(';');
            if !parts.next()?.trim().eq_ignore_ascii_case("text/html") {
                return None;
            }
            for p in parts {
                if let Some((key, value)) = p.split_once('=') {
                    if key.trim().eq_ignore_ascii_case("charset") {
                        let label = value.trim().trim_matches(['\'', '"']);
                        if encoding_rs::Encoding::for_label(label.as_bytes())?
                            != encoding_rs::WINDOWS_1251
                        {
                            return None;
                        }
                    }
                }
            }
        }
    }
    static UI: LazyLock<regex::bytes::Regex> = LazyLock::new(|| {
        regex::bytes::Regex::new(
            r#"(?-u)id="(?:registrybuttons|filtr|id__form)"|childWindow\.addEventListener\('unload'|window\.returnValue"#,
        )
        .unwrap()
    });
    if !bytes.trim_ascii_start().starts_with(b"<") || !UI.is_match(bytes) {
        return None;
    }
    Some(
        encoding_rs::WINDOWS_1251
            .decode_without_bom_handling_and_without_replacement(bytes)?
            .into_owned(),
    )
}

static SCRIPT: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(?is)<script\b[^>]*>.*?</script\s*>").unwrap());

// Some filter scripts initialize controls before the end of the page. In
// particular, setting the end time must work before the first form submit.
static VALUE_ACCESS: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(concat!(
        r#"(?:\$|\bdocument\.getElementById)\s*\(\s*['"]([A-Za-z_][\w.-]*)['"]\s*\)\s*\.value\b"#,
        // Validators can also iterate a list of control descriptors.
        r#"|\bpage_element\s*:\s*['"]([A-Za-z_][\w.-]*)['"]"#,
    ))
    .unwrap()
});
static ELEMENT: LazyLock<regex::Regex> = LazyLock::new(|| {
    // Skip template strings, comments and text contents. A '>' in a quoted
    // attribute does not end a tag.
    regex::Regex::new(concat!(
        r"(?is)<!--.*?-->|<script\b[^>]*>.*?</script\s*>|",
        r"<style\b[^>]*>.*?</style\s*>|<textarea\b[^>]*>.*?</textarea\s*>|",
        r#"<([a-z][\w:-]*)\b(?:[^"'>]|"[^"]*"|'[^']*')*>"#,
    ))
    .unwrap()
});
static ATTRIBUTE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r#"(?i)\s+([\w:-]+)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>]+))"#).unwrap()
});

fn supply_input_ids(html: &mut String) {
    use std::collections::{HashMap, HashSet};
    let mut pending = HashMap::new();
    for script in SCRIPT.find_iter(html) {
        for name in VALUE_ACCESS.captures_iter(script.as_str()) {
            pending.insert(name.get(1).or_else(|| name.get(2)).unwrap().as_str(), None);
        }
    }
    if pending.is_empty() && !html.contains("_oid") {
        return;
    }
    let mut used = HashSet::new();
    let mut aliases = HashSet::new();
    let mut inputs = HashSet::new();
    let mut planned_inputs = HashSet::new();
    let mut names = HashSet::new();
    for tag in ELEMENT.captures_iter(html) {
        let Some(element) = tag.get(1) else { continue };
        let mut name = "";
        let mut kind = "text";
        let mut id = None;
        for attr in ATTRIBUTE.captures_iter(tag.get(0).unwrap().as_str()) {
            let value = (2..=4).find_map(|i| attr.get(i)).unwrap().as_str();
            if attr[1].eq_ignore_ascii_case("id") {
                id = Some(value);
                used.insert(value);
            } else if attr[1].eq_ignore_ascii_case("name") {
                name = value;
            } else if attr[1].eq_ignore_ascii_case("type") {
                kind = value;
            }
        }
        if name.is_empty() {
            continue;
        }
        if !names.insert(name) {
            used.insert(name);
        }
        if !element.as_str().eq_ignore_ascii_case("input") {
            continue;
        }
        if kind.eq_ignore_ascii_case("text") {
            if id == Some(name) {
                inputs.insert(name);
            } else if id.is_none() {
                if let Some(slot) = pending.get_mut(name) {
                    *slot = Some(element.end());
                    planned_inputs.insert(name);
                }
            }
        } else if id.is_none()
            && kind.eq_ignore_ascii_case("hidden")
            && name.ends_with("_oid")
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_-.".contains(&c))
        {
            // The case search callback addresses the hidden result as
            // $(input.id + "_oid"). Require the matching text input below.
            aliases.insert(name);
            pending.insert(name, Some(element.end()));
        }
    }
    let mut changes = Vec::new();
    for (name, offset) in pending {
        if aliases.contains(name)
            && !name.strip_suffix("_oid").is_some_and(|base| {
                inputs.contains(base) || (planned_inputs.contains(base) && !used.contains(base))
            })
        {
            continue;
        }
        if let Some(pos) = offset.filter(|_| !used.contains(name)) {
            changes.push((pos, format!(r#" id="{name}""#)));
        }
    }
    changes.sort_unstable();
    for (pos, attr) in changes.into_iter().rev() {
        html.insert_str(pos, &attr);
    }
}

// The old DOM allowed a frame lookup by id even if the frame had no name.
static FRAME: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r#"(?i)<iframe\b[^>]*\sid\s*=\s*['"]([\w.-]+)['"]"#).unwrap()
});

static LEGACY_CALL: LazyLock<regex::Regex> = LazyLock::new(|| {
    // Match comments and quoted literals as a whole so disabled snippets,
    // strings in document.write and input data survive unchanged.
    regex::Regex::new(concat!(
        r#"(?s)/\*.*?\*/|//[^\r\n]*|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|"#,
        r#"\x60(?:\\.|[^\x60\\])*\x60|"#,
        r#"\bwindow\.frames\.item\(\s*['"]([\w.-]+)['"]\s*\)\.document\b|"#,
        r#"(\bwindow\.attachEvent\(\s*['"]onload['"]\s*,)|"#,
        r#"(\.(?:elements|options))\(\s*([0-9]+|[a-zA-Z_$][\w$]*)\s*\)|"#,
        r#"\bif\s*\(\s*(childWindow|timerClassif)\s*\)"#,
    ))
    .unwrap()
});

pub(super) fn adapt(mut html: String) -> String {
    let filter = html.contains(r#"id="filtr""#) || html.contains(r#"id="id__form""#);
    if filter {
        supply_input_ids(&mut html);
    }
    // HTMLFormControlsCollection and HTMLOptionsCollection used to be callable.
    let collections = filter && (html.contains(".elements(") || html.contains(".options("));
    let result = html.contains(r#"id="registrybuttons""#) && html.contains(r#"name="reestr""#);
    let toolbar = html.contains("window.frames.item(");
    // Some calendar helpers check for a previous popup and interval before
    // their first assignment. Keep subsequent calls using the same handles.
    // The older helper has no interval and contains a commented example
    // "//var childWindow = ...". Only count actual declarations.
    let declared = |name: &str| {
        html.lines().any(|line| {
            line.trim_start()
                .strip_prefix("var ")
                .and_then(|s| s.trim_start().strip_prefix(name))
                .is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', '\t', '=', ',', ';']))
        })
    };
    let popup = filter
        && html.contains("childWindow = window.open(")
        && (!declared("childWindow")
            || html.contains("timerClassif = setInterval(") && !declared("timerClassif"));
    // KS emits the same initializer on the filter and its result page.
    let load = html.contains("window.attachEvent(") && (result || html.contains(r#"id="filtr""#));
    if toolbar || load || collections || popup {
        let ids: Vec<_> = FRAME
            .captures_iter(&html)
            .map(|m| m[1].to_owned())
            .collect();
        html = SCRIPT
            .replace_all(&html, |capture: &regex::Captures<'_>| {
                LEGACY_CALL
                    .replace_all(&capture[0], |m: &regex::Captures<'_>| {
                        if let Some(id) = m.get(1) {
                            if ids.iter().any(|name| name == id.as_str()) {
                                return format!(
                                    r#"document.getElementById("{}").contentDocument"#,
                                    id.as_str()
                                );
                            }
                        } else if load && m.get(2).is_some() {
                            return "window.addEventListener('load',".to_owned();
                        } else if collections && m.get(3).is_some() {
                            return format!("{}.item({})", &m[3], &m[4]);
                        } else if popup {
                            if let Some(handle) = m.get(5) {
                                let handle = handle.as_str();
                                return format!("if (typeof {handle} !== 'undefined' && {handle})");
                            }
                        }
                        m[0].to_owned()
                    })
                    .into_owned()
            })
            .into_owned();
    }
    if filter && html.contains("js_searchCaseNumByAjaxCommon(") && html.contains("_oid") {
        let picker = include_str!("registry_case.html");
        if let Some(end) = html.rfind("</body>").filter(|_| !html.contains(picker)) {
            html.insert_str(end, picker);
        }
    }
    if result {
        if let Some(end) = html
            .rfind("</body>")
            .filter(|_| !html.contains(include_str!("registry_controls.html")))
        {
            html.insert_str(end, include_str!("registry_controls.html"));
        }
    }
    html
}
