//! Preserve native classifier/calendar forms while replacing their obsolete popup
//! unload handshake. The initial about:blank unload listener is discarded
//! during navigation in modern browsers. Results use same-origin postMessage.
use std::sync::LazyLock;

// Newer forms keep the old listener inside a block comment next to the
// active timer. Consume the comment whole, including any example callbacks.
// Older forms still have a live listener and need the popup handshake.
static LISTENER: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(
        r"(?s)/\*.*?\*/|childWindow\.addEventListener\('unload',function\(\)\{.*?\}\s*\);",
    )
    .unwrap()
});
static CALLBACK: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(
        r"(callbackDialog(?:Run)?Classif)\(childWindow\.returnValue, oName, flag, childWindow\.dialogArguments\);",
    ).unwrap()
});
static CALENDAR: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(
        r"callbackDialog\(childWindow\.returnValue,\s*oName,\s*flag,\s*postfix\);",
    )
    .unwrap()
});

// A literal newline in the legacy popup's hash argument breaks the whole
// script. Preserve the actual SQL text and escape just the line separators at
// the HTML boundary. Never replace a KS variable or change the submitted SQL.
fn repair_hash_key(mut html: String) -> String {
    static KEY: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r#"(?s)\bidRequest\s*=\s*js_sha1\s*\(\s*"((?:[^"\\]|\\.)*)"\s*\)"#).unwrap()
    });
    if let Some(s) = KEY.captures(&html).and_then(|c| c.get(1)) {
        let text = s.as_str();
        if text.contains(['\r', '\n', '\u{2028}', '\u{2029}']) {
            let escaped = text.replace('\r', "\\r").replace('\n', "\\n")
                .replace('\u{2028}', "\\u2028").replace('\u{2029}', "\\u2029");
            html.replace_range(s.range(), &escaped);
        }
    }
    html
}

fn sticker_form(mut html: String) -> String {
    // The button already invokes checkField. A nested click inside that
    // validator submits twice. Do not alter independent button handlers.
    static BUTTON: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r#"(?i)<input\b[^>]*\bid\s*=\s*"ok"[^>]*\bonclick\s*=\s*"checkField\(\)\s*&&"#).unwrap()
    });
    static RECURSION: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r#"(?s)function\s+checkField\s*\(\s*\)\s*\{[^{}]*\{[^{}]*\}\s*(document\.getElementById\(\s*"ok"\s*\)\.click\(\);)\s*return\s+true;\s*\}"#).unwrap()
    });
    static EMPTY: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r#"(?i)(<select\b[^>]*\bname\s*=\s*"blank"[^>]*>)\s*</select>"#).unwrap()
    });
    if BUTTON.is_match(&html) {
        if let Some(nested) = RECURSION.captures(&html).and_then(|c| c.get(1)) {
            html.replace_range(nested.range(), "");
        }
        html = html.replacen(r#"onKeyUp="if( window.event.keyCode==13 ) checkField();""#,
            r#"onkeydown="if(event.key=='Enter'||event.keyCode==13){event.preventDefault();document.getElementById('ok').click();}""#, 1);
    }
    if html.contains("print_sticker") && EMPTY.is_match(&html) {
        html = EMPTY.replace(&html,
            r#"$1<option value="">Нет доступных бланков наклейки</option></select>"#).into_owned();
    }
    html
}

pub fn adapt(html: String, object: &str) -> String {
    let html = if object.eq_ignore_ascii_case("sticker") {
        sticker_form(html)
    } else if html.contains("js_sha1") && html.contains("idRequest") {
        repair_hash_key(html)
    } else {
        html
    };
    let html = if matches!(object, "makeVacation" | "newJudAndHoliday") {
        // The native helper replaces an existing hidden input by default.
        // Each removed vacation row must append its OID instead.
        regex::Regex::new(r#"js_addFormHidden\(\s*"nm_deldoc"\s*,\s*numdoc\s*\);"#)
            .unwrap()
            .replace_all(&html, "js_addFormHidden(\"nm_deldoc\",numdoc,false);")
            .into_owned()
    } else {
        html
    };
    let html = if object == "regassessors" {
        // Native row numbers are also submitted field suffixes. Reusing one
        // after deleting a preceding row loses dates and produces duplicates.
        // Keep the counter monotonic and remove a saved row only after the
        // server confirms deletion, so an AJAX error cannot look successful.
        regex::Regex::new(r#"(?s)\$\('\.delvac'\)\.live\('click',\s*function\(\)\{.*?\n\s*\}\);"#)
            .unwrap().replace(&html, |_: &regex::Captures| r#"
            $('.delvac').live('click', function(){
                var button=$(this), oid=button.attr('oid');
                var row=$('#id__regularrow_' + button.attr('id').replace('id__delvac_', ''));
                function removed(){
                    row.remove(); js_redrawZebra(sRegularTrClassName);
                    if (!$('.' + sRegularTrClassName).length) {
                        $('.' + sHaederTrClassName).remove(); bRowHaeder=false;
                    }
                }
                if (!oid) { removed(); return; }
                if (button.attr('disabled')) return;
                button.attr('disabled', 'disabled'); $('#id__save').attr('disabled','disabled');
                $.ajax({url:sURL, type:'GET', data:{mode:5,oid:oid},
                    success:removed,
                    error:function(){alert('Не удалось удалить период. Обновите страницу и повторите попытку.');},
                    complete:function(){
                        button.removeAttr('disabled');
                        if (!$('.delvac[disabled]').length) $('#id__save').removeAttr('disabled');
                    }
                });
            });
"#.to_owned()).into_owned()
    } else {
        html
    };
    // Match one listener before inspecting its callback. A single regex that
    // searches for a classifier callback across arbitrary text can start at a
    // preceding calendar listener and swallow whole JavaScript functions.
    let mut html = if html.contains("childWindow.addEventListener('unload'") {
        LISTENER
        .replace_all(&html, |c: &regex::Captures| {
            if c[0].starts_with("/*") {
                return c[0].to_string();
            }
            if object == "ispravlenieForm" {
                let editor_calendar = c[0].contains("callbackDialog(childWindow.returnValue, oName, inputInnerId, oSelect, oType)");
                let editor_classifier = c[0].contains("callbackDialogClassif(childWindow.returnValue, oName, oInnerId, oSelect, childWindow.dialogArguments)");
                if editor_calendar || editor_classifier {
                    let (kind, call, extra) = if editor_calendar {
                        ("calendar", "callbackDialog(event.data.value, name, input, select, args);", "inputInnerId, oSelect, oType")
                    } else {
                        ("classifier", "args[2] = event.data.changed ? 1 : 0; callbackDialogClassif(event.data.value, name, input, select, args);", "oInnerId, oSelect, vFeatures")
                    };
                    return format!(r#"
                    (function(child, name, input, select, args) {{
                        function receive(event) {{
                            if(event.origin !== location.origin || event.source !== child ||
                                !event.data || event.data.kind !== 'kodeks-{kind}-result') return;
                            window.removeEventListener('message', receive); clearInterval(cleanup);
                            {call}
                        }}
                        window.addEventListener('message', receive);
                        var cleanup=setInterval(function() {{ if(child.closed) {{
                            clearInterval(cleanup); setTimeout(function() {{
                                window.removeEventListener('message', receive);
                            }}, 1000);
                        }} }}, 1000);
                    }})(childWindow, oName, {extra});
                    "#);
                }
            }
            let callback_match = CALLBACK.captures(&c[0]);
            let (kind, callback_name, argument, changed) =
                if let Some(callback_match) = &callback_match {
                    (
                        "classifier",
                        &callback_match[1],
                        "vFeatures",
                        "args[2] = event.data.changed ? 1 : 0;",
                    )
                } else if CALENDAR.is_match(&c[0]) {
                    ("calendar", "callbackDialog", "postfix", "")
                } else {
                    return c[0].to_string();
                };
            format!(
                r#"
        (function(child, name, action, args) {{
            function receive(event) {{
                if (event.origin !== location.origin || event.source !== child ||
                    !event.data || event.data.kind !== 'kodeks-{kind}-result') return;
                window.removeEventListener('message', receive);
                clearInterval(cleanup);
                {changed}
                {callback_name}(event.data.value, name, action, args);
            }}
            window.addEventListener('message', receive);
            var cleanup = setInterval(function() {{
                if (child.closed) {{ clearInterval(cleanup); setTimeout(function() {{
                    window.removeEventListener('message', receive);
                }}, 1000); }}
            }}, 1000);
        }})(childWindow, oName, flag, {argument});
    "#
            )
        })
        .into_owned()
    } else {
        html
    };
    if object == "classifforispr" || object == "ulistforispr" {
        html = html.replace("window.close();", r#"{ if (window.opener) window.opener.postMessage({kind:'kodeks-classifier-result', value:window.returnValue || '', changed:!!(window.dialogArguments && window.dialogArguments[2])}, location.origin); window.close(); }"#);
    }
    if object == "calendar" {
        html = html.replace("window.close();", r#"{ if (window.opener) window.opener.postMessage({kind:'kodeks-calendar-result', value:window.returnValue}, location.origin); window.close(); }"#);
    }
    crate::distribution_html::adapt(html, object)
}
