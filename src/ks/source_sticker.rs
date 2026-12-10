//! Browser corrections for the verified stock label-printing form.
use super::matches_source;
use std::borrow::Cow;

pub(super) fn adapt(source: &str) -> Cow<'_, str> {
    if !matches_source(
        source,
        (
            39344,
            [
                132, 107, 31, 0, 222, 234, 157, 156, 245, 194, 242, 83, 139, 149, 188, 96, 94, 233,
                50, 254, 221, 47, 253, 64, 110, 54, 122, 141, 30, 92, 28, 23,
            ],
        ),
    ) {
        return Cow::Borrowed(source);
    }
    Cow::Owned(source
        .replace("if( listBlanks.Size > 0 ){", "if( listBlanks.Size == 0 ){ {/<option value=\"\">Нет доступных бланков наклейки</option>/} } if( listBlanks.Size > 0 ){")
        // The button calls checkField itself. Clicking it inside that function
        // recursively invokes the same handler and can submit more than once.
        .replacen("document.getElementById( \"ok\" ).click();", "", 1)
        .replace("onKeyUp=\"if( window.event.keyCode==13 ) checkField();\"",
            "onkeydown=\"if(event.key === 'Enter'){event.preventDefault();document.getElementById('ok').click();}\""))
}
