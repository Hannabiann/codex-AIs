use super::*;

#[test]
fn cascade_new_archive_is_removed_on_failed_publication() {
    let f = Fixture::new();
    fs::remove_file(&f.kod).unwrap();
    TEST_FAULT.with(|p| *p.borrow_mut() = Some("published:2".into()));
    assert!(f.transaction().commit().is_err());
    assert!(!f.kod.exists());
    assert_eq!(fs::read(&f.a).unwrap(), *f.before);
    assert_eq!(fs::read(&f.b).unwrap(), *f.before);
}

#[test]
fn cascade_completed_cleanup_never_undoes_later_writes() {
    let f = Fixture::new();
    let dir = f.crash(Some(13));
    let manifest = fs::read(dir.join("manifest")).unwrap();
    finish(&dir, &manifest).unwrap();
    let newer = vec![19; 65536];
    fs::write(&f.a, &newer).unwrap();
    assert_eq!(recover_root(&f.root).unwrap(), 0);
    assert_eq!(fs::read(&f.a).unwrap(), newer);
}

#[test]
fn cascade_unrelated_write_forces_retry_to_cover_new_links() {
    let f = Fixture::new();
    let tx = f.transaction();
    let other = f.root.join("other.db4");
    fs::write(&other, b"new reference").unwrap();
    {
        let _m = MUTATIONS.lock().unwrap();
        published_generation(&other, 13).unwrap();
    }
    assert!(is_conflict(&tx.commit().unwrap_err()));
    f.verify(false);
    assert_eq!(fs::read(other).unwrap(), b"new reference");
}

struct Fixture {
    root: PathBuf,
    a: PathBuf,
    b: PathBuf,
    kod: PathBuf,
    before: Arc<Vec<u8>>,
    after: Arc<Vec<u8>>,
}
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "codex-cascade-test-{}-{}",
            std::process::id(),
            tick()
        ));
        fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        fs::create_dir(root.join("DelObject")).unwrap();
        let a = root.join("a.db4");
        let b = root.join("b.db4");
        let kod = root.join("DelObject/123.kod");
        let before = Arc::new(vec![7; 65536]);
        let mut after = (*before).clone();
        after[12000] = 42;
        let after = Arc::new(after);
        fs::write(&a, before.as_slice()).unwrap();
        fs::write(&b, before.as_slice()).unwrap();
        fs::write(&kod, b"old archive").unwrap();
        Self {
            root,
            a,
            b,
            kod,
            before,
            after,
        }
    }
    fn transaction(&self) -> Transaction {
        let tx = Transaction::begin(&self.root).unwrap();
        stage(&self.a, self.before.clone(), self.after.clone()).unwrap();
        stage(&self.b, self.before.clone(), self.after.clone()).unwrap();
        fs::write(archive(&self.kod).unwrap().unwrap(), b"new archive").unwrap();
        tx
    }
    fn verify(&self, committed: bool) {
        let expected = if committed { &self.after } else { &self.before };
        assert_eq!(fs::read(&self.a).unwrap().as_slice(), expected.as_slice());
        assert_eq!(fs::read(&self.b).unwrap().as_slice(), expected.as_slice());
        assert_eq!(
            fs::read(&self.kod).unwrap(),
            if committed {
                b"new archive"
            } else {
                b"old archive"
            }
        );
    }
    fn crash(&self, commit_bytes: Option<usize>) -> PathBuf {
        let tx = self.transaction();
        let state = CURRENT.with(|s| s.borrow_mut().take()).unwrap();
        drop(tx);
        let (entries, manifest) = prepare(&state).unwrap();
        save(&state.directory.join("applying"), &marker(&manifest)).unwrap();
        {
            let _mutation = MUTATIONS.lock().unwrap();
            let _p = PUBLICATION.write().unwrap();
            for e in entries
                .iter()
                .take(if commit_bytes.is_some() { 3 } else { 1 })
            {
                if e.volume {
                    publish_checked_inner(
                        &e.path,
                        e.before.as_ref().unwrap().clone(),
                        e.after.clone(),
                        std::time::Instant::now(),
                        true,
                    )
                    .unwrap()
                } else {
                    install_archive(&e.path, Some(e.after.as_slice())).unwrap()
                }
            }
        }
        if let Some(n) = commit_bytes {
            let m = marker(&manifest);
            save(&state.directory.join("commit"), &m[..n.min(m.len())]).unwrap();
        }
        let directory = state.directory.clone();
        drop(state);
        directory
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        TEST_FAULT.with(|f| *f.borrow_mut() = None);
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn cascade_drafts_are_private_and_drop_restores_archives() {
    let f = Fixture::new();
    let tx = f.transaction();
    f.verify(false);
    assert_eq!(image(&f.a).unwrap().as_slice(), f.after.as_slice());
    let path = f.a.clone();
    std::thread::spawn(move || {
        assert!(!active());
        assert!(image(&path).is_none());
        assert_eq!(fs::read(path).unwrap()[12000], 7);
    })
    .join()
    .unwrap();
    drop(tx);
    f.verify(false);
    assert!(!active());
    assert_eq!(fs::read_dir(f.root.join(DIRECTORY)).unwrap().count(), 0);
}
#[test]
fn cascade_commits_all_volumes_and_archives_once() {
    let f = Fixture::new();
    let control = Arc::new(crate::execution::Control::default());
    let _scope = crate::execution::Scope::enter(control.clone());
    f.transaction().commit().unwrap();
    f.verify(true);
    assert_eq!(control.commits(), 1);
    assert_eq!(recover_root(&f.root).unwrap(), 0);
}
#[test]
fn cascade_publication_failure_rolls_back_and_postcommit_failure_redoes() {
    for phase in ["published:0", "published:1", "published:2", "committed"] {
        let f = Fixture::new();
        TEST_FAULT.with(|p| *p.borrow_mut() = Some(phase.into()));
        let result = f.transaction().commit();
        assert_eq!(result.is_ok(), phase == "committed", "{phase}: {result:?}");
        f.verify(phase == "committed");
        TEST_FAULT.with(|p| *p.borrow_mut() = None);
    }
}
#[test]
fn cascade_cancel_before_commit_changes_nothing() {
    let f = Fixture::new();
    let control = Arc::new(crate::execution::Control::default());
    let _scope = crate::execution::Scope::enter(control.clone());
    let tx = f.transaction();
    control.cancel();
    assert!(tx.commit().is_err());
    f.verify(false);
    assert_eq!(control.commits(), 0);
}
#[test]
fn cascade_recovery_undo_redo_and_torn_decision_are_idempotent() {
    for n in [None, Some(0), Some(7), Some(12), Some(13)] {
        let f = Fixture::new();
        f.crash(n);
        assert_eq!(recover_root(&f.root).unwrap(), 1);
        f.verify(n == Some(13));
        assert_eq!(recover_root(&f.root).unwrap(), 0);
    }
}
#[test]
fn cascade_corrupt_manifest_is_retained_without_touching_data() {
    let f = Fixture::new();
    let dir = f.crash(None);
    let before_a = fs::read(&f.a).unwrap();
    let p = dir.join("manifest");
    let mut m = fs::read(&p).unwrap();
    m[20] ^= 1;
    fs::write(&p, m).unwrap();
    assert!(recover_root(&f.root).is_err());
    assert!(dir.exists());
    assert_eq!(fs::read(&f.a).unwrap(), before_a);
}
#[test]
fn cascade_conflict_preserves_concurrent_change() {
    let f = Fixture::new();
    let tx = f.transaction();
    let mut changed = (*f.before).clone();
    changed[9000] = 1;
    fs::write(&f.a, &changed).unwrap();
    let error = tx.commit().unwrap_err();
    assert!(is_conflict(&error));
    assert_eq!(fs::read(&f.a).unwrap(), changed);
    assert_eq!(fs::read(&f.b).unwrap(), *f.before);
    assert_eq!(fs::read(&f.kod).unwrap(), b"old archive");
}
#[test]
fn cascade_rejects_escaping_destinations_and_corrupt_images() {
    let f = Fixture::new();
    assert!(destination(&f.root, "../other.db4", true).is_err());
    assert!(destination(&f.root, "a.db4", false).is_err());
    let dir = f.crash(None);
    let p = dir.join("0.before");
    fs::write(&p, b"corrupt").unwrap();
    assert!(recover_root(&f.root).is_err());
    assert!(dir.exists());
}
