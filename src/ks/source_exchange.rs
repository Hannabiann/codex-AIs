//! Guarded adapters for the stored court-exchange forms and library.
use super::matches_source;
use std::borrow::Cow;

pub(super) fn automatic<'a>(name: &str, source: &'a str) -> Cow<'a, str> {
    let sending = name.eq_ignore_ascii_case("~sendDocsAuto");
    let fingerprint = if sending {
        (7302, [183,109,237,24,163,232,56,13,64,134,201,67,32,133,168,190,167,234,90,213,221,165,131,49,197,27,170,126,239,229,194,125])
    } else {
        (2116, [84,32,220,112,132,217,52,143,129,235,228,117,166,190,211,215,10,0,90,150,157,204,211,206,193,227,182,64,211,134,186,127])
    };
    if !matches_source(source, fingerprint) { return Cow::Borrowed(source); }
    // Keep the stock selection, calendar and loop over recipient courts. Scope
    // transport initialization to the current recipient and release temporary
    // files/connections even if a later operation fails.
    let mut result = source.replacen("changer.init();", if sending {
        "try { __codex_ExchangeInit(changer,oidCourt);"
    } else { "try { changer.init();" }, 1);
    result = result.replacen("changer.cleanUp();", "} finally { if (changer.fullPath) changer.cleanUp(); }", 1);
    // The native script waits for asynchronous directory creation. Our init
    // creates the workspace synchronously before returning.
    if !sending { result = result.replacen("Sleep( 1 );", "", 1); }
    if sending {
        result = result.replacen("autosend_court(i, ascSettings, ascAutosendSettings[i]);",
            "__codex_ExchangeAutoCourt(i, ascSettings, ascAutosendSettings[i]);", 1);
        result = result.replacen("sd_logFooter('autosend');",
            "sd_logFooter('autosend'); __codex_ExchangeAutoFinish();", 1);
        // Expose a caught per-court script failure to the host boundary, which
        // records it, continues other recipients, and reports a failed summary.
        result = result.replacen("'*** sendDocsAuto SEND FAILURE' , SEND_LOG_NAME); \n\t\treturn;",
            "'*** sendDocsAuto SEND FAILURE' , SEND_LOG_NAME); \n\t\tthrow;", 1);
    }
    Cow::Owned(result)
}

fn replace_function(text: &mut String, name: &str, next: &str, body: &str) {
    let start = text
        .find(&format!("function {name}"))
        .expect("verified function");
    let end = start
        + text[start..]
            .find(&format!("function {next}"))
            .expect("verified next function");
    text.replace_range(start..end, body);
}
/// The 16-bit packer was retired, leaving the format selector disabled.
/// Only restore this control in its original, commented-out block. All data
/// operations, including creation and joining of a job, run the stored KS.
pub(crate) fn settings(source: &str) -> Cow<'_, str> {
    let mut starts = source.match_indices("/*stComp");
    let Some((start, _)) = starts.next() else { return Cow::Borrowed(source); };
    if starts.next().is_some() { return Cow::Borrowed(source); }
    let Some((body, _)) = source[start..].split_once("*/") else {
        return Cow::Borrowed(source);
    };
    let disabled = &source[start..start + body.len() + 2];
    let canonical = disabled.lines().map(str::trim_end).collect::<Vec<_>>().join("\n");
    if !matches_source(&canonical, (417, [125, 154, 106, 78, 228, 201, 128, 123, 63, 240, 105, 219, 58, 98, 154, 240, 236, 208, 69, 223, 23, 241, 200, 194, 213, 131, 129, 99, 2, 160, 138, 222])) {
        return Cow::Borrowed(source);
    }
    Cow::Owned(source.replacen(disabled, r#"var selectedArx=g_this[NM_ARX+this.position];
            if(selectedArx==null) selectedArx=this.arx;
            {/<tr><td>Формат пакета:</td><td><select name=" %(NM_ARX+this.position) ">
            <option value="7za" %(selectedArx!='packer'?'selected':'') >7z</option>
            <option value="packer" %(selectedArx=='packer'?'selected':'') >pkg (старый формат)</option>
            </select></td></tr>/}"#, 1))
}

pub(super) fn library(source: &str) -> Option<String> {
    if !matches_source(
        source,
        (
            191540,
            [
                19, 194, 100, 103, 192, 172, 170, 81, 100, 246, 203, 82, 181, 112, 117, 55, 118,
                84, 159, 117, 86, 150, 134, 128, 148, 72, 48, 105, 218, 230, 99, 199,
            ],
        ),
    ) {
        return None;
    }
    let mut result = source.to_owned();
    // Transport adapters retain native XML import/link restoration. Network
    // messages are acknowledged only after both steps complete successfully.
    if result.contains("function sd_CMailExchanger_deliver(") {
        replace_function(
            &mut result,
            "sd_CMailExchanger_deliver(",
            "sd_CMailExchanger_get()",
            r#"function sd_CMailExchanger_deliver(to, name, index, count) {
            this.recipient=to;
            return __codex_ExchangeMailSend(to,this.sendId+'>'+index+'>'+count,name);
        }
"#,
        );
        replace_function(
            &mut result,
            "sd_CMailExchanger_get()",
            "sd_CMailExchanger_success()",
            r#"function sd_CMailExchanger_get() { return __codex_sd_getNetwork(this); }
        function __codex_sd_getNetwork(exchanger) {
            exchanger.callback(exchanger.startGetting);
            exchanger.cleanUpSwapDir();
            var input=__codex_ExchangeReceive();
            var total=new sd_CProcessingResult();
            var processed=0;
            for(var i=0;i<input.groups.length;i++) {
                var group=input.groups[i];
                __codex_ExchangeStage(group.token);
                var oids={aOidsNew:[],aOidsOld:[]};
                var result=new sd_CProcessingResult();
                exchanger.callback('Обработка пакета '+group.archive);
                exchanger.processArchive(group.archive,result,oids);
                sd_proccessSavedDocsLinkRestoring(oids,exchanger.settings.settings.nm_advanced_case_no_compare,true,result);
                __codex_ExchangeAck(group.token);
                total.addStats(result);processed++;
            }
            var output={};
            output[P_STARTMESSAGE]='Получено писем/файлов: '+input.received+"\nОбработано пакетов: "+processed+"\nЗарегистрировано объектов: "+total.nSaved+"\nНеполных комплектов (оставлены на сервере): "+input.incomplete;
            return output;
        }
"#,
        );
        replace_function(
            &mut result,
            "sd_CFtpExchanger_deliver(",
            "sd_CFtpExchanger_get()",
            r#"function sd_CFtpExchanger_deliver(folder,name) {
            this.recipient=folder;
            var list=__codex_ExchangeFtpList(folder);
            var target=this.getAcceptableFileName(list);
            target=target.replace(this.arxExtension,name.substring(name.lastIndexOf('_')));
            return __codex_ExchangeFtpSend(folder,name,target);
        }
"#,
        );
        replace_function(
            &mut result,
            "sd_CFtpExchanger_get()",
            "sd_CFtpExchanger_getFromFtp()",
            "function sd_CFtpExchanger_get() { return __codex_sd_getNetwork(this); }\n",
        );
    }
    replace_function(
        &mut result,
        "sd_CExchanger_init (",
        "sd_CExchanger_cleanUp (",
        "function sd_CExchanger_init() { __codex_ExchangeInit(this); }\n",
    );
    // The stored cleanUp method releases both local codecs with
    // Unlink and closes its private workspace with RmDir.
    result = result.replace(
        "/*this.getCourtArx ( _sCourt ) == 'packer' ? this.packer :*/ this.zip",
        "this.getCourtArx(_sCourt)=='packer'?this.packer:this.zip",
    );
    result = result.replace(
        "/*this.getCourtArx ( _sCourt ) == 'packer' ? this.packerExt :*/ this.zipExt",
        "this.getCourtArx(_sCourt)=='packer'?this.packerExt:this.zipExt",
    );
    // The delivery loop must include split archives. The later list call
    // in the stock packer counts complete files, not their individual parts.
    result = result.replacen(
        "dir.list( '*' + this.arxExtension, 1, true )",
        "dir.list('*'+this.arxExtension+'*',1,true)",
        1,
    );
    // An import error must reach the caller before it removes the inbox
    // package. A deliberately skipped existing case still returns false.
    let start = result
        .find("function sd_CExchanger_processArchive (")
        .unwrap();
    let end = start
        + result[start..]
            .find("function sd_CExchanger_proccessReceivedDoc (")
            .unwrap();
    let body = result[start..end].to_owned();
    let fixed = body
        .replace("ascRtn.processed = false;   \n\t\treturn ascRtn;", "ascRtn.processed = false;\n\t\tthrow;")
        .replace("catch ( ... ) {}", "catch (...) { throw; }")
        .replace("ascRtn.nPassed++;   \n\t\t}", "throw;\n\t\t}")
        .replace(
            "catch (...) {   \n\t\treturn false;",
            "catch (...) {\n\t\tthrow;",
        );
    result.replace_range(start..end, &fixed);
    let start = result.find("function sd_saveAttachedToDocFile (").unwrap();
    let end = start
        + result[start..]
            .find("function sd_saveAttachedToDocFile__getBinaryStart (")
            .unwrap();
    let body = result[start..end].replace("catch ( ... ) {}", "catch (...) { throw; }");
    result.replace_range(start..end, &body);
    Some(result)
}
