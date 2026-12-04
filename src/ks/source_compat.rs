//! Compatibility fixes and guarded corrections for verified stored KS sources.
//! These affect only the interpreter input; source volumes are never modified.
use std::borrow::Cow;
#[path = "source_fingerprint.rs"]
mod fingerprint;
#[path = "source_mgmt.rs"]
mod maintenance;
#[path = "source_archive.rs"]
mod archive;
#[path = "source_exchange.rs"]
mod exchange;
#[path = "source_information.rs"]
mod information;
#[path = "source_sticker.rs"]
mod sticker;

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
pub(crate) fn delete_preview_source(source: &str) -> bool { matches_source(source, DELETE_OBJECT_ID) }

const REPOSITORY_LOOKUP_ID: (usize, [u8; 32]) = (
    283,
    [220, 77, 132, 205, 106, 108, 21, 194, 0, 22, 61, 5, 156, 24, 156, 233,
     122, 158, 10, 123, 75, 0, 235, 112, 179, 15, 10, 52, 144, 228, 168, 176],
);
fn repository_lookup(source: &str) -> Option<&str> {
    let start = source.find("function lRegDoc_getBasicPath(")?;
    let body = source.get(start..start + REPOSITORY_LOOKUP_ID.0)?;
    matches_source(body, REPOSITORY_LOOKUP_ID).then_some(body)
}
const READ_ONLY_REPOSITORY_LOOKUP: &str = r#"function lRegDoc_getBasicPath( sFullYear , sNumberMonth ){#
    var sVd = mp_getCurrentVdName();
    var sOrigin = MP_REG_KODWEB_ROOT;
    if (!mp_isEmptyStr(sVd)) {
        var sKeyName = mp_getRegKeyNameByVdName(sVd);
        if (!sKeyName) throw MP_EXCEPTION_INVALID_ARG;
        sOrigin += '\' + sKeyName;
    }
    var sPath = 'Настройки\Файловое хранилище\' + sFullYear + '\' + sNumberMonth;
    if (RegistryRoot.OpenKey(sOrigin + '\' + sPath) == null) return null;
    var oRegistry = new mp_CReg(sPath, sVd);
    return oRegistry.getValue(REG_DOC_BASICPATH_NAME);
}#
"#;
const DELETE_OBJECT_ID: (usize, [u8; 32]) = (
    32432,
    [
        51, 14, 242, 93, 197, 78, 123, 137, 186, 29, 199, 152, 131, 160, 229, 160, 161, 25, 163,
        177, 239, 176, 226, 103, 190, 145, 123, 247, 91, 135, 248, 192,
    ],
);
const DELETE_LINK_SCAN: &str = "    for (var i in struct) {  \n        var areanum = struct[i];  \n        for (var j in areanum) {  \n            var field = areanum[j];  \n            if ( field.Type == 5 && (flong == 1 || field.Link == area) ) {  \n";
const SELECTED_DELETE_LINKS: &str = "    var __codex_fields = __codex_LinkFields(struct, area, flong == 1);\n    for (var i = 0; i < __codex_fields.length; i++) {\n        var areanum = __codex_fields[i][0];\n        {\n            var field = __codex_fields[i][1];\n            if (true) {\n";

const REGISTRY_LIBRARY_ID: (usize, [u8; 32]) = (
    74065,
    [
        170, 124, 26, 255, 64, 134, 92, 242, 93, 22, 200, 248, 150, 164, 250, 191, 151, 43, 102,
        58, 105, 33, 248, 216, 95, 193, 9, 115, 166, 108, 168, 117,
    ],
);

const USER_REGISTRATION_ID: (usize, [u8; 32]) = (
    104945,
    [
        68, 121, 250, 23, 13, 91, 230, 89, 128, 32, 7, 19, 87, 94, 74, 74, 123, 73, 230, 35, 82,
        24, 47, 38, 167, 174, 236, 21, 18, 71, 173, 110,
    ],
);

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
    if name.eq_ignore_ascii_case("sticker") { return sticker::adapt(source); }
    if name.eq_ignore_ascii_case("infSystem") { return information::adapt(source); }
    if name.eq_ignore_ascii_case("senddocs") { return exchange::request(source); }
    if name.eq_ignore_ascii_case("~sendDocsAuto") || name.eq_ignore_ascii_case("~sendDocsAutoGet") {
        return exchange::automatic(name, source);
    }
    if name == "mgmt" { return maintenance::adapt(source); }
    if name == "arx" { return archive::adapt(source); }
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
    if name == "createnewuser" && matches_source(source, USER_REGISTRATION_ID) {
        return Cow::Owned(source.replacen(
            "\tif (i_errLog == 1) {",
            &format!("{USERBASE_LOGIN_CHECK}\tif (i_errLog == 1) {{"),
            1,
        ));
    }
    // This getdoc source retains ordinal 12 from an older fixed projection;
    // its current SELECT has OBJECT at position 9, before client attributes.
    // Resolve by the explicit column name so variable Word fields cannot shift it.
    if name.eq_ignore_ascii_case("getdoc")
        && source.contains("var operator = 'SELECT \"Код исполнителя\",\"Код системы\",\"Идентификатор\",\"Год\",\"Редакция\",\"Работник\",\"Блокировка\",\"Последняя редакция\",OBJECT';")
        && source.contains("var doc = result.getObject(12);") {
        return Cow::Owned(source.replace("var doc = result.getObject(12);", "var doc = result.getObject('OBJECT');"));
    }
    // The preview uses a stable, batched reverse index and iterative DFS.
    // The write branch retains the stored SQL and deletion handlers.
    if name == "DeleteObject" && matches_source(source, DELETE_OBJECT_ID) {
        return Cow::Owned(source.replacen(DELETE_LINK_SCAN, SELECTED_DELETE_LINKS, 1).replace(
            "deleteDoc(nDoc, deleteobj, mShindler, 1);",
            "var __codex_preview = __codex_DeletePreview(nDoc, deleteobj != '0', flong == 1, false);\n        if (__codex_preview != null) mShindler = __codex_preview;\n        else deleteDoc(nDoc, deleteobj, mShindler, 1);",
        ).replacen("__codex_DeletePreview(nDoc, deleteobj != '0', flong == 1, false)",
            "__codex_DeletePreview(nDoc, deleteobj != '0', flong == 1, true)", 1));
    }
    Cow::Borrowed(source)
}





pub fn document_source(oid: u32, attribute: u16, source: &str) -> Cow<'_, str> {
    if attribute == 3 {
        if let Some(source) = exchange::library(source) { return Cow::Owned(source); }
    }
    // mp_CReg creates its origin even for a read. For a missing year/month,
    // native kodweb creates empty keys, reads no BasicPath, and falls back to
    // FileDocPath. Keep that lookup/fallback without a configuration write.
    // Existing monthly settings still use the native value conversion.
    if oid == 730099378 && attribute == 3 {
        if let Some(body) = repository_lookup(source) {
            return Cow::Owned(source.replacen(body, READ_ONLY_REPOSITORY_LOOKUP, 1));
        }
    }
    // Direct HTML is our portable output path; an empty header has no first
    // cell whose width could be normalized. Keep all nested registry work.
    if oid == 730099386 && attribute == 3 && matches_source(source, REGISTRY_LIBRARY_ID) {
        return Cow::Owned(source.replacen(
            "if (g_mode.isDirectHTML && (this.widthabsolute",
            "if (g_mode.isDirectHTML && this.arrayCells.length > 0 && (this.widthabsolute",
            1,
        ));
    }
    Cow::Borrowed(source)
}
