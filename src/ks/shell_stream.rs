//! Stream-only gzip commands used by KS. No child process or shell is started.
use super::*;
use std::io::{Read, Write};

impl Runtime<'_> {
    pub(super) fn shell_stream(&mut self, values: &[Value]) -> Result<Value, Fault> {
        let [command, directory, input, output, errors, wait] = values else {
            return Err(
                "Shell.ExecuteStart expects command, directory, stdin, stdout, stderr, wait".into(),
            );
        };
        if !matches!(directory, Value::Null) || !wait.truth() {
            return Err("Shell.ExecuteStart supports synchronous gzip streams".into());
        }
        let command = command.text();
        let words = command.split_whitespace().collect::<Vec<_>>();
        let executable = words.first().copied().unwrap_or("").trim_matches('"');
        if !["gzip.exe", "gzip", "/usr/bin/gzip", "/bin/gzip"]
            .iter()
            .any(|s| executable.eq_ignore_ascii_case(s))
        {
            return Err("Shell.ExecuteStart: unsupported executable".into());
        }
        let (decompress, level) = match words.get(1..) {
            Some(["-cd"] | ["-dc"]) => (true, 0),
            Some(["-c", level])
                if level.len() == 2
                    && level.starts_with('-')
                    && matches!(level.as_bytes()[1], b'1'..=b'9') =>
            {
                (false, u32::from(level.as_bytes()[1] - b'0'))
            }
            _ => return Err("Shell.ExecuteStart: unsupported gzip arguments".into()),
        };
        let input = match input {
            Value::ReadStream(s) => s.clone(),
            Value::File(f) => {
                // File streams are loaded lazily. Reuse their current cursor.
                if f.stream()?.is_none() {
                    let read = self.member(Value::File(f.clone()), "read".into())?;
                    self.call_host(
                        read,
                        vec![Value::integer(0)],
                        Some(Value::File(f.clone())),
                        "File.read".into(),
                    )?;
                }
                f.stream()?.ok_or("gzip stdin is unavailable")?
            }
            _ => return Err("gzip stdin must be a stream".into()),
        };
        let bytes = {
            let mut data = input.borrow_mut();
            if data.closed {
                return Err("gzip stdin is closed".into());
            }
            let bytes = data.data[data.position..].to_vec();
            data.position = data.data.len();
            data.copied_write_end = None;
            bytes
        };
        let mut result = Vec::new();
        let mut diagnostic = None;
        if decompress {
            let mut decoder = flate2::read::MultiGzDecoder::new(bytes.as_slice());
            let mut chunk = [0u8; 64 * 1024];
            loop {
                crate::execution::check()?;
                let count = match decoder.read(&mut chunk) {
                    Ok(count) => count,
                    Err(error) => {
                        // ExecuteStart reports that the process was started,
                        // not its exit status. Native gzip writes errors to
                        // stderr; mp_compress subsequently validates the XML.
                        let message = if bytes.len() >= 2 && bytes[..2] != [0x1f, 0x8b] {
                            "not in gzip format".to_owned()
                        } else if error.kind() == std::io::ErrorKind::UnexpectedEof {
                            "unexpected end of file".to_owned()
                        } else {
                            error.to_string()
                        };
                        diagnostic = Some(format!("\r\ngzip: stdin: {message}\r\n"));
                        break;
                    }
                };
                if count == 0 {
                    break;
                }
                if result.len().saturating_add(count) > crate::http_form::MAX_UPLOAD_BODY {
                    return Err("gzip output exceeds stream size limit".into());
                }
                result.extend_from_slice(&chunk[..count]);
            }
        } else {
            let mut encoder =
                flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::new(level));
            for chunk in bytes.chunks(64 * 1024) {
                crate::execution::check()?;
                encoder.write_all(chunk).map_err(|e| e.to_string())?;
            }
            result = encoder.finish().map_err(|e| e.to_string())?;
        }
        let stream = InputStream::value(&result);
        let copy = self.member_for_call(stream.clone(), "copyTo".into())?;
        self.call_host(
            copy,
            vec![output.clone()],
            Some(stream),
            "gzip.stdout".into(),
        )?;
        if let Some(diagnostic) = diagnostic {
            let stream = InputStream::value(diagnostic.as_bytes());
            let copy = self.member_for_call(stream.clone(), "copyTo".into())?;
            self.call_host(
                copy,
                vec![errors.clone()],
                Some(stream),
                "gzip.stderr".into(),
            )?;
        }
        Ok(Value::Bool(true))
    }
}
