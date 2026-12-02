use super::*;
use std::{fs, path::PathBuf, sync::mpsc, thread, time::Instant};

struct Fixture {
    root: PathBuf,
    a: PathBuf,
    b: PathBuf,
    old: Arc<Vec<u8>>,
}
impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "codex-report-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let mut image = vec![0; 140_000];
        image[..4].copy_from_slice(b"DB40");
        image[5..7].copy_from_slice(&0x614u16.to_le_bytes());
        image[19..21].copy_from_slice(&128u16.to_le_bytes());
        image[21..23].copy_from_slice(&1u16.to_le_bytes());
        image[417..421].copy_from_slice(&10u32.to_le_bytes());
        image[421] = b'K';
        image[430..432].copy_from_slice(&0xffffu16.to_le_bytes());
        image[10_000] = 7;
        let a = root.join("a.db4");
        let b = root.join("b.db4");
        fs::write(&a, &image).unwrap();
        fs::write(&b, &image).unwrap();
        Self {
            root,
            a,
            b,
            old: Arc::new(image),
        }
    }
    fn change(&self, value: u8) -> Arc<Vec<u8>> {
        let mut bytes = (*self.old).clone();
        bytes[10_000] = value;
        Arc::new(bytes)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).unwrap();
    }
}
fn value(path: &Path) -> u8 {
    MainKey::open(path).unwrap().read(10_000, 1).unwrap()[0]
}
fn publish(path: PathBuf, after: Arc<Vec<u8>>) {
    thread::spawn(move || {
        let _mutation = MUTATIONS.lock().unwrap();
        let before = Arc::new(fs::read(&path).unwrap());
        publish_checked(&path, before, after, Instant::now()).unwrap();
    })
    .join()
    .unwrap();
}

#[test]
fn report_pins_open_and_late_volumes_across_repeated_publications() {
    let f = Fixture::new();
    let guard = Guard::begin(&f.root).unwrap();
    let base = epoch().unwrap();
    assert_eq!(value(&f.a), 7);
    // Beginning/opening only holds a file, not a complete archive image.
    CURRENT.with(|s| {
        assert!(
            s.borrow().as_ref().unwrap().pins.lock().unwrap()[&path_key(&f.a)]
                .snapshot
                .bytes
                .get()
                .is_none()
        )
    });
    publish(f.a.clone(), f.change(8));
    publish(f.b.clone(), f.change(8));
    assert_eq!(value(&f.a), 7);
    assert_eq!(value(&f.b), 7);
    assert_eq!(image(&f.b).unwrap().unwrap().as_slice(), f.old.as_slice());
    publish(f.a.clone(), f.change(9));
    publish(f.b.clone(), f.change(9));
    assert_eq!(value(&f.a), 7);
    assert_eq!(value(&f.b), 7);
    assert_eq!(epoch(), Some(base));
    assert_eq!(generation(&f.a), Some(0));
    drop(guard);
    assert_eq!(value(&f.a), 9);
    assert_eq!(value(&f.b), 9);
    assert!(super::super::generation(&f.a) > 0);
}

#[test]
fn preview_view_resumes_on_another_worker_and_keeps_late_volumes() {
    let f=Fixture::new();
    let guard=Guard::begin(&f.root).unwrap();
    let token=capture().unwrap();
    assert_eq!(value(&f.a),7);
    drop(guard);
    publish(f.a.clone(),f.change(8)); publish(f.b.clone(),f.change(9));
    let root=f.root.clone(); let a=f.a.clone(); let b=f.b.clone();
    thread::spawn(move || {
        let _guard=Guard::resume(&root,token).unwrap();
        assert_eq!(value(&a),7); assert_eq!(value(&b),7);
    }).join().unwrap();
    assert_eq!(value(&f.a),8); assert_eq!(value(&f.b),9);
    assert!(!active());
}

#[cfg(windows)]
#[test]
fn report_keeps_one_snapshot_when_windows_path_prefix_changes() {
    let f = Fixture::new();
    let ordinary = PathBuf::from(f.a.to_str().unwrap().strip_prefix(r"\\?\").unwrap());
    let guard = Guard::begin(&f.root).unwrap();
    assert_eq!(value(&ordinary), 7);
    publish(f.a.clone(), f.change(8));
    assert_eq!(value(&ordinary), 7);
    assert_eq!(value(&f.a), 7);
    publish(ordinary.clone(), f.change(9));
    assert_eq!(value(&ordinary), 7);
    assert_eq!(value(&f.a), 7);
    CURRENT.with(|s| assert_eq!(s.borrow().as_ref().unwrap().pins.lock().unwrap().len(), 1));
    drop(guard);
    assert_eq!(value(&ordinary), 9);
    assert_eq!(value(&f.a), 9);
}

#[test]
fn overlapping_reports_keep_different_epochs_and_release_pins() {
    let f = Fixture::new();
    let first = Guard::begin(&f.root).unwrap();
    let weak = CURRENT.with(|s| Arc::downgrade(s.borrow().as_ref().unwrap()));
    publish(f.a.clone(), f.change(8));
    let (ready_tx, ready_rx) = mpsc::channel();
    let (go_tx, go_rx) = mpsc::channel();
    let root = f.root.clone();
    let path = f.a.clone();
    let second = thread::spawn(move || {
        let _guard = Guard::begin(&root).unwrap();
        ready_tx.send(()).unwrap();
        go_rx.recv().unwrap();
        // Not opened until after the next publication.
        assert_eq!(value(&path), 8);
    });
    ready_rx.recv().unwrap();
    publish(f.a.clone(), f.change(9));
    go_tx.send(()).unwrap();
    second.join().unwrap();
    assert_eq!(value(&f.a), 7);
    drop(first);
    assert!(weak.upgrade().is_none());
    assert!(!active());
    let _next = Guard::begin(&f.root).unwrap();
    assert_eq!(value(&f.a), 9);
}

#[test]
fn report_sees_before_atomic_cascade_and_next_report_sees_after() {
    let f = Fixture::new();
    let guard = Guard::begin(&f.root).unwrap();
    let root = f.root.clone();
    let a = f.a.clone();
    let b = f.b.clone();
    let old = f.old.clone();
    let new = f.change(13);
    thread::spawn(move || {
        let tx = cascade::Transaction::begin(&root).unwrap();
        cascade::stage(&a, old.clone(), new.clone()).unwrap();
        cascade::stage(&b, old, new).unwrap();
        tx.commit().unwrap();
    })
    .join()
    .unwrap();
    assert_eq!(value(&f.a), 7);
    assert_eq!(value(&f.b), 7);
    drop(guard);
    let _next = Guard::begin(&f.root).unwrap();
    assert_eq!(value(&f.a), 13);
    assert_eq!(value(&f.b), 13);
}

#[test]
fn report_view_is_read_only_and_dropped_on_error() {
    let f = Fixture::new();
    let result = (|| -> Result<(), String> {
        let _guard = Guard::begin(&f.root)?;
        assert!(super::super::reserve(&f.a).is_err());
        assert!(cascade::Transaction::begin(&f.root).is_err());
        assert!(Guard::begin(&f.root).is_err());
        Err("cancelled".into())
    })();
    assert!(result.is_err());
    assert!(!active());
    assert_eq!(fs::read(&f.a).unwrap(), *f.old);
}

#[test]
fn new_file_open_never_reuses_a_frozen_identity() {
    let f = Fixture::new();
    let _publication = PUBLICATION.write().unwrap();
    let file = File::open(&f.a).unwrap();
    let first = snapshot::register(&file).unwrap();
    snapshot::freeze_shared(&file, &f.old).unwrap();
    let next = snapshot::register(&file).unwrap();
    assert!(!Arc::ptr_eq(&first, &next));
    assert!(next.bytes.get().is_none());
    assert!(Arc::ptr_eq(&next, &snapshot::register(&file).unwrap()));
    assert_eq!(first.bytes.get().unwrap().as_slice(), f.old.as_slice());
}

#[test]
fn report_preserves_size_and_header_through_full_replacement() {
    let f = Fixture::new();
    let guard = Guard::begin(&f.root).unwrap();
    assert_eq!(value(&f.a), 7);
    let mut changed = (*f.old).clone();
    changed.resize(1_000_000, 19);
    changed[1000..140_000].fill(19);
    changed[0x21..0x23].copy_from_slice(&9u16.to_le_bytes());
    assert!(journal::plan(&f.old, &changed).is_none());
    publish(f.a.clone(), Arc::new(changed));
    assert_eq!(
        MainKey::open(&f.a).unwrap().snapshot_size(),
        f.old.len() as u64
    );
    assert_eq!(crate::db::volume::metadata(&f.a, 1).unwrap().update, 0);
    assert_eq!(value(&f.a), 7);
    drop(guard);
    assert_eq!(MainKey::open(&f.a).unwrap().snapshot_size(), 1_000_000);
    assert_eq!(crate::db::volume::metadata(&f.a, 1).unwrap().update, 9);
    assert_eq!(value(&f.a), 19);
}
