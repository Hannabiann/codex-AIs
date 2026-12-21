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

pub fn adapt(html: String) -> String {
    // Match one listener before inspecting its callback. A single regex that
    // searches for a classifier callback across arbitrary text can start at a
    // preceding calendar listener and swallow whole JavaScript functions.
    let mut html = if html.contains("childWindow.addEventListener('unload'") {
        LISTENER
        .replace_all(&html, |c: &regex::Captures| {
            if c[0].starts_with("/*") {
                return c[0].to_string();
            }
            {
                let editor_calendar = c[0].contains("callbackDialog(childWindow.returnValue, oName, inputInnerId, oSelect, oType)");
                let editor_classifier = c[0].contains("callbackDialogClassif(childWindow.returnValue, oName, oInnerId, oSelect, childWindow.dialogArguments)");
                if editor_calendar || editor_classifier {
                    let (call, extra) = if editor_calendar {
                        ("callbackDialog(event.data.value, name, input, select, args);", "inputInnerId, oSelect, oType")
                    } else {
                        ("args[2] = event.data.changed ? 1 : 0; callbackDialogClassif(event.data.value, name, input, select, args);", "oInnerId, oSelect, vFeatures")
                    };
                    return format!(r#"
                    (function(child, name, input, select, args) {{
                        function receive(event) {{
                            if(event.origin !== location.origin || event.source !== child ||
                                !event.data || event.data.kind !== 'kodeks-dialog-result') return;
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
            let (callback_name, argument, changed) =
                if let Some(callback_match) = &callback_match {
                    (
                        &callback_match[1],
                        "vFeatures",
                        "args[2] = event.data.changed ? 1 : 0;",
                    )
                } else if CALENDAR.is_match(&c[0]) {
                    ("callbackDialog", "postfix", "")
                } else {
                    return c[0].to_string();
                };
            format!(
                r#"
        (function(child, name, action, args) {{
            function receive(event) {{
                if (event.origin !== location.origin || event.source !== child ||
                    !event.data || event.data.kind !== 'kodeks-dialog-result') return;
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
    // Only a popup supporting the window.returnValue protocol needs a
    // sender. The parent checks the same origin and exact source window.
    if html.contains("window.returnValue") && html.contains("window.close();") {
        html = html.replace("window.close();", r#"{ if (window.opener) window.opener.postMessage({kind:'kodeks-dialog-result', value:window.returnValue, changed:!!(window.dialogArguments && window.dialogArguments[2])}, location.origin); window.close(); }"#);
    }
    crate::distribution_html::adapt(html)
}
