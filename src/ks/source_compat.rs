//! Compatibility fixes and guarded corrections for verified stored KS sources.
//! These affect only the interpreter input; source volumes are never modified.
use std::borrow::Cow;
#[path = "source_fingerprint.rs"]
pub(crate) mod fingerprint;
#[path = "source_mgmt.rs"]
mod maintenance;
#[path = "source_exchange.rs"]
mod exchange;
#[path = "source_eletters.rs"]
mod eletters;
pub(crate) use eletters::received_ids;
pub(crate) use exchange::settings as exchange_settings;
#[path = "source_information.rs"]
mod information;

fn matches_source(source: &str, expected: (usize, [u8; 32])) -> bool {
    source.len() == expected.0 && fingerprint::sha256(source.as_bytes()) == expected.1
}

// Guard the operation being replaced, not unrelated layout around it. A
// duplicated marker is ambiguous and must not silently select the first block.
fn verified_fragment<'a>(source: &'a str, marker: &str, expected: (usize, [u8; 32])) -> Option<&'a str> {
    let mut matches = source.match_indices(marker);
    let (start, _) = matches.next()?;
    if matches.next().is_some() { return None; }
    let body = source.get(start..start.checked_add(expected.0)?)?;
    matches_source(body, expected).then_some(body)
}

const P_IMPORT_ACCESS_ID: (usize, [u8; 32]) = (2283, [
    215,181,187,54,202,243,188,224,119,119,229,47,241,35,17,76,
    52,193,86,50,81,219,212,64,152,17,145,60,89,46,36,110,
]);
pub(crate) fn delete_preview_source(source: &str) -> bool {
    crate::ks_policy::enabled(crate::ks_policy::Shortcut::DeleteTraversal)
        && matches_source(source, DELETE_OBJECT_ID)
}

const DELETE_OBJECT_ID: (usize, [u8; 32]) = (
    32432,
    [
        51, 14, 242, 93, 197, 78, 123, 137, 186, 29, 199, 152, 131, 160, 229, 160, 161, 25, 163,
        177, 239, 176, 226, 103, 190, 145, 123, 247, 91, 135, 248, 192,
    ],
);

const USER_REGISTRATION_ID: (usize, [u8; 32]) = (2315, [
    195, 98, 56, 33, 139, 241, 105, 93, 127, 75, 241, 220, 69, 234, 4, 240,
    3, 26, 98, 244, 54, 42, 76, 87, 145, 245, 86, 122, 102, 21, 234, 93,
]);

const ORIGINAL_DOCUMENT_ID: (usize, [u8; 32]) = (1945, [
    126, 227, 120, 58, 180, 172, 14, 70, 187, 171, 71, 37, 146, 161, 123, 211,
    105, 110, 211, 13, 138, 175, 133, 191, 47, 7, 106, 168, 192, 96, 228, 102,
]);

// The stored registration script checks the application user area, but /users can
// create a login in UserBase alone. Check both before any of the three writes.
// On edit, identify the existing account through the stored employee link;
// the submitted old-login field is not evidence of ownership.
const USERBASE_LOGIN_CHECK: &str = r#"
    if (i_errLog == 0) {
        var __codex_logins = new List("Пользователи", UserBase);
        __codex_logins.AddCondition(UserBase.Struct["Пользователи"]["UserID"].Attr, a_userData[1], 1);
        var __codex_own = null;
        if (i_action == 3 && parseInt(oid_numdoc, 10) > 0) {
            var __codex_link = mp_dosql('SELECT "Наименование" FROM "Пользователи" WHERE "Действующее лицо"=' + parseInt(oid_numdoc, 10));
            if (__codex_link != null && __codex_link.absolute(0)) {
                var __codex_previous = new List("Пользователи", UserBase);
                __codex_previous.AddCondition(UserBase.Struct["Пользователи"]["UserID"].Attr, __codex_link.getString(1), 1);
                if (__codex_previous.Size == 1) {
                    for (var __codex_i in __codex_previous) __codex_own = __codex_previous[__codex_i].NumDoc;
                }
            }
        }
        for (var __codex_i in __codex_logins) {
            if (__codex_logins[__codex_i].NumDoc != __codex_own) { i_errLog = 1; break; }
        }
    }
"#;

pub fn request_source<'a>(name: &str, source: &'a str) -> Cow<'a, str> {
    if name.eq_ignore_ascii_case("infSystem") { return information::adapt(source); }
    if name.eq_ignore_ascii_case("~sendDocsAuto") || name.eq_ignore_ascii_case("~sendDocsAutoGet") {
        return exchange::automatic(name, source);
    }
    if name == "mgmt" { return maintenance::adapt(source); }
    if name == "ispravlenieForm" {
        // Keep the existing access check on the actual uploaded object's area,
        // not merely the area named by its POST. The import itself is stock KS.
        if let Some(body) = verified_fragment(source, "\t\t\tbfIsForm = nDoc.Area == 1002", P_IMPORT_ACCESS_ID) {
            let guard = r###"			if (!g_bfSuperAccess && !checkDisplayArea(nDoc.Area) && nDoc.Area != 900 && nDoc.Area != 901 && nDoc.Area != 1002 && nDoc.Area != 1010) {
                ErrorMess('Редактирование данного объекта ЗАПРЕЩЕНО!');
                return;
            }
"###;
            return Cow::Owned(source.replacen(body, &format!("{guard}{body}"), 1));
        }
        return Cow::Borrowed(source);
    }
    if name.eq_ignore_ascii_case("createnewuser") {
        // The validation block is shared by forms with different layouts.
        // A corrected form already has a different body and runs as stored.
        if let Some(block) = verified_fragment(source,
            "function processingUserData(i_action, oid_numdoc) {", USER_REGISTRATION_ID)
        {
            let at = "\tif (i_errLog == 1) {";
            let fixed = block.replacen(at, &format!("{USERBASE_LOGIN_CHECK}{at}"), 1);
            return Cow::Owned(source.replacen(block, &fixed, 1));
        }
    }
    if name.eq_ignore_ascii_case("getdoc") {
        // Only the old projection with OBJECT in position 9 has this
        // stale ordinal. A different SELECT can legitimately use column 12.
        if let Some(block) = verified_fragment(source,
            "var operator = 'SELECT \"Код исполнителя\"", ORIGINAL_DOCUMENT_ID)
        {
            let fixed = block.replacen("var doc = result.getObject(12);",
                "var doc = result.getObject('OBJECT');", 1);
            return Cow::Owned(source.replacen(block, &fixed, 1));
        }
    }
    Cow::Borrowed(source)
}

pub fn document_source(_oid: u32, attribute: u16, source: &str) -> Cow<'_, str> {
    if attribute == 3 {
        if let Some(source) = exchange::library(source) { return Cow::Owned(source); }
    }
    Cow::Borrowed(source)
}
