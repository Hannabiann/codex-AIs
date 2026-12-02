use super::*;

#[test]
#[ignore = "Requires CODEX_TEST_DATA_ROOT; writes only an isolated config.db4 copy"]
fn settings_key_initialization_is_scoped_idempotent_and_preserves_values() {
    let base = std::env::var("CODEX_TEST_DATA_ROOT").expect("CODEX_TEST_DATA_ROOT");
    let engine = crate::db::Db4Engine::init_from_config_root(&base).unwrap();
    let root = engine.registry.root;
    let catalog = engine.registry.key(root).unwrap().children.iter().find_map(|&id| {
        engine.registry.query(id, "Path").unwrap()
            .filter(|e| e.value.trim_end_matches('/') == "/20a")
            .map(|_| format!("SOFTWARE\\Kodeks\\Web\\{}", engine.registry.key(id).unwrap().name))
    }).unwrap();
    let temp = std::env::temp_dir().join(format!("codex-settings-init-{}-{}", std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
    std::fs::create_dir_all(&temp).unwrap();
    let file = temp.join("config.db4");
    std::fs::copy(std::path::Path::new(&base).join("config.db4"), &file).unwrap();
    let runtime = || Runtime::new("/20a").with_data_root(&temp.to_string_lossy())
        .with_registry(&Transaction::open(&file, root).unwrap().registry);
    let leaf = format!("{catalog}\\Настройки\\Проверка совместимости 0.35\\Новый раздел");
    let create = |rt: &mut Runtime<'_>, path: &str| rt.call_host(
        Value::RegistryMethod(root, "CreateKey".into()), vec![Value::String(path.into())], None, "CreateKey".into());
    let mut first = runtime();
    let mut stale = runtime();
    assert!(create(&mut first, &leaf).is_err());
    first.allow_settings_key_initialization();
    assert!(create(&mut first, "SOFTWARE\\Kodeks\\Web\\OtherCatalog\\Настройки\\New").is_err());
    assert!(create(&mut first, "SOFTWARE\\Kodeks\\Web\\Настройки\\New").is_err());
    assert!(create(&mut first, &format!("{catalog}\\Other\\New")).is_err());
    assert!(create(&mut first, &format!("{catalog}\\Настройки\\..\\New")).is_err());
    create(&mut first, &leaf).unwrap();
    let original = std::fs::read(&file).unwrap();
    create(&mut first, &leaf).unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), original);
    let mut tx = Transaction::open(&file, root).unwrap();
    let id = tx.registry.open(&leaf).unwrap().unwrap();
    tx.set(id, "Сохранённое значение", "REG_SZ", Some("Не изменять")).unwrap();
    tx.commit().unwrap();
    stale.allow_settings_key_initialization();
    create(&mut stale, &leaf).unwrap();
    let reg = Transaction::open(&file, root).unwrap().registry;
    assert_eq!(reg.query(id, "Сохранённое значение").unwrap().unwrap().value, "Не изменять");
    assert!(stale.call_host(Value::RegistryMethod(id, "SetValue".into()), vec![
        Value::String("Сохранённое значение".into()), Value::integer(1), Value::String("Forbidden".into())
    ], None, "SetValue".into()).is_err());
    stale.end_request();
    assert!(create(&mut stale, &format!("{leaf}\\AfterEnd")).is_err());

    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let joins = (0..2).map(|i| {
        let (file, temp, leaf, barrier) = (file.clone(), temp.clone(), leaf.clone(), barrier.clone());
        std::thread::spawn(move || {
            let mut rt = Runtime::new("/20a").with_data_root(&temp.to_string_lossy())
                .with_registry(&Transaction::open(&file, root).unwrap().registry);
            rt.allow_settings_key_initialization();
            barrier.wait();
            rt.initialize_settings_key(&[Value::String(format!("{leaf}\\Concurrent{i}").into())]).unwrap();
        })
    }).collect::<Vec<_>>();
    for join in joins { join.join().unwrap(); }
    let reg = Transaction::open(&file, root).unwrap().registry;
    for i in 0..2 { assert!(reg.open(&format!("{leaf}\\Concurrent{i}")).unwrap().is_some()); }
    assert_eq!(reg.query(id, "Сохранённое значение").unwrap().unwrap().value, "Не изменять");
    std::fs::remove_dir_all(&temp).unwrap();
}
