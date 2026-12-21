//! Script-facing spelling is distinct from filesystem canonicalization.
/// Volume.FileName and Volume string conversion retain kodweb's separators
/// on every platform. Stored KS also splits these strings directly on '\\'
/// (for example, libuser checks the mounted volume basenames this way).
/// Keep Volume.name in native spelling for host filesystem operations.
pub fn volume_file_name(text: &str) -> String {
    text.replace('/', "\\")
}

pub fn file_path_text(text: &str) -> String {
    if cfg!(windows) { text.replace('/', "\\") } else { text.to_owned() }
}

/// The name returned by a KS File is lexical. A redirected log or a staged
/// replacement must keep its public spelling, including case and dot components.
/// This string is never an authorization or a physical IO path.
pub(super) fn file_name(root: &std::path::Path, name: &str) -> String {
    let full = make_full(&script_path(name), &root.to_string_lossy());
    file_path_text(&full)
}

pub(super) fn directory_name(mut name: String) -> String {
    if !name.is_empty() && !name.ends_with(std::path::MAIN_SEPARATOR) {
        name.push(std::path::MAIN_SEPARATOR);
    }
    name
}

/// Do not expose the Windows verbatim prefix's '?' to KS wildcard detection.
/// Only drive and UNC prefixes are rewritten; other device namespaces stay intact.
pub fn script_path(text: &str) -> String {
    let text = text.replace('\\', "/");
    if let Some(rest) = text.strip_prefix("//?/UNC/") {
        return format!("//{rest}");
    }
    if let Some(rest) = text.strip_prefix("//?/") {
        let b = rest.as_bytes();
        if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'/' {
            return rest.to_owned();
        }
    }
    text
}

/// FilePath is a lexical KS value, backed by a native zero-terminated string.
/// Actual file access must still pass the separate root/permission checks.
pub(super) fn file_path_value(text: &str) -> String {
    script_path(text.split('\0').next().unwrap_or_default())
}

pub(super) fn make_full(path: &str, root: &str) -> String {
    let drive = path.as_bytes().get(1) == Some(&b':');
    let absolute = drive || path.starts_with("//")
        || (!cfg!(windows) && path.starts_with('/'));
    if absolute { return path.to_owned(); }
    format!("{}/{}", script_path(root).trim_end_matches('/'), path.trim_start_matches('/'))
}

pub(super) fn temporary_path(path: &str, root: &str) -> String {
    // Native GetTempDirectory retains the final separator before the name.
    let suffix = path.rfind('/').map_or(path, |i| &path[i..]);
    let mut result = format!("{}/{}", script_path(root).trim_end_matches('/'), suffix);
    if !result.ends_with('/') { result.push('/'); }
    result
}
