use super::{Access, Fault, SERIAL};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::Ordering,
    time::Duration,
};

pub(super) fn find_archiver(root: &Path) -> Option<PathBuf> {
    #[cfg(not(windows))]
    let _ = root;
    #[cfg(windows)]
    let candidates = vec![
        root.join("swapsend/7za.exe"),
        root.join("swapget/7za.exe"),
        root.join("7za.exe"),
    ];
    #[cfg(not(windows))]
    let candidates = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .flat_map(|p| [p.join("7zz"), p.join("7z"), p.join("7za")])
        .collect::<Vec<_>>();
    candidates.into_iter().find(|p| p.is_file())
}

struct TemporaryArchive(PathBuf);

impl Drop for TemporaryArchive {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn run(access: &Access, args: &[String]) -> Result<String, Fault> {
    let work = access.work.as_ref().ok_or("Exchange workspace missing")?;
    let stdout = work.join(".archive-stdout");
    let stderr = work.join(".archive-stderr");
    let mut command = Command::new(
        access
            .archiver
            .as_ref()
            .ok_or("Для 7z требуется 7za.exe в swapsend/swapget или 7zz/7z/7za в PATH на Unix")?,
    );
    command
        .args(args)
        .current_dir(work)
        .stdin(Stdio::null())
        .stdout(Stdio::from(
            File::create(&stdout).map_err(|e| e.to_string())?,
        ))
        .stderr(Stdio::from(
            File::create(&stderr).map_err(|e| e.to_string())?,
        ));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = command.spawn().map_err(|e| format!("7-Zip: {e}"))?;
    let status = loop {
        if let Err(e) = crate::execution::check() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e.into());
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => std::thread::sleep(Duration::from_millis(25)),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e.to_string().into());
            }
        }
    };
    let read = |path: &Path| -> Result<String, Fault> {
        let mut b = Vec::new();
        File::open(path)
            .map_err(|e| e.to_string())?
            .take(4 * 1024 * 1024)
            .read_to_end(&mut b)
            .map_err(|e| e.to_string())?;
        Ok(String::from_utf8_lossy(&b).into_owned())
    };
    let output = read(&stdout)?;
    let error = read(&stderr)?;
    if !status.success() {
        return Err(format!(
            "7-Zip завершился с кодом {}: {} {}",
            status.code().unwrap_or(-1),
            error.trim(),
            output
                .chars()
                .rev()
                .take(1000)
                .collect::<String>()
                .chars()
                .rev()
                .collect::<String>()
        )
        .into());
    }
    Ok(output)
}
pub(super) fn xml_name(name: &str) -> bool {
    name.strip_prefix("a_")
        .and_then(|s| s.strip_suffix(".xml"))
        .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
}
/// 7z accepts byte counts and binary suffixes. Retain the same bounds
/// as the file transport and reject zero, overflow and trailing switches.
pub(super) fn volume_size(arg: &str) -> Result<usize, Fault> {
    let end = arg.bytes().take_while(u8::is_ascii_digit).count();
    let (number, suffix) = arg.split_at(end);
    let multiplier = match suffix {
        "" | "b" | "B" => 1,
        "k" | "K" => 1024,
        "m" | "M" => 1024 * 1024,
        _ => return Err("Неверный размер части архива".into()),
    };
    number
        .parse::<usize>()
        .ok()
        .and_then(|n| n.checked_mul(multiplier))
        .filter(|n| (1024..=128 * 1024 * 1024).contains(n))
        .ok_or_else(|| "Размер части архива должен быть от 1 до 131072 КиБ".into())
}

pub(super) fn pack(
    access: &Access,
    target: &str,
    volume_bytes: Option<usize>,
) -> Result<(), Fault> {
    if !super::packet_name(target) {
        return Err("Недопустимое имя архива".into());
    }
    let work = access.work.as_ref().ok_or("Exchange workspace missing")?;
    let entries = std::fs::read_dir(work)
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    let mut xml = entries
        .iter()
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            xml_name(&n).then_some(n)
        })
        .collect::<Vec<_>>();
    xml.sort();
    if xml.is_empty() {
        return Err("Не подготовлены XML для передачи".into());
    }
    // Only regular XML inputs selected inside the dedicated workspace.
    for name in &xml {
        let entry = std::fs::symlink_metadata(work.join(name)).map_err(|e| e.to_string())?;
        if !entry.is_file() || entry.file_type().is_symlink() {
            return Err("Недопустимый источник XML".into());
        }
    }
    if std::fs::symlink_metadata(work.join(target)).is_ok() {
        return Err("Пакет обмена уже существует".into());
    }
    if target.to_ascii_lowercase().ends_with(".pkg") {
        if volume_bytes.is_some() {
            return Err(
                "Для разбиения на почтовые части выберите формат 7z; .pkg передаётся одним файлом"
                    .into(),
            );
        }
        return publish_file(&work.join(target), |out| {
            super::pkg::encode(work, &xml, out)
        });
    }
    let mut args = vec!["a".into(), "-t7z".into(), "-y".into()];
    if let Some(size) = volume_bytes {
        args.push(format!("-v{size}b"));
    }
    args.push(target.to_owned());
    args.extend(xml);
    run(access, &args)?;
    Ok(())
}
pub(super) fn unpack(access: &Access, name: &str) -> Result<(), Fault> {
    let work = access.work.as_ref().ok_or("Exchange workspace missing")?;
    if !super::packet_name(name) {
        return Err("Недопустимое имя пакета обмена".into());
    }
    // Old 7za (shipped with Kodeks) treats .7z.001 as a Split container and
    // only extracts the inner .7z. Assemble verified consecutive volumes
    // ourselves, then apply the same entry/XML validation as a normal packet.
    if let Some((_, part)) = name.to_ascii_lowercase().rsplit_once(".7z.") {
        if part != "001" {
            return Err("Распаковка должна начинаться с части .7z.001".into());
        }
        let prefix = &name[..name.len() - 3];
        let mut parts = std::fs::read_dir(work)
            .map_err(|e| e.to_string())?
            .filter_map(Result::ok)
            .filter_map(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                (n.is_ascii()
                    && n.len() > prefix.len()
                    && n[..prefix.len()].eq_ignore_ascii_case(prefix))
                .then(|| {
                    n[prefix.len()..]
                        .parse::<usize>()
                        .ok()
                        .map(|i| (i, e.path()))
                })
                .flatten()
            })
            .collect::<Vec<_>>();
        parts.sort_by_key(|(i, _)| *i);
        if parts.is_empty()
            || parts.len() > 10000
            || parts.iter().enumerate().any(|(i, (n, _))| *n != i + 1)
        {
            return Err("Неполный комплект томов 7z".into());
        }
        let joined = format!("assembled_{}.7z", SERIAL.fetch_add(1, Ordering::Relaxed));
        let temporary_path = work.join(&joined);
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary_path)
            .map_err(|e| e.to_string())?;
        let _temporary = TemporaryArchive(temporary_path);
        let mut total = 0u64;
        for (_, path) in parts {
            let meta = std::fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
            if !meta.is_file() || meta.file_type().is_symlink() || meta.len() == 0 {
                return Err("Недопустимый том 7z".into());
            }
            total = total
                .checked_add(meta.len())
                .ok_or("Переполнение размера 7z")?;
            if total > 512 * 1024 * 1024 {
                return Err("Многотомный 7z превышает 512 МиБ".into());
            }
            let mut input = File::open(path).map_err(|e| e.to_string())?;
            let mut buffer = [0; 65536];
            loop {
                crate::execution::check()?;
                let n = input.read(&mut buffer).map_err(|e| e.to_string())?;
                if n == 0 {
                    break;
                }
                output.write_all(&buffer[..n]).map_err(|e| e.to_string())?;
            }
        }
        output.sync_all().map_err(|e| e.to_string())?;
        drop(output);
        // The assembled file is an internal transport artifact. The guard
        // removes it after successful extraction and on every error path.
        return unpack(access, &joined);
    }
    let path = work.join(name);
    let meta = std::fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.file_type().is_symlink() || meta.len() > super::wire::MAX_FILE as u64
    {
        return Err("Недопустимый файл пакета обмена".into());
    }
    if name.to_ascii_lowercase().ends_with(".pkg") {
        let files = super::pkg::decode(&std::fs::read(path).map_err(|e| e.to_string())?)?;
        for (_, bytes) in &files {
            validate_xml(bytes)?;
        }
        for (name, bytes) in files {
            let mut out = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(work.join(name))
                .map_err(|e| e.to_string())?;
            out.write_all(&bytes).map_err(|e| e.to_string())?;
        }
        return Ok(());
    }
    let listing = run(access, &["l".into(), "-slt".into(), name.into()])?;
    let entries = listing
        .split_once("----------")
        .ok_or("Не удалось прочитать состав пакета 7z")?
        .1;
    let mut names = std::collections::HashSet::new();
    let mut total = 0u64;
    for line in entries.lines() {
        if let Some(value) = line.strip_prefix("Path = ") {
            if !xml_name(value) || !names.insert(value.to_owned()) || names.len() > 10000 {
                return Err("Пакет должен содержать уникальные a_N.xml без вложенных путей".into());
            }
        }
        if let Some(value) = line.strip_prefix("Size = ") {
            let size = value
                .parse::<u64>()
                .map_err(|_| "Некорректный размер XML в архиве")?;
            if size > 64 * 1024 * 1024 {
                return Err("XML пакета превышает 64 МиБ".into());
            }
            total = total.checked_add(size).ok_or("Размер пакета переполнен")?;
            if total > 512 * 1024 * 1024 {
                return Err("Распакованный пакет превышает 512 МиБ".into());
            }
        }
        if line.starts_with("Symbolic Link = ") || line.starts_with("Hard Link = ") {
            return Err("Ссылки в пакете обмена запрещены".into());
        }
    }
    if names.is_empty() {
        return Err("В пакете нет XML объектов".into());
    }
    run(
        access,
        &["e".into(), "-y".into(), name.into(), "*.xml".into()],
    )?;
    for name in names {
        crate::execution::check()?;
        let p = work.join(name);
        let m = std::fs::symlink_metadata(&p).map_err(|e| e.to_string())?;
        if !m.is_file()
            || m.file_type().is_symlink()
            || p.canonicalize().map_err(|e| e.to_string())?.parent() != Some(work.as_path())
        {
            return Err("Недопустимый распакованный XML".into());
        }
        let data = std::fs::read(p).map_err(|e| e.to_string())?;
        validate_xml(&data)?;
    }
    Ok(())
}
fn validate_xml(data: &[u8]) -> Result<(), Fault> {
    let text = if data
        .windows(5)
        .take(128)
        .any(|w| w.eq_ignore_ascii_case(b"utf-8"))
    {
        std::str::from_utf8(data)
            .map_err(|_| "Некорректный UTF-8 пакета")?
            .to_owned()
    } else {
        crate::db::decode(data)
    };
    super::super::xml_sax::events_bounded(&text, 64 * 1024 * 1024)?;
    Ok(())
}
pub(super) fn deliver(source: &Path, target: &Path) -> Result<(), Fault> {
    publish_file(target, |out| {
        let mut input = File::open(source).map_err(|e| e.to_string())?;
        let mut buffer = [0; 65536];
        loop {
            crate::execution::check()?;
            let n = input.read(&mut buffer).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            out.write_all(&buffer[..n]).map_err(|e| e.to_string())?;
        }
        Ok(())
    })
}
fn publish_file(
    target: &Path,
    write: impl FnOnce(&mut File) -> Result<(), Fault>,
) -> Result<(), Fault> {
    if target.exists() {
        return Err("Файл доставки уже существует".into());
    }
    let temp = target.with_extension(format!(
        "{}.{}.part",
        std::process::id(),
        SERIAL.fetch_add(1, Ordering::Relaxed)
    ));
    // Only clean up a temporary file we created ourselves.
    let mut out = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .map_err(|e| e.to_string())?;
    let result = (|| -> Result<(), Fault> {
        write(&mut out)?;
        crate::execution::check()?;
        out.sync_all().map_err(|e| e.to_string())?;
        drop(out);
        super::super::bras_export::publish_complete(&temp, target).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        File::open(target.parent().ok_or("Delivery directory missing")?)
            .and_then(|f| f.sync_all())
            .map_err(|e| e.to_string())?;
        Ok(())
    })();
    let _ = std::fs::remove_file(temp);
    result
}

#[cfg(test)]
mod tests {
    use super::{volume_size, xml_name, TemporaryArchive};
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn accepts_only_bounded_xml_object_names() {
        assert!(xml_name("a_1.xml"));
        assert!(xml_name("a_00042.xml"));
        assert!(!xml_name("a_.xml"));
        assert!(!xml_name("a_1.XML"));
        assert!(!xml_name("a_1.xml.bak"));
        assert!(!xml_name("a_x.xml"));
    }

    #[test]
    fn parses_archive_volume_sizes_consistently() {
        assert_eq!(volume_size("1024").unwrap(), 1024);
        assert_eq!(volume_size("1K").unwrap(), 1024);
        assert_eq!(volume_size("2m").unwrap(), 2 * 1024 * 1024);
        assert!(volume_size("1023").is_err());
        assert!(volume_size("129m").is_err());
        assert!(volume_size("1kb").is_err());
        assert!(volume_size("0").is_err());
    }

    #[test]
    fn temporary_assembled_archive_is_removed_on_drop() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let path = std::env::temp_dir().join(format!("codex-ais-archive-{nonce}.7z"));
        fs::write(&path, b"temporary").expect("create temporary archive");
        {
            let _guard = TemporaryArchive(path.clone());
            assert!(path.is_file());
        }
        assert!(!path.exists());
    }
}
