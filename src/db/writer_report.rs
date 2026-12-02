//! One committed DB4 view for an entire report, including volumes opened late.
//! Publication preserves old images lazily; starting a report does not scan or
//! copy the database. All registry/catalog/query reads use the captured epoch.
use super::*;
use crate::db::mainkey::MainKey;
use std::{
    cell::RefCell,
    fs::File,
    sync::{Arc, Weak},
};

struct Pin {
    size: u64,
    snapshot: Arc<snapshot::Snapshot>,
}
struct View {
    root: String,
    epoch: u64,
    generations: BTreeMap<String, u64>,
    sizes: BTreeMap<String, u64>,
    pins: Mutex<BTreeMap<String, Pin>>,
}
impl View {
    fn contains(&self, key: &str) -> bool {
        key.starts_with(&self.root)
    }
}
fn active_views() -> &'static Mutex<Vec<Weak<View>>> {
    static VIEWS: OnceLock<Mutex<Vec<Weak<View>>>> = OnceLock::new();
    VIEWS.get_or_init(Default::default)
}
thread_local! {
    static CURRENT: RefCell<Option<Arc<View>>> = const { RefCell::new(None) };
    static READERS: RefCell<BTreeMap<String, MainKey>> = const { RefCell::new(BTreeMap::new()) };
    static CATALOGS: RefCell<BTreeMap<(String, usize), Arc<crate::db::VolumeIndex>>> = const { RefCell::new(BTreeMap::new()) };
}
// KS execution and its view are confined to the executor's native thread.
pub(crate) struct Guard(std::marker::PhantomData<std::rc::Rc<()>>);
#[derive(Clone)]
pub(crate) struct Token(Arc<View>);
pub(crate) fn capture() -> Option<Token> { CURRENT.with(|s| s.borrow().clone().map(Token)) }
impl Guard {
    pub(crate) fn resume(root: &Path, token: Token) -> Result<Self, String> {
        if active() || cascade::active() { return Err("Nested DB40 report view".into()); }
        let root = root.canonicalize().map_err(|e|e.to_string())?;
        if token.0.root != format!("{}/",path_key(&root).trim_end_matches('/')) { return Err("Preview snapshot belongs to another database".into()); }
        CURRENT.with(|s| *s.borrow_mut() = Some(token.0));
        Ok(Self(Default::default()))
    }
    pub(crate) fn begin(root: &Path) -> Result<Self, String> {
        if active() || cascade::active() {
            return Err("Nested DB40 report view".into());
        }
        let root = root.canonicalize().map_err(|e| e.to_string())?;
        let _publication = open_guard()?;
        let state = writes().lock().map_err(|_| "DB40 writer lock poisoned")?;
        let view = Arc::new(View {
            root: format!("{}/", path_key(&root).trim_end_matches('/')),
            epoch: EPOCH.load(Ordering::Acquire),
            generations: state.generations.clone(),
            sizes: state.sizes.clone(),
            pins: Mutex::new(BTreeMap::new()),
        });
        drop(state);
        let mut views = active_views()
            .lock()
            .map_err(|_| "DB40 report registry poisoned")?;
        views.retain(|v| v.strong_count() != 0);
        views.push(Arc::downgrade(&view));
        CURRENT.with(|s| *s.borrow_mut() = Some(view));
        let guard = Self(Default::default());
        drop(views);
        drop(_publication);
        #[cfg(feature = "fault-injection")]
        pause_for_test()?;
        Ok(guard)
    }
}

#[cfg(feature = "fault-injection")]
fn pause_for_test() -> Result<(), String> {
    let Some(folder) = std::env::var_os("CODEX_REPORT_GATE") else {
        return Ok(());
    };
    let folder = std::path::PathBuf::from(folder);
    std::fs::write(
        folder.join(format!("{:?}.ready", std::thread::current().id())),
        b"snapshot captured",
    )
    .map_err(|e| e.to_string())?;
    while !folder
        .join("continue")
        .try_exists()
        .map_err(|e| e.to_string())?
    {
        crate::execution::check()?;
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    Ok(())
}
impl Drop for Guard {
    fn drop(&mut self) {
        READERS.with(|s| s.borrow_mut().clear());
        CATALOGS.with(|s| s.borrow_mut().clear());
        CURRENT.with(|s| *s.borrow_mut() = None);
    }
}
pub(crate) fn active() -> bool {
    CURRENT.with(|s| s.borrow().is_some())
}
pub(crate) fn epoch() -> Option<u64> {
    CURRENT.with(|s| s.borrow().as_ref().map(|v| v.epoch))
}
pub(crate) fn generation(path: &Path) -> Option<u64> {
    CURRENT.with(|s| {
        let s = s.borrow();
        let v = s.as_ref()?;
        let key = path_key(path);
        v.contains(&key)
            .then(|| v.generations.get(&key).copied().unwrap_or(0))
    })
}
pub(crate) fn committed_size(path: &Path) -> Option<Option<u64>> {
    CURRENT.with(|s| {
        let s = s.borrow();
        let v = s.as_ref()?;
        let key = path_key(path);
        if !v.contains(&key) {
            return None;
        }
        let size = v
            .pins
            .lock()
            .ok()?
            .get(&key)
            .map(|p| p.size)
            .or_else(|| v.sizes.get(&key).copied());
        Some(size)
    })
}
pub(super) fn writable() -> Result<(), String> {
    if active() {
        Err("DB40: запись из снимка отчёта запрещена".into())
    } else {
        Ok(())
    }
}
/// Called under the exclusive publication lock, before the first byte changes.
/// Capture even unopened files: otherwise a report could mix old and new tomes.
pub(super) fn preserve(path: &Path, before: &Arc<Vec<u8>>) -> Result<(), String> {
    let key = path_key(path);
    let mut views = active_views()
        .lock()
        .map_err(|_| "DB40 report registry poisoned")?;
    views.retain(|v| v.strong_count() != 0);
    for view in views.iter().filter_map(Weak::upgrade) {
        if !view.contains(&key) {
            continue;
        }
        let mut pins = view.pins.lock().map_err(|_| "DB40 report pins poisoned")?;
        let pin = pins.entry(key.clone()).or_insert_with(|| Pin {
            size: before.len() as u64,
            snapshot: Arc::new(snapshot::Snapshot::default()),
        });
        // Each view keeps the FIRST version it saw, through subsequent commits
        // and through compensating publication on a cancelled cascade.
        let _ = pin.snapshot.bytes.set(before.clone());
    }
    Ok(())
}
fn pinned<T>(
    path: &Path,
    read: impl FnOnce(&Pin, Option<&File>) -> Result<T, String>,
) -> Result<Option<T>, String> {
    let view = CURRENT.with(|s| s.borrow().clone());
    let Some(view) = view else {
        return Ok(None);
    };
    let key = path_key(path);
    if !view.contains(&key) {
        return Err(format!("Report volume outside the database root: path={key}; root={}", view.root));
    }
    ensure_recovered(path)?;
    let _publication = open_guard()?;
    let mut pins = view.pins.lock().map_err(|_| "DB40 report pins poisoned")?;
    let mut opened = None;
    if !pins.contains_key(&key) {
        let file = File::open(path).map_err(|e| e.to_string())?;
        let size = file.metadata().map_err(|e| e.to_string())?.len();
        let snapshot = snapshot::register(&file)?;
        pins.insert(key.clone(), Pin { size, snapshot });
        opened = Some(file);
    }
    let pin = &pins[&key];
    // Retain a version, not an extra open handle for every archive. Publication
    // freezes this pin before changing its path, even if its reader was evicted.
    // Under PUBLICATION an unfrozen pin can safely reopen the unchanged file.
    if opened.is_none() && pin.snapshot.bytes.get().is_none() {
        opened = Some(File::open(path).map_err(|e| e.to_string())?);
    }
    read(pin, opened.as_ref()).map(Some)
}
pub(in crate::db) fn open(path: &Path) -> Result<Option<MainKey>, String> {
    // Initialize outside PUBLICATION/pins locks: MainKey::read acquires its own
    // short publication guard and rechecks whether the pinned image was frozen.
    let pin = pinned(path, |p, file| {
        Ok((
            file.map(File::try_clone)
                .transpose()
                .map_err(|e| e.to_string())?,
            p.size,
            p.snapshot.clone(),
        ))
    })?;
    pin.map(|(file, size, snapshot)| MainKey::initialize(file, size, snapshot))
        .transpose()
}
pub(super) fn image(path: &Path) -> Result<Option<Arc<Vec<u8>>>, String> {
    pinned(path, |p, file| {
        if let Some(bytes) = p.snapshot.bytes.get() {
            return Ok(bytes.clone());
        }
        let mut bytes =
            vec![0; usize::try_from(p.size).map_err(|_| "Report volume size overflow")?];
        crate::db::mainkey::read_snapshot_file(file.ok_or("Report file missing")?, &mut bytes)?;
        Ok(Arc::new(bytes))
    })
}
pub(in crate::db) fn with_reader<T>(
    path: &Path,
    decoded: Arc<Mutex<crate::db::decoded_cache::DecodedCache>>,
    read: impl FnOnce(&mut MainKey) -> Result<T, String>,
) -> Result<T, String> {
    let key = path_key(path);
    let cached = READERS.with(|s| s.borrow_mut().remove(&key));
    let mut reader = match cached {
        Some(r) => r,
        None => {
            let mut r = MainKey::open(path)?;
            r.cache_nodes();
            r.cache_records(decoded);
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
pub(in crate::db) fn catalog(
    volume: &crate::db::Volume,
    v: usize,
) -> Result<Arc<crate::db::VolumeIndex>, String> {
    let key = (path_key(&volume.path), v);
    if let Some(index) = CATALOGS.with(|s| s.borrow().get(&key).cloned()) {
        return Ok(index);
    }
    let index = Arc::new(crate::db::catalog_from_reader(
        volume,
        v,
        MainKey::open(&volume.path)?,
        |_| {},
    )?);
    CATALOGS.with(|s| {
        s.borrow_mut().insert(key, index.clone());
    });
    Ok(index)
}

#[cfg(test)]
#[path = "writer_report_tests.rs"]
mod tests;
