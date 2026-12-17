//! Local adapters for verified maintenance fragments (stored revision 65069).
use super::matches_source;
use std::borrow::Cow;

// Use the same multipart protocol as the stock file picker. Keep the
// generated KS URL and the import callback in the stored form. Only the
// identifier returned for this upload is submitted, never a client path.
const PICK_ARCHIVE: &str = r#"
var input = document.getElementById("filedir"),
    button = document.getElementById("loadintodatabase"),
    info = document.getElementById("loadinfo");
if (button.disabled) return;
function fail(message) {
    input.disabled = button.disabled = false;
    info.textContent = message;
}
function two(n) { return ("0" + n).slice(-2); }
var file = input.files && input.files[0];
if (!file || !file.size || file.name.toLowerCase().slice(-4) !== ".zip") {
    fail("Выберите непустой ZIP-архив с файлами .kod.");
    return;
}
input.disabled = button.disabled = true;
info.textContent = "Загрузка архива…";
var now = new Date(),
    date = two(now.getDate()) + "." + two(now.getMonth() + 1) + "." + now.getFullYear(),
    time = two(now.getHours()) + ":" + two(now.getMinutes()),
    stamp = String(now.getTime()) + String(Math.floor(Math.random() * 1000000)),
    token = (date + time).replace(/[.:]/g, "") + "_" + stamp;
function uploadFailed() { fail("Не удалось загрузить архив. Запись в базу не начата."); }
function completed(response) {
    input.disabled = button.disabled = false;
    if (!response.status) {
        info.textContent = "Связь прервалась. Проверьте результат записи перед повтором.";
        return;
    }
    new Ajax.Request("?savetempfile", {
        parameters: {command: "deletetemp", unique: token}, method: "post"
    });
}
try {
    var data = new FormData(), xhr = new XMLHttpRequest();
    data.append("datum", file);
    data.append("length", stamp);
    data.append("filenamechrome", Base64.encode(file.name, "windows-1251"));
    data.append("time", date + " " + time);
    xhr.open("POST", "?savetempfile");
    xhr.onerror = xhr.onabort = uploadFailed;
    xhr.onload = function() {
        if (xhr.status !== 200 || xhr.responseText.trim() !== file.name + "?" + token) {
            uploadFailed();
            return;
        }
        info.textContent = "Запись объектов в базу…";
        /*SUBMIT*/
    };
    xhr.send(data);
} catch (e) { uploadFailed(); }
"#;

fn fragment<'a>(source: &'a str, marker: &str, size: usize, hash: [u8; 32]) -> Option<&'a str> {
    let start = source.find(marker)?;
    let text = source.get(start..start + size)?;
    matches_source(text, (size, hash)).then_some(text)
}

pub(super) fn adapt(source: &str) -> Cow<'_, str> {
    let mut result = Cow::Borrowed(source);
    if let Some(body) = fragment(
        source,
        "// создание kod-файлов с полученными данными",
        3708,
        [
            210, 137, 7, 186, 177, 18, 234, 243, 94, 218, 191, 243, 123, 74, 251, 70, 184, 46, 188,
            250, 228, 43, 174, 243, 36, 195, 113, 254, 215, 10, 194, 24,
        ],
    ) {
        // Run the original SQL cursors, createFile, writeAndSaveFile and
        // Document.SaveTo. Only redirect the directory into a request-local
        // ZIP and stop before the stored automatic mail operation.
        // The receiving KS locates the extracted directory by stripping
        // ".zip" from the archive name. Use one stem for all members and
        // the published name, including the same millisecond timestamp.
        if let (Some((_, create)), Some((_, pack))) = (
            body.split_once("// создаем файл для записи"),
            body.split_once("var sCommandLine"),
        ) {
            if let (Some((records, _)), Some((command, _))) = (
                create.split_once("{/Выгрузка дела выполнена успешно."),
                pack.split_once("}catch"),
            ) {
                let local = format!(
                    "var sCurrDir = 'Upload/case-' + dCase.NumDoc + '-' + Math.floor((new Date()).getTime());\n\
                     // создаем файл для записи{records}\n\
                     var sArhDir = sCurrDir + '.zip';\n\
                     var sCommandLine{command}\n\
                     {{/Выгрузка дела выполнена успешно. Архив на сервере: <b> %sArhDir </b><br/>Архив сохранён локально./}}"
                );
                result = Cow::Owned(result.replacen(body, &local, 1));
            }
        }
    }
    // Revision 65069 calls $F("filekod"), but the input's id is "filedir".
    // Reading the control by id alone would still send a browser fake path.
    // Match both the handler and input, leaving other form versions alone.
    if let Some(body) = fragment(
        source,
        r#"$("loadintodatabase").observe"#,
        606,
        [
            85, 190, 68, 146, 23, 8, 195, 139, 198, 208, 197, 0, 10, 10, 117, 153, 192, 98, 199, 1,
            200, 74, 36, 142, 125, 42, 215, 76, 107, 208, 73, 100,
        ],
    ) {
        if let Some((_, request)) = body.split_once("new Ajax.Updater") {
            if let Some((args, _)) = request.split_once("});") {
                let original = format!("new Ajax.Updater{args}}});");
                let submit = original
                    .replace(r#"$F("filekod")"#, "token")
                    .replace("onComplete: function(){}", "onComplete: completed");
                let picker = PICK_ARCHIVE.replace("/*SUBMIT*/", &submit);
                let fixed = body
                    .replacen(&original, &picker, 1)
                    .replace(r#"id="filedir""#, r#"id="filedir" accept=".zip""#);
                result = Cow::Owned(result.replacen(body, &fixed, 1));
            }
        }
    }
    // TestRead validates complete records. The native partial-record recovery
    // and Repair/reindex algorithms are not implemented: do not report a repair.
    if let Some(body) = fragment(
        source,
        "var COpCheckDBObjects",
        7575,
        [
            147, 229, 169, 209, 147, 152, 139, 212, 80, 142, 89, 208, 49, 37, 109, 31, 48, 177, 74,
            156, 115, 33, 235, 254, 83, 212, 145, 53, 75, 38, 216, 10,
        ],
    ) {
        let fixed = body.replacen("function(){", "function(){ if (trecov == '1') throw 'Восстановление повреждённых записей средствами Repair пока не поддерживается. Доступна проверка чтения.';", 1)
            .replace("id=\"try_recover\"", "id=\"try_recover\" disabled title=\"Доступна проверка чтения; Repair пока не реализован\"")
            .replace("Попытаться исправить некорректные документы ", "Попытаться исправить некорректные документы (пока не поддерживается; доступна проверка чтения) ")
            .replace("недоступен для чтения (будет удален при переиндексировании)", "недоступен для чтения; данные не изменялись");
        result = Cow::Owned(result.replacen(body, &fixed, 1));
    }
    result
}
