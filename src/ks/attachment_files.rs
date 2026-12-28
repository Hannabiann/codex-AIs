//! Filesystem operations used by the native registration attachment scripts.
//! Shell.Execute is interpreted as a small file-operation grammar, never a shell.
use super::*;
use std::path::{Component, Path, PathBuf};

fn resolved(path: &Path) -> std::io::Result<PathBuf> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => path.canonicalize(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            // A missing leaf may be created later. An unavailable drive/share
            // has no existing ancestor: retain its I/O error for KS catch(...).
            match (path.parent(), path.file_name()) {
                (Some(parent), Some(name)) => Ok(resolved(parent)?.join(name)),
                _ => Err(error),
            }
        }
        Err(error) => Err(error),
    }
}

impl Runtime<'_> {
    // A KS temporary file is not an attachment and does not grant permission
    // to change a document repository. Libraries use it in read-only requests
    // too (for example, to load a stream through the XML DOM's file API).
    pub(super) fn script_temp_directory(&self) -> Result<PathBuf, Fault> {
        let data = Path::new(self.data_root.as_deref().ok_or("KS data root missing")?)
            .canonicalize().map_err(|e| e.to_string())?;
        let base = data.join(".codex-ks-temp");
        match std::fs::symlink_metadata(&base) {
            Ok(meta) if !meta.is_dir() || meta.file_type().is_symlink() => {
                return Err("KS temporary directory must be a regular directory".into());
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir(&base).or_else(|e| {
                    if e.kind() == std::io::ErrorKind::AlreadyExists { Ok(()) } else { Err(e) }
                }).map_err(|e| e.to_string())?;
            }
            Err(e) => return Err(e.to_string().into()),
        }
        let actual = base.canonicalize().map_err(|e| e.to_string())?;
        if actual != base { return Err("KS temporary directory redirects outside its root".into()); }
        Ok(actual)
    }

    // `path` has already passed attachment_destination's component and
    // canonical-path checks. Do not permit removing the temporary root itself.
    pub(super) fn is_script_temp_file(&self, path: &Path) -> bool {
        self.existing_script_temp_directory()
            .is_some_and(|base| path != base && path.starts_with(base))
    }

    fn existing_script_temp_directory(&self) -> Option<PathBuf> {
        let expected = Path::new(self.data_root.as_deref()?).canonicalize().ok()?
            .join(".codex-ks-temp");
        let actual = expected.canonicalize().ok()?;
        (actual == expected && actual.is_dir()).then_some(actual)
    }

    pub(super) fn attachment_temp_base(&self) -> Result<PathBuf, Fault> {
        Ok(Path::new(
            self.data_root
                .as_deref()
                .ok_or("attachment data root missing")?,
        )
        .join(".codex-upload-temp"))
    }

    fn attachment_roots(&self) -> Result<Vec<PathBuf>, Fault> {
        let data = Path::new(
            self.data_root
                .as_deref()
                .ok_or("attachment data root missing")?,
        );
        let registry = self
            .registry
            .as_ref()
            .ok_or("attachment registry missing")?;
        let mut roots = vec![self.attachment_temp_base()?];
        roots.extend(self.existing_script_temp_directory());
        let mut keys = vec![registry.root];
        // Word's PDF scripts run in /99 but explicitly read repositories from
        // /20a through mp_CReg. Keep those reads and writes in the same roots.
        let catalog = self.path.trim_end_matches('/');
        for &key in &registry.key(registry.root)?.children {
            if registry.query(key, "Path")?.is_some_and(|e| {
                e.value
                    .trim_end_matches('/')
                    .eq_ignore_ascii_case(catalog)
                    || catalog == "/99" && e.value.trim_end_matches('/') == "/20a"
            }) {
                keys.push(key);
            }
        }
        for &key in &keys {
            if let Some(e) = registry.query(key, "FileDocPath")? {
                if !e.value.trim().is_empty() {
                    roots.push(data.join(e.value.replace('\\', "/")));
                }
            }
        }
        // Monthly repositories and the optional upload staging directory.
        let basic_name = self.get("REG_DOC_BASICPATH_NAME")?.text();
        let mut pending = keys
            .into_iter()
            .flat_map(|key| registry.key(key).unwrap().children.clone())
            .collect::<Vec<_>>();
        let mut seen = std::collections::HashSet::new();
        while let Some(id) = pending.pop() {
            if !seen.insert(id) {
                continue;
            }
            let key = registry.key(id)?;
            for value in &key.values {
                if !value.value.trim().is_empty()
                    && (value.name == "Путь к временной папке для хранения файлов"
                        || !basic_name.is_empty() && value.name == basic_name)
                {
                    roots.push(data.join(value.value.replace('\\', "/")));
                }
            }
            pending.extend(&key.children);
        }
        Ok(roots)
    }

    pub(super) fn attachment_destination(&self, name: &str) -> Result<Option<PathBuf>, Fault> {
        if self.registry.is_none() {
            return Ok(None);
        }
        let spelling = super::super::path::script_path(name);
        let name = spelling.as_str();
        if name.contains('\0')
            || name
                .chars()
                .any(|c| c.is_control() || matches!(c, '"' | '*' | '?'))
        {
            return Err(Fault::Script(Value::String("invalid attachment path".into())));
        }
        let data = Path::new(
            self.data_root
                .as_deref()
                .ok_or("attachment data root missing")?,
        );
        let path = data.join(name.replace('\\', "/"));
        if path.components().any(|c| matches!(c, Component::ParentDir)) {
            return Err(Fault::Script(Value::String("attachment path traversal".into())));
        }
        for c in path.components() {
            if let Component::Normal(s) = c {
                let s = s.to_string_lossy();
                if s.contains(':') || s.ends_with([' ', '.']) {
                    return Err(Fault::Script(Value::String("invalid attachment path component".into())));
                }
                let base = s.split('.').next().unwrap_or("").to_ascii_uppercase();
                if matches!(base.as_str(), "CON" | "NUL" | "PRN" | "AUX")
                    || (base.starts_with("COM") || base.starts_with("LPT"))
                        && base.len() == 4
                        && matches!(base.as_bytes()[3], b'1'..=b'9')
                {
                    return Err(Fault::Script(Value::String("attachment device name is not permitted".into())));
                }
            }
        }
        // Log probes use the redirected KS log namespace, never the
        // attachment repositories. Keep the normal log destination checks.
        if self.log_root.is_some() && super::file_access::log_relative(data, name).is_some() {
            return Ok(None);
        }
        let path = resolved(&path).map_err(|e| {
            // This probe also runs during a normal File open, before the
            // caller knows whether the path belongs to a repository.
            let root = data.canonicalize();
            let public = super::super::path::file_name(root.as_deref().unwrap_or(data), name);
            super::file_access::open_io(&public, &path, e)
        })?;
        let data = data.canonicalize().map_err(|e| {
            Fault::Script(Value::String(format!("Attachment data root {}: {e}", data.display()).into()))
        })?;
        for root in self.attachment_roots()? {
            // A stale optional repository must not break unrelated File probes.
            // Never grant access on a resolution failure. The requested path
            // above is resolved separately, so its own I/O error is preserved.
            let Ok(base) = resolved(&root) else { continue };
            if base.parent().is_none() || data.starts_with(&base) || base.is_file() {
                continue;
            }
            if path.starts_with(&base) {
                return Ok(Some(path));
            }
        }
        Ok(None)
    }

    pub(super) fn attachment_shell(&mut self, values: &[Value]) -> Result<Value, Fault> {
        if self.bras_export_allowed && values.len() == 5 {
            let native_shape = matches!(values.get(1), Some(Value::Null))
                && matches!(values.get(2), Some(Value::Null))
                && matches!(values.get(3), Some(Value::ReadStream(_) | Value::TextStream(_) | Value::RichStream(_)))
                && matches!(values.get(4), Some(Value::Null));
            if native_shape {
                return self.execute_file_batch(values);
            }
        }
        if let Some(result) = self.run_local_command(values) { return result; }
        if !self.in_exchange_workspace() && !self.attachment_write_allowed && !self.maintenance_allowed {
            return Err("attachment operations require authenticated registration".into());
        }
        let command = values
            .first()
            .ok_or("Shell.Execute expects a command")?
            .text();
        if values.len() > 6 {
            return Err("Shell.Execute arguments".into());
        }
        if self.in_exchange_workspace() &&
           (command.starts_with("\"curl.exe\" ")||command.starts_with("\"curl\" ")) {
            return self.ftp_transfer(&command, values);
        }
        // Parse quoted file operands; reject command chaining and shell expansion.
        let mut words = Vec::new();
        let mut remaining = command.trim();
        while !remaining.is_empty() {
            if let Some(quoted) = remaining.strip_prefix('"') {
                let (word, tail) = quoted.split_once('"').ok_or("unclosed file operand")?;
                words.push(word.to_string());
                if !tail.is_empty() && !tail.starts_with(char::is_whitespace) {
                    return Err("invalid file operand".into());
                }
                remaining = tail.trim_start();
            } else {
                let end = remaining
                    .find(char::is_whitespace)
                    .unwrap_or(remaining.len());
                words.push(remaining[..end].to_string());
                remaining = remaining[end..].trim_start();
            }
        }
        if self.in_exchange_workspace() {
            return self.exchange_archive_command(&words, values);
        }
        if self.maintenance_allowed {
            if words.get(1).is_some_and(|op|op=="x") {
                return self.open_package(&words, values).map_err(|error| match error {
                    Fault::Host(message) => Fault::Script(Value::ScriptException(message)),
                    other => other,
                });
            }
            return self.finish_package(&words);
        }
        let get = |name: &str| {
            self.attachment_destination(name)?
                .ok_or_else(|| Fault::Host("file operation outside attachment repositories".into()))
        };
        let operation = words
            .first()
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        match (operation.as_str(), words.as_slice()) {
            ("copy", [_, binary, overwrite, source, target]) if binary.eq_ignore_ascii_case("/b") && overwrite.eq_ignore_ascii_case("/y") => {
                let strip = |s: &str| s.strip_suffix("\\*.*").or_else(|| s.strip_suffix("/*.*")).map(str::to_owned).ok_or("attachment copy expects a directory mask");
                let source = get(&strip(source)?)?; let target = get(&strip(target)?)?;
                std::fs::create_dir_all(&target).map_err(|e| e.to_string())?;
                for entry in std::fs::read_dir(&source).map_err(|e| e.to_string())? {
                    crate::execution::check()?;
                    let entry=entry.map_err(|e|e.to_string())?;
                    if !entry.file_type().map_err(|e|e.to_string())?.is_file() { continue; }
                    let from=get(&entry.path().to_string_lossy())?;
                    let to=get(&target.join(entry.file_name()).to_string_lossy())?;
                    let temporary=target.join(format!(".codex-copy-{}",crate::settings::nonce().map_err(|e|e.to_string())?));
                    let result=(|| -> Result<(),String> {
                        use std::io::Write;
                        let mut input=std::fs::File::open(&from).map_err(|e|e.to_string())?;
                        let mut output=std::fs::OpenOptions::new().write(true).create_new(true).open(&temporary).map_err(|e|e.to_string())?;
                        std::io::copy(&mut input,&mut output).map_err(|e|e.to_string())?;
                        output.flush().and_then(|_| output.sync_all()).map_err(|e|e.to_string())?;
                        drop(output);
                        std::fs::rename(&temporary,&to).map_err(|e|e.to_string())?;
                        #[cfg(unix)] std::fs::File::open(&target).and_then(|f|f.sync_all()).map_err(|e|e.to_string())?;
                        Ok(())
                    })();
                    if let Err(e)=result { let _=std::fs::remove_file(&temporary); return Err(Fault::Script(Value::String(e.into()))); }
                }
            }
            ("rmdir", [_, name]) => { std::fs::remove_dir(get(name)?).map_err(|e|e.to_string())?; }
            ("move", [_, source, target]) => { std::fs::rename(get(source)?,get(target)?).map_err(|e|e.to_string())?; }
            _ => return Err("Shell.Execute supports only registration attachment copy, move and empty-directory removal".into()),
        }
        Ok(Value::numeric(0.0))
    }
}
