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

const P_IMPORT_ID: (usize, [u8; 32]) = (2283, [
    215,181,187,54,202,243,188,224,119,119,229,47,241,35,17,76,
    52,193,86,50,81,219,212,64,152,17,145,60,89,46,36,110,
]);
const P_TEXT_SIZE_ID: (usize, [u8; 32]) = (139, [
    110,161,17,39,186,74,163,45,67,242,94,196,250,188,120,207,
    119,59,198,173,155,174,251,78,132,75,76,215,166,109,200,155,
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

fn statistics_helpers(source: &str) -> Option<&str> {
    let start = source.find("function getJudOfSost(sost){")?;
    let candidate = source.get(start..start + STATISTICS_JUDGES_ID.0)?;
    matches_source(candidate, STATISTICS_JUDGES_ID).then_some(candidate)
}

const ISSUED_WRITS_ID: (usize, [u8; 32]) = (
    1188,
    [
        254, 61, 218, 15, 188, 223, 95, 125, 103, 97, 253, 54, 43, 114, 53, 248, 157, 180, 160, 20,
        156, 191, 57, 250, 105, 132, 177, 19, 148, 80, 230, 155,
    ],
);

const REGISTRY_LIBRARY_ID: (usize, [u8; 32]) = (
    74065,
    [
        170, 124, 26, 255, 64, 134, 92, 242, 93, 22, 200, 248, 150, 164, 250, 191, 151, 43, 102,
        58, 105, 33, 248, 216, 95, 193, 9, 115, 166, 108, 168, 117,
    ],
);

const DISTRIBUTION_ID: (usize, [u8; 32]) = (
    26907,
    [
        123, 73, 96, 120, 233, 0, 195, 163, 76, 140, 24, 182, 28, 21, 75, 82, 146, 225, 21, 37, 72,
        209, 53, 39, 86, 242, 159, 85, 164, 165, 131, 104,
    ],
);

const STATISTICS_JUDGES_ID: (usize, [u8; 32]) = (
    1705,
    [
        97, 24, 99, 187, 5, 29, 23, 46, 253, 137, 120, 111, 114, 157, 254, 130, 73, 68, 81, 184,
        68, 187, 88, 211, 242, 163, 229, 56, 248, 72, 236, 216,
    ],
);

const HISTORICAL_STATISTICS_JUDGES: &str = r#"
function getJudOfSost(sost){
    var judges=lStat_getJudgeOfStaff(sost,"1","no_act");
    return judges && judges.length ? judges : [1];
}
function getJudOfKol(kol){
    var judges=lStat_getJudgeOfKoll(kol,"1",null,true);
    return judges && judges.length ? judges : [1];
}
"#;

const DISTRIBUTION_CATEGORIES_ID: (usize, [u8; 32]) = (
    38567,
    [
        119, 200, 221, 48, 118, 239, 159, 248, 249, 200, 87, 27, 60, 206, 246, 46, 209, 100, 165,
        27, 136, 57, 3, 198, 33, 80, 227, 253, 91, 74, 233, 95,
    ],
);

const RESTORE_KP_ID: (usize, [u8; 32]) = (
    14302,
    [
        184, 24, 249, 122, 216, 101, 252, 140, 168, 206, 166, 55, 77, 160, 237, 127, 250, 123, 68,
        9, 41, 207, 158, 174, 109, 218, 110, 3, 137, 137, 116, 19,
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
    if name.eq_ignore_ascii_case("nMovement") { return information::movement(source); }
    if name.eq_ignore_ascii_case("senddocs") { return exchange::request(source); }
    if name.eq_ignore_ascii_case("~sendDocsAuto") || name.eq_ignore_ascii_case("~sendDocsAutoGet") {
        return exchange::automatic(name, source);
    }
    if name == "mgmt" { return maintenance::adapt(source); }
    if name == "arx" { return archive::adapt(source); }
    // Stored anshlag 52571 contains a semicolon before this function's body.
    // Its native bytecode executes that body; correct only this verified source.
    if name == "anshlag" && matches_source(source, (106160, [153, 94, 29, 88, 8, 129, 155, 92, 167, 92, 210, 153, 32, 250, 168, 7, 123, 138, 177, 18, 168, 178, 121, 113, 98, 45, 97, 19, 49, 60, 121, 109])) {
        return Cow::Owned(source
            .replacen("function xml_docforAnshlag();{", "function xml_docforAnshlag(){", 1)
            // This native comparison orders case links by their displayed names,
            // not by OID. The later stable time sort keeps that order for ties.
            .replacen("var aCase\t=\ta.Attr", "var aCase = '' + a.Attr", 1)
            .replacen("var bCase\t=\tb.Attr", "var bCase = '' + b.Attr", 1));
    }

    // Bound the SQL materialization to the requested P-area page.
    if name == "createNewObject"
        && matches_source(
            source,
            (
                22664,
                [
                    90, 193, 165, 193, 167, 30, 81, 235, 166, 199, 164, 51, 144, 228, 157, 217,
                    225, 40, 118, 228, 2, 212, 74, 229, 136, 139, 222, 1, 28, 239, 125, 41,
                ],
            ),
        )
    {
        return Cow::Owned(
            source
                .replacen(
                    "mp_dosql (req)",
                    "__codex_PAreaPage(Base, req, count, parseInt(nelem,10))",
                    1,
                ),
        );
    }
    if name == "ispravlenieForm" {
        let mut fixed = Cow::Borrowed(source);
        // These operation bodies are identical in builds 8679 and 9057; their
        // surrounding forms differ. Keep the exact write-path fingerprint.
        if let Some(body) = verified_fragment(source, "\t\t\tbfIsForm = nDoc.Area == 1002", P_IMPORT_ID) {
            let mut imported = source.replacen(body,
            r###"			if (!g_bfSuperAccess && !checkDisplayArea(nDoc.Area) && nDoc.Area != 900 && nDoc.Area != 901 && nDoc.Area != 1002 && nDoc.Area != 1010) {
                ErrorMess('Редактирование данного объекта ЗАПРЕЩЕНО!');
                return;
            }
            __codex_ImportKod(nDoc, writeVol);"###,
            1);
            // A comparison page opened before 0.25.1 may still be submitted.
            // Respect its selected fields, but no longer inject a browser version
            // check or generate the custom comparison page for ordinary editing.
            imported = imported.replacen("var value = this['a' + deffield.Attr];", r#"if (codex_p_merge == '1' && this['codex_pick_a' + deffield.Attr] != 'draft') continue;
                var value = this['a' + deffield.Attr];
                if (codex_p_merge == '1' && this['codex_absent_a' + deffield.Attr] == '1') value = null;"#, 1);
            fixed = Cow::Owned(imported);
        }
        // This form displays byte counts, not formatted text. Counting the
        // decoded text stream also supports embedded objects and old style tables
        // without invoking the HTML/RTF renderer or rewriting their metadata.
        if let Some(body) = verified_fragment(&fixed, "for(i in fld){", P_TEXT_SIZE_ID) {
            fixed = Cow::Owned(fixed.replacen(body, "tVal += __codex_TextFieldSize(fld);\n", 1));
        }
        return fixed;
    }
    if name == "createnewuser" && matches_source(source, USER_REGISTRATION_ID) {
        return Cow::Owned(source.replacen(
            "\tif (i_errLog == 1) {",
            &format!("{USERBASE_LOGIN_CHECK}\tif (i_errLog == 1) {{"),
            1,
        ));
    }
    if name == "restorekp" && matches_source(source, RESTORE_KP_ID) {
        return Cow::Owned(source.replace(
            "mp_dosql ( sGetJudOids )",
            "__codex_DistributionJudges( sGetJudOids )",
        ));
    }
    // Match the native category editor's historical classifier membership.
    if name == "raspredkategory" && matches_source(source, DISTRIBUTION_CATEGORIES_ID) {
        let mut updated = source
            .replace(
                "mp_dosql( sReqJudes )",
                "__codex_DistributionJudges( sReqJudes )",
            )
            .replace("mp_dosql (txtReq)", "__codex_DistributionJudges(txtReq)");
        for name in ["updateSostavsKategory", "createArrayOfCheckedKategory"] {
            if let Some(start) = updated.find(&format!("function {name}(")) {
                let end = updated[start + 1..]
                    .find("\nfunction ")
                    .map_or(updated.len(), |n| start + 1 + n);
                let function = updated[start..end].replace(
                    "mp_dosql ( sQuery_2 )",
                    "__codex_DistributionJudges( sQuery_2 )",
                );
                updated.replace_range(start..end, &function);
            }
        }
        return Cow::Owned(updated);
    }
    // This getdoc source retains ordinal 12 from an older fixed projection;
    // its current SELECT has OBJECT at position 9, before client attributes.
    // Resolve by the explicit column name so variable Word fields cannot shift it.
    if name.eq_ignore_ascii_case("getdoc")
        && source.contains("var operator = 'SELECT \"Код исполнителя\",\"Код системы\",\"Идентификатор\",\"Год\",\"Редакция\",\"Работник\",\"Блокировка\",\"Последняя редакция\",OBJECT';")
        && source.contains("var doc = result.getObject(12);") {
        return Cow::Owned(source.replace("var doc = result.getObject(12);", "var doc = result.getObject('OBJECT');"));
    }
    if name.eq_ignore_ascii_case("getdelo") && source.contains("SELECT * FROM \"Дело\"") {
        return Cow::Owned(source.replace(
            "SELECT * FROM \"Дело\"",
            r#"SELECT OID,"Предмет спора","Номер аж","Номер в ФАС","Номер в ВАС РФ","Наименование (1; Ndela)","Категория спора (13; Kspk5)","Коллегия" FROM "Дело""#,
        ));
    }
    // The Word client reads these six named columns. Keep the RTF as a DB4
    // stream so its binary contents never pass through a text conversion.
    if name.eq_ignore_ascii_case("getblank") && source.contains("SELECT * FROM \"Бланки\"") {
        return Cow::Owned(source.replace(
            "SELECT * FROM \"Бланки\"",
            "SELECT OID,\"Наименование\",\"Тип\",\"Номер\",\"Содержание\",\"Данные\" FROM \"Бланки\"",
        ).replace(
            "(new Document(parseInt(result.getInt('Тип')))).NumDoc",
            "((new Document(parseInt(result.getInt('Тип')))).NumDoc || 0)",
        ));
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
    // Native 1АС includes former judges in staff/college filters. The stored
    // 1.12 source instead limits these helpers to the current work section.
    // Use the supplied libStatistic helpers' explicit historical mode, whose
    // complete judge sets and report cells match the native full-data controls.
    // Match the version and both exact helper bodies; never modify the volumes.
    if name == "StatOtchet221"
        && source.contains("version = \"Версия 1.12 от 22.07.2024\";")
        && statistics_helpers(source).is_some()
    {
        return Cow::Owned(source.replacen(
            statistics_helpers(source).unwrap(),
            HISTORICAL_STATISTICS_JUDGES,
            1,
        ));
    }
    // The working compiled script has no extra ')' in its third-instance arm.
    // As above, repair only this exact vendor source, never arbitrary syntax.
    if name == "particular_reg" && matches_source(source, DISTRIBUTION_ID) {
        return Cow::Owned(source.replacen(
            "mp_addItem ( aOutData, doc.Attr(\"Номер в ФАС\") ) );",
            "mp_addItem ( aOutData, doc.Attr(\"Номер в ФАС\") );",
            1,
        ));
    }
    Cow::Borrowed(source)
}

#[cfg(test)]
mod fragment_tests {
    use super::*;

    #[test]
    fn operation_guard_ignores_surrounding_layout_but_rejects_changes_and_ambiguity() {
        let block = "operation();\ncommit();";
        let identity = (block.len(), fingerprint::sha256(block.as_bytes()));
        for source in [block.to_owned(), format!("// оформление\n{block}\n// footer")] {
            assert_eq!(verified_fragment(&source, "operation();", identity), Some(block));
        }
        assert!(verified_fragment("operation();\ncommit(1);", "operation();", identity).is_none());
        assert!(verified_fragment("operation();", "operation();", identity).is_none());
        assert!(verified_fragment(&format!("{block}\n{block}"), "operation();", identity).is_none());
        assert!(verified_fragment("other();", "operation();", identity).is_none());
    }

    #[test]
    #[ignore = "requires UTF-8 vendor forms listed in KODEKS_COMPAT_FORMS"]
    fn p_area_adapters_match_supplied_form_revisions() {
        let paths = std::env::var_os("KODEKS_COMPAT_FORMS").expect("Set KODEKS_COMPAT_FORMS");
        let paths: Vec<_> = std::env::split_paths(&paths).collect();
        assert!(!paths.is_empty());
        for path in paths {
            let source = std::fs::read_to_string(&path).unwrap();
            for text in [source.clone(), format!("// changed page layout\n{source}\n")] {
                let adapted = request_source("ispravlenieForm", &text);
                assert_eq!(adapted.matches("__codex_ImportKod(nDoc, writeVol)").count(), 1, "{}", path.display());
                assert_eq!(adapted.matches("__codex_TextFieldSize(fld)").count(), 1);
                crate::ks::parser::parse(&adapted).unwrap();
            }
            let altered = source.replacen("\t\t\tnDoc.Unlock();", "\t\t\tnDoc.Unlock( );", 1);
            assert_ne!(source, altered);
            let adapted = request_source("ispravlenieForm", &altered);
            assert!(!adapted.contains("__codex_ImportKod(nDoc, writeVol)"));
            assert!(adapted.contains("__codex_TextFieldSize(fld)"));
        }
    }
}

#[cfg(test)]
mod court_totals_tests {
    use super::*;
    #[test]
    fn percentages_use_integer_division_but_averages_keep_fractions() {
        let source = "var aCount=[0,0,0,0,0,0,290,123]; var percent=aCount[ 7 ] * 100 / aCount[ 6 ]; var average=123.0/290; if(percent!=42 || average<=0.424 || average>=0.425) throw 'wrong arithmetic';";
        let ast = crate::ks::parser::parse(source).unwrap();
        let mut runtime = crate::ks::runtime::Runtime::new("/test");
        runtime.render(&ast).unwrap();
        assert!(matches!(request_source("checkStatCard3", source), Cow::Borrowed(_)),
            "arithmetic must work without source rewriting");
    }
}

pub fn document_source(oid: u32, attribute: u16, source: &str) -> Cow<'_, str> {
    if attribute == 3 {
        if let Some(source) = exchange::library(source) { return Cow::Owned(source); }
    }
    // This native registry wrapper stringifies booleans as True/False.
    // Preserve explicit string values and the interpreter's existing HTML/JS
    // formatting; change only the verified registry serialization function.
    if attribute == 3 {
        if let Some(start) = source.find("function mp_CReg_setValue (") {
            if let Some(body) = source.get(start..start + 548) {
                if matches_source(body, (548, [121,244,83,141,41,53,163,115,137,122,224,49,122,57,145,60,236,25,9,182,134,78,127,193,137,156,150,206,57,164,187,170])) {
                    let fixed = body.replacen("Value\t=\t''+Value;", "Value = typeof(Value) == 'boolean' ? (Value ? 'True' : 'False') : ''+Value;", 1);
                    return Cow::Owned(source.replacen(body, &fixed, 1));
                }
            }
        }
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
    // The native server executes the compiled attribute 9 of this registry
    // successfully (full-data control 2026-10-01). Its saved source puts the
    // closing brace of globalPreRequestFunc inside the trailing line comment.
    // Require the complete source to match, so a changed vendor script is not
    // silently rewritten. Only restore that function boundary.
    if oid == 705000262 && attribute == 9 && matches_source(source, ISSUED_WRITS_ID) {
        return Cow::Owned(source.replacen(
            "// ИЛ/ИЛ - дубликат }\n",
            "// ИЛ/ИЛ - дубликат\n}\n",
            1,
        ));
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
