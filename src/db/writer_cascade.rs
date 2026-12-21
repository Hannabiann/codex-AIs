//! Private DB4 images during a write request; one durable decision for all volumes.
//! Native files are untouched until commit. Recovery runs before mounting config.
use super::*;
use crate::db::schema::Schema;
use std::{
    cell::RefCell,
    fs::{self, File, OpenOptions},
    io::Read,
    path::{Component, PathBuf},
    sync::{atomic::AtomicBool, Arc},
};

const DIRECTORY: &str = "codex-AIs.transactions";
const MAGIC: &[u8] = b"CAISTX01";
const DELTA_MAGIC: &[u8] = b"CAISTX02";
const MAX_MANIFEST: usize = 16 * 1024 * 1024;
// Tag 0/1 entries in either version retain their external full images.
const DELTA: u8 = 2;
const INLINE_ZIP: u8 = 3;
const CONFLICT: &str = "CASCADE_CONFLICT: база изменилась во время подготовки операции";
const EXTERNAL_CONFLICT: &str = "CASCADE_CONFLICT: файл изменён вне отслеживаемой записи";
const MEMORY_LIMIT: usize = 1024 * 1024 * 1024;
static NEXT: AtomicU64 = AtomicU64::new(1);
static RECOVERY_REQUIRED: AtomicBool = AtomicBool::new(false);
thread_local! {
    static CURRENT: RefCell<Option<State>> = const { RefCell::new(None) };
    static READERS: RefCell<BTreeMap<String, super::super::mainkey::MainKey>> = const { RefCell::new(BTreeMap::new()) };
}
struct Image {
    path: PathBuf,
    before: Arc<Vec<u8>>,
    after: Arc<Vec<u8>>,
    generation: u64,
}
struct Archive {
    path: PathBuf,
    staged: PathBuf,
    before: Option<Vec<u8>>,
}
// The mounted volume and its writer read the same compressed definition
// repeatedly during a group. Keep only the most recent successful parse and
// compare the full payload, never a volume name, offset or numbered revision.
struct ParsedSchema {
    version: u16,
    payload: Vec<u8>,
    definition: Arc<Schema>,
}

pub(in crate::db) fn read_schema(
    index: &mut crate::db::mainkey::MainKey,
) -> Result<Arc<Schema>, String> {
    let (version, payload) = index.schema_payload()?;
    CURRENT.with(|slot| {
        let mut slot = slot.borrow_mut();
        if let Some(last) = slot.as_ref().and_then(|state| state.last_schema.as_ref()) {
            if last.version == version && last.payload == payload {
                return Ok(last.definition.clone());
            }
        }
        let definition = Arc::new(Schema::parse(version, &payload)?);
        if let Some(state) = slot.as_mut() {
            state.last_schema = Some(ParsedSchema {
                version,
                payload,
                definition: definition.clone(),
            });
        }
        Ok(definition)
    })
}

struct State {
    last_schema: Option<ParsedSchema>,
    started: std::time::Instant,
    root: PathBuf,
    directory: PathBuf,
    lease: File,
    base_epoch: u64,
    epoch: u64,
    images: BTreeMap<String, Image>,
    archives: BTreeMap<String, Archive>,
    stages: usize,
    refusal: Option<String>,
}
// The private images/readers belong to this executor's thread-local state.
// Moving the guard to another executor would lose its rollback ownership.
pub(crate) struct Transaction(std::marker::PhantomData<std::rc::Rc<()>>);
pub(crate) fn active() -> bool {
    CURRENT.with(|s| s.borrow().is_some())
}
pub(crate) fn epoch() -> Option<u64> {
    CURRENT.with(|s| s.borrow().as_ref().map(|s| s.epoch))
}
pub(crate) fn generation(path: &Path) -> Option<u64> {
    CURRENT.with(|s| {
        s.borrow()
            .as_ref()?
            .images
            .get(&path_key(path))
            .map(|v| v.generation)
    })
}
pub(crate) fn image(path: &Path) -> Option<Arc<Vec<u8>>> {
    CURRENT.with(|s| {
        s.borrow()
            .as_ref()?
            .images
            .get(&path_key(path))
            .map(|v| v.after.clone())
    })
}
pub(crate) fn is_conflict(error: &str) -> bool {
    error.contains("CASCADE_CONFLICT:")
}
pub(crate) fn retryable_conflict(error: &str) -> bool {
    error.contains(CONFLICT)
}
pub(crate) fn changed_since_begin() -> bool {
    CURRENT.with(|s| {
        s.borrow()
            .as_ref()
            .is_some_and(|s| s.base_epoch != EPOCH.load(Ordering::Acquire))
    })
}
pub(crate) fn conflict_error() -> String {
    CONFLICT.into()
}
fn check_current() -> Result<(), String> {
    crate::execution::check()?;
    if changed_since_begin() {
        Err(CONFLICT.into())
    } else {
        Ok(())
    }
}
pub(crate) fn wait_for_retry(attempt: u32) -> Result<(), String> {
    // The aborted private images and KOD files must be gone before waiting.
    // Hold neither MUTATIONS nor PUBLICATION: Word/imports keep writing.
    if active() {
        return Err("Deletion transaction still active during retry wait".into());
    }
    let quiet = std::time::Duration::from_millis(250 << attempt.saturating_sub(1).min(4));
    let mut epoch = EPOCH.load(Ordering::Acquire);
    let mut since = std::time::Instant::now();
    loop {
        crate::execution::check()?;
        let current = EPOCH.load(Ordering::Acquire);
        if current != epoch {
            epoch = current;
            since = std::time::Instant::now();
        }
        if since.elapsed() >= quiet {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}
pub(crate) fn check_recovery() -> Result<(), String> {
    if RECOVERY_REQUIRED.load(Ordering::Acquire) {
        Err("Восстановление транзакции удаления не завершено; перезапустите Codex-AIs".into())
    } else {
        Ok(())
    }
}
fn tick() -> u64 {
    (1 << 63) | NEXT.fetch_add(1, Ordering::Relaxed)
}
fn io<T>(r: std::io::Result<T>) -> Result<T, String> {
    r.map_err(|e| e.to_string())
}
fn sync_directory(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        io(File::open(path).and_then(|f| f.sync_all()))?;
    }
    #[cfg(windows)]
    {
        let _ = path;
    }
    Ok(())
}
fn save(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut f = io(OpenOptions::new().write(true).create_new(true).open(path))?;
    io(f.write_all(bytes).and_then(|_| f.sync_all()))
}
fn regular(path: &Path) -> Result<(), String> {
    let meta = io(fs::symlink_metadata(path))?;
    if !meta.is_file() || meta.file_type().is_symlink() {
        return Err("Transaction path is not a regular file".into());
    }
    Ok(())
}
// A KS receipt creates one new <letter>-<sequence>.zip under the numeric
// document directory. Never accept arbitrary upload names in a recovery log.
fn receipt_path(relative: &Path) -> bool {
    let positive = |s: &str| s.bytes().all(|b| b.is_ascii_digit())
        && s.parse::<u32>().is_ok_and(|n| n != 0);
    relative.components().count() >= 3
        && !relative.components().any(|c| matches!(c, Component::Normal(s) if s.to_string_lossy().contains(':')))
        && relative.parent().and_then(Path::file_name).and_then(|s| s.to_str()).is_some_and(positive)
        && relative.file_name().and_then(|s| s.to_str())
            .and_then(|s| s.strip_suffix(".zip")).and_then(|s| s.split_once('-'))
            .is_some_and(|(letter, sequence)| positive(letter) && positive(sequence))
}
fn destination(root: &Path, relative: &str, volume: bool) -> Result<PathBuf, String> {
    let relative = Path::new(relative);
    if relative
        .components()
        .any(|p| !matches!(p, Component::Normal(_)))
        || relative.as_os_str().is_empty()
    {
        return Err("Invalid transaction destination".into());
    }
    if volume {
        if !relative
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("db4") || x.eq_ignore_ascii_case("dbs"))
        {
            return Err("Transaction volume must be DB4 or DBS".into());
        }
    } else if !receipt_path(relative) && (!relative
        .components()
        .next()
        .is_some_and(|c| c.as_os_str().eq_ignore_ascii_case("DelObject"))
        || !relative
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("kod")))
    {
        return Err("Transaction archive must be inside DelObject".into());
    }
    let path = root.join(relative);
    if !io(path
        .parent()
        .ok_or("Missing transaction parent")?
        .canonicalize())?
    .starts_with(root)
    {
        return Err("Transaction parent outside data root".into());
    }
    if path.try_exists().map_err(|e| e.to_string())? {
        regular(&path)?;
        if !io(path.canonicalize())?.starts_with(root) {
            return Err("Transaction destination outside data root".into());
        }
    }
    Ok(path)
}
fn relative(root: &Path, path: &Path) -> Result<String, String> {
    path.strip_prefix(root)
        .map_err(|_| "Transaction outside data root")?
        .to_str()
        .map(|s| s.replace('\\', "/"))
        .ok_or_else(|| "Non-Unicode transaction path".into())
}
fn cleanup(root: &Path, directory: &Path) -> Result<(), String> {
    let mut actual = io(directory.canonicalize())?;
    let parent = io(root.join(DIRECTORY).canonicalize())?;
    if actual.parent() != Some(parent.as_path()) {
        return Err("Unsafe transaction cleanup path".into());
    }
    if actual
        .file_name()
        .unwrap()
        .to_string_lossy()
        .starts_with("tx-")
    {
        let done = parent.join(
            actual
                .file_name()
                .unwrap()
                .to_string_lossy()
                .replacen("tx-", "done-", 1),
        );
        io(crate::settings::replace_file(&actual, &done))?;
        sync_directory(&parent)?;
        actual = done;
    }
    // Flat, owned directory only. Never recursively follow junctions/symlinks.
    for e in io(fs::read_dir(&actual))? {
        let p = io(e)?.path();
        regular(&p)?;
        io(fs::remove_file(p))?;
    }
    io(fs::remove_dir(&actual))?;
    sync_directory(&parent)
}
impl Transaction {
    pub(crate) fn begin(root: &Path) -> Result<Self, String> {
        let started = std::time::Instant::now();
        super::report::writable()?;
        check_recovery()?;
        crate::execution::check()?;
        if active() {
            return Err("Nested deletion transaction".into());
        }
        let root = io(root.canonicalize())?;
        ensure_root(&root)?;
        let folder = root.join(DIRECTORY);
        io(fs::create_dir_all(&folder))?;
        sync_directory(&root)?;
        if io(folder.canonicalize())? != folder {
            return Err("Transaction directory cannot be redirected".into());
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_nanos();
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let directory = folder.join(format!("tx-{}-{now}-{id}", std::process::id()));
        io(fs::create_dir(&directory))?;
        sync_directory(&folder)?;
        let lease = locks::transaction_lease(&directory)?;
        let state = State {
            last_schema: None,
            started,
            root,
            directory,
            lease,
            base_epoch: EPOCH.load(Ordering::Acquire),
            epoch: tick(),
            images: BTreeMap::new(),
            archives: BTreeMap::new(),
            stages: 0,
            refusal: None,
        };
        CURRENT.with(|s| *s.borrow_mut() = Some(state));
        READERS.with(|s| s.borrow_mut().clear());
        Ok(Self(std::marker::PhantomData))
    }
    pub(crate) fn commit(self) -> Result<(), String> {
        let started = std::time::Instant::now();
        let state = CURRENT
            .with(|s| s.borrow_mut().take())
            .ok_or("Deletion transaction missing")?;
        READERS.with(|s| s.borrow_mut().clear());
        if profile_writes() {
            eprintln!("DB40 group start: stage_us={}", state.started.elapsed().as_micros());
        }
        let result = commit(&state);
        let published = started.elapsed();
        let State {
            root,
            directory,
            lease,
            ..
        } = state;
        drop(lease);
        if !RECOVERY_REQUIRED.load(Ordering::Acquire) {
            if let Err(e) = cleanup(&root, &directory) {
                crate::runtime_logs::error("cascade cleanup", &e);
            }
        }
        if profile_writes() {
            eprintln!("DB40 group: publish_us={} cleanup_us={}",
                published.as_micros(), (started.elapsed() - published).as_micros());
        }
        result
    }
}
impl Drop for Transaction {
    fn drop(&mut self) {
        if let Some(state) = CURRENT.with(|s| s.borrow_mut().take()) {
            READERS.with(|s| s.borrow_mut().clear());
            let State {
                root,
                directory,
                lease,
                ..
            } = state;
            drop(lease);
            if let Err(e) = cleanup(&root, &directory) {
                crate::runtime_logs::error("cascade rollback", &e);
            }
        }
    }
}
pub(crate) fn stage(path: &Path, before: Arc<Vec<u8>>, after: Arc<Vec<u8>>) -> Result<(), String> {
    check_current()?;
    if before.len() > 256 * 1024 * 1024 || after.len() > 256 * 1024 * 1024 {
        return Err("Transaction image exceeds 256 MiB".into());
    }
    let count = CURRENT.with(|slot| -> Result<usize, String> {
        let mut slot = slot.borrow_mut();
        let s = slot.as_mut().ok_or("Deletion transaction missing")?;
        let path = destination(&s.root, &relative(&s.root, path)?, true)?;
        let key = path_key(&path);
        if let Some(previous) = s.images.get(&key) {
            // Consecutive edits usually share the exact immutable image.
            // Independently loaded images still require a full comparison.
            if !Arc::ptr_eq(&previous.after, &before) && previous.after.as_slice() != before.as_slice() {
                return Err("Staged DB4 image changed".into());
            }
        }
        let first = s
            .images
            .get(&key)
            .map(|v| v.before.clone())
            .unwrap_or(before);
        let total = s
            .images
            .iter()
            .filter(|(k, _)| **k != key)
            .map(|(_, v)| v.before.len() + v.after.len())
            .sum::<usize>()
            + first.len()
            + after.len();
        if total > MEMORY_LIMIT {
            return Err(
                "Каскад превышает 1 ГиБ подготовленных образов; изменения не записаны".into(),
            );
        }
        s.epoch = tick();
        s.stages += 1;
        s.images.insert(
            key,
            Image {
                path,
                before: first,
                after,
                generation: s.epoch,
            },
        );
        Ok(s.stages)
    })?;
    READERS.with(|s| {
        s.borrow_mut().remove(&path_key(path));
    });
    fault_point(&format!("stage:{count}"))?;
    Ok(())
}
pub(crate) fn with_reader<T>(
    path: &Path,
    read: impl FnOnce(&mut super::super::mainkey::MainKey) -> Result<T, String>,
) -> Result<T, String> {
    check_current()?;
    // Never put a private image in Db4Engine's cross-worker reader cache.
    let key = path_key(path);
    let cached = READERS.with(|s| s.borrow_mut().remove(&key));
    let mut reader = match cached {
        Some(r) => r,
        None => {
            let mut r = super::super::mainkey::MainKey::open(path)?;
            r.cache_nodes();
            r
        }
    };
    let result = read(&mut reader);
    READERS.with(|s| {
        let mut readers = s.borrow_mut();
        if readers.len() >= 64 {
            readers.clear();
        }
        readers.insert(key, reader);
    });
    result
}
pub(crate) fn archive(path: &Path) -> Result<Option<PathBuf>, String> {
    CURRENT.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(s) = slot.as_mut() else {
            return Ok(None);
        };
        let path = destination(&s.root, &relative(&s.root, path)?, false)?;
        let key = path_key(&path);
        if let Some(a) = s.archives.get(&key) {
            return Ok(Some(a.staged.clone()));
        }
        let before = if io(path.try_exists())? {
            if receipt_path(&path) {
                return Err("Receipt archive already exists".into());
            }
            Some(read_bounded(&path)?)
        } else {
            None
        };
        let staged = s.directory.join(format!("archive-{}", s.archives.len()));
        s.archives.insert(
            key,
            Archive {
                path,
                staged: staged.clone(),
                before,
            },
        );
        Ok(Some(staged))
    })
}
pub(crate) fn archive_read(path: &Path) -> Option<PathBuf> {
    CURRENT.with(|s| {
        s.borrow()
            .as_ref()?
            .archives
            .get(&path_key(path))
            .map(|a| a.staged.clone())
    })
}
fn read_bounded(path: &Path) -> Result<Vec<u8>, String> {
    regular(path)?;
    let f = io(File::open(path))?;
    if io(f.metadata())?.len() > 256 * 1024 * 1024 {
        return Err("Transaction image exceeds 256 MiB".into());
    }
    let mut b = Vec::new();
    io(f.take(256 * 1024 * 1024 + 1).read_to_end(&mut b))?;
    if b.len() > 256 * 1024 * 1024 {
        return Err("Transaction image grew beyond limit".into());
    }
    Ok(b)
}
struct Entry {
    path: PathBuf,
    volume: bool,
    before: Option<Arc<Vec<u8>>>,
    after: Arc<Vec<u8>>,
}
fn prepare(s: &State) -> Result<(Vec<Entry>, Vec<u8>), String> {
    if s.images.len() + s.archives.len() > 4096 {
        return Err("Cascade manifest entry limit; no changes published".into());
    }
    let mut total = s
        .images
        .values()
        .map(|i| i.before.len() + i.after.len())
        .sum::<usize>();
    for a in s.archives.values() {
        total = total
            .checked_add(a.before.as_ref().map_or(0, Vec::len))
            .and_then(|v| v.checked_add(fs::metadata(&a.staged).ok()?.len() as usize))
            .ok_or("Cascade archive size overflow")?;
    }
    if total > MEMORY_LIMIT {
        return Err("Каскад превышает 1 ГиБ подготовленных образов; изменения не записаны".into());
    }
    let mut entries = Vec::new();
    for v in s.images.values() {
        entries.push(Entry {
            path: v.path.clone(),
            volume: true,
            before: Some(v.before.clone()),
            after: v.after.clone(),
        });
    }
    for a in s.archives.values() {
        entries.push(Entry {
            path: a.path.clone(),
            volume: false,
            before: a.before.clone().map(Arc::new),
            after: Arc::new(read_bounded(&a.staged)?),
        });
    }
    // Keep the compact group journal independent of the inner page journals:
    // the latter still protect each in-place write against a torn page.
    let receipt = s.archives.len() == 1 && s.archives.values()
        .all(|a| a.before.is_none() && receipt_path(&a.path));
    let mut manifest = if receipt { DELTA_MAGIC } else { MAGIC }.to_vec();
    // Leave half the manifest budget for paths, lengths and legacy entries.
    let mut budget = if receipt { MAX_MANIFEST / 2 } else { 0 };
    manifest.extend((entries.len() as u32).to_le_bytes());
    for (i, e) in entries.iter().enumerate() {
        crate::execution::check()?;
        let path = relative(&s.root, &e.path)?;
        let tag = manifest.len();
        manifest.push(u8::from(e.volume));
        manifest.push(u8::from(e.before.is_some()));
        manifest.extend((path.len() as u32).to_le_bytes());
        manifest.extend(path.as_bytes());
        if budget > 0 {
            let delta = if e.volume {
                journal::group_delta(e.before.as_ref().unwrap(), &e.after, budget)
            } else {
                None
            };
            let payload = if e.volume { delta.as_deref() }
                else { (e.after.len() <= budget).then_some(e.after.as_slice()) };
            if let Some(data) = payload {
                manifest[tag] = if e.volume { DELTA } else { INLINE_ZIP };
                manifest.extend((data.len() as u32).to_le_bytes());
                manifest.extend(data);
                budget -= data.len();
                continue;
            }
        }
        for (kind, data) in [("before", e.before.as_ref()), ("after", Some(&e.after))] {
            if let Some(data) = data {
                save(&s.directory.join(format!("{i}.{kind}")), data)?;
            }
            manifest.extend((data.map_or(0, |b| b.len()) as u64).to_le_bytes());
            manifest.extend(data.map_or(0, |b| crc32fast::hash(b)).to_le_bytes());
        }
    }
    manifest.extend(crc32fast::hash(&manifest).to_le_bytes());
    if manifest.len() > MAX_MANIFEST {
        return Err("Cascade manifest exceeds size limit".into());
    }
    save(&s.directory.join("manifest.tmp"), &manifest)?;
    io(crate::settings::replace_file(
        &s.directory.join("manifest.tmp"),
        &s.directory.join("manifest"),
    ))?;
    sync_directory(&s.directory)?;
    sync_directory(s.directory.parent().unwrap())?;
    Ok((entries, manifest))
}
fn marker(manifest: &[u8]) -> Vec<u8> {
    let mut b = b"COMMITTED".to_vec();
    b.extend(crc32fast::hash(manifest).to_le_bytes());
    b
}
struct PublicationPanicGuard;
impl Drop for PublicationPanicGuard {
    fn drop(&mut self) {
        if std::thread::panicking() {
            RECOVERY_REQUIRED.store(true, Ordering::Release);
        }
    }
}
fn profile_writes() -> bool {
    std::env::var_os("KODEKS_PROFILE_WRITES").is_some_and(|s| s == "1")
}
fn publish_entry(e: &Entry) -> Result<(), String> {
    if !e.volume {
        return install_archive(&e.path, Some(&e.after));
    }
    publish_checked_inner(
        &e.path,
        e.before.as_ref().unwrap().clone(),
        e.after.clone(),
        std::time::Instant::now(),
        true,
    )
}
fn after_publish(i: usize) -> Result<(), String> {
    fault_point(&format!("published:{i}"))?;
    if crate::execution::cancelled() {
        return Err("Запрос отменён до фиксации каскада".into());
    }
    Ok(())
}
fn publish_entries(entries: &[Entry], receipt: bool) -> Result<(), String> {
    // The owner holds MUTATIONS, every volume lock and PUBLICATION. Run at
    // most two independent page journals alongside it. Leave cancellation,
    // ZIP publication and the commit decision on the owner. The scope joins
    // every writer even on error, before restore_entries can touch the files.
    let volumes = entries.iter().take_while(|e| e.volume).count();
    let mut next = 0;
    if receipt && (2..=3).contains(&volumes) {
        std::thread::scope(|scope| {
            let mut workers = Vec::new();
            for entry in &entries[1..volumes] {
                match std::thread::Builder::new().spawn_scoped(scope, || publish_entry(entry)) {
                    Ok(handle) => workers.push(handle),
                    Err(_) => break, // Process the remaining volumes sequentially.
                }
            }
            publish_entry(&entries[0])?;
            after_publish(0)?;
            next = 1;
            for worker in workers {
                worker.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))?;
                after_publish(next)?;
                next += 1;
            }
            Ok::<(), String>(())
        })?;
    }
    for (i, entry) in entries.iter().enumerate().skip(next) {
        publish_entry(entry)?;
        after_publish(i)?;
    }
    Ok(())
}
/// A script may catch a database error and finish with an ordinary page.
/// In that case related writes must still be rolled back.
pub(super) fn refuse(error: &str) {
    CURRENT.with(|slot| {
        if let Some(s) = slot.borrow_mut().as_mut() {
            s.refusal.get_or_insert_with(|| error.to_owned());
        }
    });
}

fn commit(s: &State) -> Result<(), String> {
    if let Some(error) = &s.refusal {
        return Err(error.clone());
    }
    let started = std::time::Instant::now();
    // Avoid writing a doomed transaction journal after concurrent imports.
    // The authoritative check remains under MUTATIONS below.
    if EPOCH.load(Ordering::Acquire) != s.base_epoch {
        return Err(CONFLICT.into());
    }
    if s.images.is_empty() && s.archives.is_empty() {
        return Ok(());
    }
    let (entries, manifest) = prepare(s)?;
    let prepared = started.elapsed().as_micros();
    fault_point("prepared")?;
    let _mutation = crate::execution::lock(&MUTATIONS)?;
    // Also covers newly added links (phantoms) discovered by arbitrary native KS SQL.
    // Retry reruns the complete script against the new committed state.
    if EPOCH.load(Ordering::Acquire) != s.base_epoch {
        return Err(CONFLICT.into());
    }
    let _locks = entries
        .iter()
        .filter(|e| e.volume)
        .map(|e| volume_lock(&e.path))
        .collect::<Result<Vec<_>, _>>()?;
    for e in &entries {
        match &e.before {
            Some(b) if !matches_image(&e.path, b)? => return Err(EXTERNAL_CONFLICT.into()),
            None if e.path.exists() => return Err(EXTERNAL_CONFLICT.into()),
            _ => {}
        }
    }
    crate::execution::check()?;
    let _critical = crate::execution::Publication::enter()?;
    let _publication = PUBLICATION
        .write()
        .map_err(|_| "DB40 publication lock poisoned")?;
    let _panic = PublicationPanicGuard;
    save(&s.directory.join("applying"), &marker(&manifest))?;
    sync_directory(&s.directory)?;
    let ready = started.elapsed().as_micros();
    let applied = (|| {
        publish_entries(&entries, manifest.starts_with(DELTA_MAGIC))?;
        save(&s.directory.join("commit"), &marker(&manifest))?;
        sync_directory(&s.directory)?;
        fault_point("committed")?;
        Ok::<(), String>(())
    })();
    let applied_us = started.elapsed().as_micros();
    let committed = match has_marker(&s.directory.join("commit"), &manifest) {
        Ok(v) => v,
        Err(e) => {
            RECOVERY_REQUIRED.store(true, Ordering::Release);
            return Err(e);
        }
    };
    if let Err(error) = applied {
        if let Err(recovery) = restore_entries(&entries, committed) {
            RECOVERY_REQUIRED.store(true, Ordering::Release);
            return Err(format!(
                "Каскад: {error}; восстановление: {recovery}. Сохраните {}",
                s.directory.display()
            ));
        }
        finish(&s.directory, &manifest)?;
        if !committed {
            return Err(format!("Удаление полностью отменено: {error}"));
        }
    }
    for e in entries.iter().filter(|e| e.volume) {
        if let Err(error) = published_generation(&e.path) {
            RECOVERY_REQUIRED.store(true, Ordering::Release);
            return Err(error);
        }
    }
    RECOVERY_REQUIRED.store(false, Ordering::Release);
    finish(&s.directory, &manifest)?;
    if profile_writes() {
        eprintln!("DB40 group steps: prepare_us={prepared} locks_us={} apply_us={} finish_us={} files={} manifest_bytes={}",
            ready - prepared, applied_us - ready, started.elapsed().as_micros() - applied_us,
            entries.len(), manifest.len());
    }
    if committed {
        crate::execution::committed();
    }
    Ok(())
}
fn finish(directory: &Path, manifest: &[u8]) -> Result<(), String> {
    let path = directory.join("finished");
    if fs::read(&path).ok().as_deref() == Some(marker(manifest).as_slice()) {
        return Ok(());
    }
    let result = save(&path, &marker(manifest)).and_then(|_| sync_directory(directory));
    if result.is_err() {
        RECOVERY_REQUIRED.store(true, Ordering::Release);
    }
    result
}
fn install_archive(path: &Path, data: Option<&[u8]>) -> Result<(), String> {
    if let Some(data) = data {
        // A previous crash may leave its temporary file. Never reuse/delete it.
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_nanos();
        let temp = journal::sidecar(
            path,
            &format!(".codex-tx-{}-{nonce}-{}.tmp", std::process::id(), tick()),
        );
        save(&temp, data)?;
        let result = io(crate::settings::publish_file(&temp, path, !receipt_path(path)));
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        result?;
    } else if path.exists() {
        regular(path)?;
        io(fs::remove_file(path))?;
    }
    sync_directory(path.parent().ok_or("Archive parent missing")?)
}
fn restore_entries(entries: &[Entry], committed: bool) -> Result<(), String> {
    // Validate every surviving image before modifying any destination.
    for e in entries {
        if e.volume {
            journal::recover(&e.path)?;
        }
        let current = if e.path.exists() {
            Some(read_bounded(&e.path)?)
        } else {
            None
        };
        if current.as_deref() != e.before.as_deref().map(|v| v.as_slice())
            && current.as_deref() != Some(e.after.as_slice())
        {
            return Err(
                "Transaction destination changed externally; recovery files retained".into(),
            );
        }
    }
    for e in entries {
        let target = if committed {
            Some(&e.after)
        } else {
            e.before.as_ref()
        };
        if e.volume {
            let actual = Arc::new(read_bounded(&e.path)?);
            let target = target.unwrap();
            if actual.as_slice() != target.as_slice() {
                publish_checked_inner(
                    &e.path,
                    actual,
                    target.clone(),
                    std::time::Instant::now(),
                    true,
                )?;
            }
        } else if committed && receipt_path(&e.path) && io(e.path.try_exists())? {
            // Replaying a committed transaction with its ZIP already in place.
            if !matches_image(&e.path, &e.after)? {
                return Err("Receipt archive changed externally; recovery files retained".into());
            }
        } else {
            install_archive(&e.path, target.map(|v| v.as_slice()))?;
        }
    }
    Ok(())
}
fn decode(root: &Path, dir: &Path, bytes: &[u8]) -> Result<Vec<Entry>, String> {
    let compact = bytes.starts_with(DELTA_MAGIC);
    if bytes.len() < 16
        || bytes.len() > MAX_MANIFEST
        || !(compact || bytes.starts_with(MAGIC))
        || crc32fast::hash(&bytes[..bytes.len() - 4])
            != u32::from_le_bytes(bytes[bytes.len() - 4..].try_into().unwrap())
    {
        return Err("Invalid cascade manifest".into());
    }
    let mut pos = 8;
    let end = bytes.len() - 4;
    fn take<'a>(b: &'a [u8], p: &mut usize, end: usize, n: usize) -> Result<&'a [u8], String> {
        let q = p
            .checked_add(n)
            .filter(|q| *q <= end)
            .ok_or("Truncated cascade manifest")?;
        let s = &b[*p..q];
        *p = q;
        Ok(s)
    }
    let count = u32::from_le_bytes(take(bytes, &mut pos, end, 4)?.try_into().unwrap()) as usize;
    if count > 4096 {
        return Err("Cascade manifest entry limit".into());
    }
    let mut entries = Vec::new();
    let mut paths = std::collections::HashSet::new();
    let mut total = 0usize;
    for i in 0..count {
        let flags = take(bytes, &mut pos, end, 2)?;
        let volume = match flags {
            [0, 0 | 1] => false,
            [1, 1] => true,
            [DELTA, 1] if compact => true,
            [INLINE_ZIP, 0] if compact => false,
            _ => return Err("Invalid cascade entry flags".into()),
        };
        let existed = flags[1] == 1;
        let n = u32::from_le_bytes(take(bytes, &mut pos, end, 4)?.try_into().unwrap()) as usize;
        let path = destination(
            root,
            std::str::from_utf8(take(bytes, &mut pos, end, n)?)
                .map_err(|_| "Invalid cascade path")?,
            volume,
        )?;
        if !volume && compact && (!receipt_path(&path) || existed) {
            return Err("Invalid receipt archive in group journal".into());
        }
        if !volume && existed && receipt_path(&path) {
            return Err("Cannot replace an existing receipt archive".into());
        }
        if !paths.insert(path_key(&path)) {
            return Err("Duplicate cascade destination".into());
        }
        if matches!(flags[0], DELTA | INLINE_ZIP) {
            let size = u32::from_le_bytes(take(bytes, &mut pos, end, 4)?.try_into().unwrap()) as usize;
            let data = take(bytes, &mut pos, end, size)?;
            let (before, after) = if volume {
                let (old, new) = journal::group_images(data, &read_bounded(&path)?)?;
                (Some(Arc::new(old)), new)
            } else {
                (None, data.to_vec())
            };
            total = total.checked_add(before.as_ref().map_or(0, |v| v.len()) + after.len())
                .filter(|n| *n <= MEMORY_LIMIT).ok_or("Cascade recovery memory limit")?;
            entries.push(Entry { path, volume, before, after: Arc::new(after) });
            continue;
        }
        let mut images = Vec::new();
        for (kind, present) in [("before", existed), ("after", true)] {
            let size = u64::from_le_bytes(take(bytes, &mut pos, end, 8)?.try_into().unwrap());
            let crc = u32::from_le_bytes(take(bytes, &mut pos, end, 4)?.try_into().unwrap());
            if !present {
                if size != 0 || crc != 0 {
                    return Err("Invalid absent cascade image".into());
                }
                images.push(None);
                continue;
            }
            let b = read_bounded(&dir.join(format!("{i}.{kind}")))?;
            total = total
                .checked_add(b.len())
                .filter(|n| *n <= MEMORY_LIMIT)
                .ok_or("Cascade recovery memory limit")?;
            if b.len() as u64 != size || crc32fast::hash(&b) != crc {
                return Err("Cascade image checksum mismatch".into());
            }
            images.push(Some(Arc::new(b)));
        }
        let after = images.pop().unwrap().unwrap();
        entries.push(Entry {
            path,
            volume,
            before: images.pop().unwrap(),
            after,
        });
    }
    if pos != end {
        return Err("Trailing cascade manifest data".into());
    }
    Ok(entries)
}
pub(crate) fn ensure_root(root: &Path) -> Result<(), String> {
    static ROOTS: OnceLock<Mutex<std::collections::HashSet<PathBuf>>> = OnceLock::new();
    let mut roots = ROOTS
        .get_or_init(Default::default)
        .lock()
        .map_err(|_| "Cascade initialization lock poisoned")?;
    if !roots.contains(root) {
        recover_root(root)?;
        roots.insert(root.to_owned());
    }
    Ok(())
}
pub(crate) fn recover_root(root: &Path) -> Result<usize, String> {
    let root = io(root.canonicalize())?;
    let folder = root.join(DIRECTORY);
    if !folder.exists() {
        return Ok(0);
    }
    if io(folder.canonicalize())? != folder {
        return Err("Transaction directory cannot be redirected".into());
    }
    let _mutation = crate::execution::lock(&MUTATIONS)?;
    let _critical = crate::execution::Publication::enter()?;
    let _publication = PUBLICATION
        .write()
        .map_err(|_| "DB40 publication lock poisoned")?;
    let mut count = 0;
    for item in io(fs::read_dir(&folder))? {
        let item = io(item)?;
        let dir = item.path();
        let name = item.file_name();
        let name = name.to_string_lossy();
        let tail = name
            .strip_prefix("tx-")
            .or_else(|| name.strip_prefix("done-"))
            .ok_or("Unknown file in transaction directory; retained")?;
        if !tail.bytes().all(|b| b.is_ascii_digit() || b == b'-') {
            return Err("Unknown file in transaction directory; retained".into());
        }
        if !io(item.file_type())?.is_dir()
            || io(dir.canonicalize())?.parent() != Some(folder.as_path())
        {
            return Err("Invalid transaction directory".into());
        }
        if name.starts_with("done-") {
            cleanup(&root, &dir)?;
            continue;
        }
        let lease = locks::transaction_lease(&dir)?;
        if !dir.join("manifest").exists() && dir.join("applying").exists() {
            return Err("Cascade manifest missing; recovery files retained".into());
        }
        if dir.join("manifest").exists() {
            let manifest = read_bounded(&dir.join("manifest"))?;
            // A torn marker is valid only as a prefix. Corruption must never be
            // mistaken for an unstarted transaction and silently discarded.
            let applying = has_marker(&dir.join("applying"), &manifest)?;
            let finished = has_marker(&dir.join("finished"), &manifest)?;
            if !applying || finished {
                drop(lease);
                cleanup(&root, &dir)?;
                continue;
            }
            let entries = decode(&root, &dir, &manifest)?;
            let _locks = entries
                .iter()
                .filter(|e| e.volume)
                .map(|e| volume_lock(&e.path))
                .collect::<Result<Vec<_>, _>>()?;
            let committed = has_marker(&dir.join("commit"), &manifest)?;
            RECOVERY_REQUIRED.store(true, Ordering::Release);
            restore_entries(&entries, committed)?;
            for e in entries.iter().filter(|e| e.volume) {
                io(fs::metadata(&e.path))?;
                published_generation(&e.path)?;
            }
            RECOVERY_REQUIRED.store(false, Ordering::Release);
            count += 1;
            finish(&dir, &manifest)?;
            crate::runtime_logs::error(
                "cascade recovery",
                &format!(
                    "{}: {}",
                    name,
                    if committed {
                        "committed"
                    } else {
                        "rolled back"
                    }
                ),
            );
        }
        drop(lease);
        cleanup(&root, &dir)?;
    }
    Ok(count)
}
pub(super) fn fault_point(phase: &str) -> Result<(), String> {
    #[cfg(feature = "fault-injection")]
    {
        if std::env::var("CODEX_CASCADE_FAULT").ok().as_deref() == Some(phase) {
            eprintln!("CASCADE FAULT POINT {phase}");
            if std::env::var("CODEX_CASCADE_ACTION").ok().as_deref() == Some("pause") {
                loop {
                    if crate::execution::cancelled() {
                        return Err("Fault probe cancelled".into());
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
            }
            std::process::abort();
        }
    }
    let _ = phase;
    Ok(())
}


fn has_marker(path: &Path, manifest: &[u8]) -> Result<bool, String> {
    match fs::read(path) {
        Ok(bytes) => {
            let expected = marker(manifest);
            if !expected.starts_with(&bytes) {
                return Err("Corrupt cascade decision marker; recovery files retained".into());
            }
            Ok(bytes == expected)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.to_string()),
    }
}
