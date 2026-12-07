//! Corrections to the verified information-system form itself. String and List
//! API semantics are implemented by the shared runtime, not source substitution.
use super::matches_source;
use std::borrow::Cow;

pub(super) fn adapt(source: &str) -> Cow<'_, str> {
    if !matches_source(source, (56892, [81,56,214,223,63,37,156,246,132,38,16,173,240,12,105,130,52,62,53,46,2,187,53,56,48,139,225,81,216,217,166,172])) {
        return Cow::Borrowed(source);
    }
    Cow::Owned(source
        // Removing membership compacts the list. Walk backwards while clearing
        // obsolete settings so no entry is skipped or read past the end.
        .replace("for(var j in commentList){", "for(var j = commentList.Size - 1; j >= 0; j--){")
        // Element zero is the category OID, not a configurable column.
        .replacen("for(var i in arr){", "for(var i in arr){ if (i == 0) continue;", 1)
        // Some configs contain a numeric zero for the default output format.
        // Native split() then fails while printing a nonempty search result.
        .replacen("if (\"\" + sISSetts != '')", "if (typeof(sISSetts) == 'String' && sISSetts != '')", 1))
}
