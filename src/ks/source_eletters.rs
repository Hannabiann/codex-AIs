//! The legacy incoming Eletters query dereferences an undeclared workflow
//! constant, then selects a column absent on some installations. Keep both
//! the site's page dispatcher and the SAX wire format from the volume.
use super::verified_fragment;

const HANDLER: (usize, [u8; 32]) = (
    1249,
    [
        215, 252, 110, 151, 65, 0, 72, 34, 0, 159, 78, 185, 201, 189, 86, 27, 27, 70, 37, 72, 209,
        44, 217, 96, 182, 34, 224, 206, 114, 221, 13, 1,
    ],
);
const WRITER: (usize, [u8; 32]) = (
    1137,
    [
        39, 187, 226, 89, 224, 92, 107, 6, 152, 165, 93, 64, 155, 32, 229, 31, 146, 16, 102, 244,
        108, 30, 64, 124, 33, 111, 91, 189, 6, 169, 5, 101,
    ],
);

// Another shipped revision saves the extra copy with MY_ELETTER_* instead
// of MY_ARBITR_*. Approve only the two observed bodies. An independently
// corrected or customized writer must keep its own behavior.
const WRITER_ELETTER: (usize, [u8; 32]) = (
    1139,
    [
        83, 74, 112, 83, 51, 51, 8, 40, 1, 132, 21, 83, 139, 118, 210, 207, 224, 85,
        27, 253, 42, 121, 97, 128, 149, 222, 200, 98, 222, 190, 57, 19,
    ],
);

// A missing column is not evidence that the incoming list is empty. In that
// schema only test for matching rows. Never expose a local OID, MyArbitr or
// KAD identifier as an Eletters ID. mp_dosql returns undefined for zero rows
// and throws on SQL errors. An error must never acknowledge an empty list.
const SELECT_IDS: &str = r#"
        var stages = Eletters_INCOMING_DOCUMENT_WORKFLOW_STAGE;
        if (stages == null) {
            stages = { RECEIVED: 'received', REGISTERED: 'registered', REJECTED: 'rejected' };
        }
        var hasId = Request.PathObject.Base.Struct["Документ"]["Идентификатор (Eletters)"] != null;
        var projection = hasId ? '"Идентификатор (Eletters)"' : 'OID';
        var rows = mp_dosql('SELECT ' + projection + ' FROM "Документ" WHERE "Стадия" IN ' +
            "('" + stages.RECEIVED + "', '" + stages.REGISTERED + "', '" + stages.REJECTED + "')");
        var aOidRecived = [];
        if (rows) {
            while (rows.next()) {
                if (!hasId) {
                    Output().Code = 409;
                    Output()["Content-Type"] = "text/plain; charset=windows-1251";
                    Output().PrintS("Есть входящие документы, но в области «Документ» нет поля «Идентификатор (Eletters)».");
                    return;
                }
                var id = rows.getString(1);
                if (id != null && id != "") mp_addItem(aOidRecived, id);
            }
        }
        "#;

pub(crate) fn received_ids(source: &str) -> Option<String> {
    let handler = verified_fragment(source, "function Eletters_pmGetReceivedDocsIds", HANDLER)?;
    let writer = [WRITER, WRITER_ELETTER].into_iter().find_map(|signature| {
        verified_fragment(source, "function createAndSendReceivedLettersXml", signature)
    })?;
    let start = handler.find("var sqlrQueryDocs")?;
    let end = handler.find("logger ( \"Количество")?;
    let mut corrected = handler.to_owned();
    corrected.replace_range(start..end, SELECT_IDS);
    let failure = r#"catch ( x ) {
        Output().Code = 500;
        Output()["Content-Type"] = "text/plain; charset=windows-1251";
        Output().PrintS("Не удалось получить идентификаторы входящих документов ЭЗП.");
    "#;
    let corrected = corrected.replacen("catch ( x ) {", failure, 1);
    // This is a read-only HTTP response. Stream the generated XML directly
    // without saving an extra copy in the shared exchange directory.
    let (sax, _) = writer.split_once("logger (")?;
    let response = format!(
        r#"{sax}Output()["Content-Type"] = "text/xml";
        this.st.reset();
        this.st.copyTo(Output());
}}#"#
    );
    Some(
        source
            .replacen(handler, &corrected, 1)
            .replacen(writer, &response, 1),
    )
}
