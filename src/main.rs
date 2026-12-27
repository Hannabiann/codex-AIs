mod auth;
mod classifier_html;
mod distribution_html;
mod db;
mod document;
mod execution;
mod file_identity;
mod deletion_preview;
mod http_form;
mod ks;
mod ks_policy;
mod monitor;
mod resource_monitor;
mod listen_config;
mod product;
mod rich_text;
mod runtime_logs;
mod server;
mod shutdown;
mod settings;
mod vm;
mod worker_config;
mod pool_layout;
use std::{path::PathBuf, sync::Arc};
// A bytecode block is a binary companion of a text attribute. Plain
// binary attachments can use the same wrapper, including a zero tag.
// Consult the local schema first; inherited attributes may be absent.
fn audit_program_field(schema: &db::schema::Schema, area: u16, id: u16) -> bool {
    schema.areas.get(&area).and_then(|a| a.fields.get(&id)).map_or_else(
        || db::writer::kod::program_fields(area).contains(&id),
        |f| f.kind == 4,
    )
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let result = run().await;
    if let Err(error) = &result { runtime_logs::error("server", &error.to_string()); }
    result
}
async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    let command = args.get(1).map(String::as_str).unwrap_or("serve");
    if matches!(command, "--version" | "-V") {
        println!("{} {}", product::NAME, product::version());
        return Ok(());
    }
    if matches!(command, "--help" | "-h" | "help") {
        println!(
            "codex-AIs [serve]\n\
             Start the HTTP server without arguments or use serve.\n\
             KODEKS_DATA_DIR selects the data directory. KODEKS_TRACE=1 traces library loads.\n\n\
             Inspection\n  inspect\n  diagnose [URL] (default /20a/)\n  inspect-schema VOLUME [AREA]\n  lookup-oid VOLUME OID\n  inspect-oid VOLUME OID\n\n\
             KS tools\n  compile-ks SOURCE OUTPUT [utf8|cp1251]\n  check-ks FILE [utf8|cp1251]\n  run-ks FILE [utf8|cp1251]\n  check-ks-code BYTECODE_FILE\n  run-ks-code BYTECODE_FILE\n  audit-ks VOLUME\n  audit-ks-code VOLUME [EXPORT_DIRECTORY]\n  audit-kod-code VOLUME\n  test-indexes VOLUME_PATH\n  reindex VOLUME_PATH\n\n\
             Export\n  export-kod VOLUME OID OUTPUT.kod (offline volume, new file only)\n  extract VOLUME OBJECT source|code OUTPUT\n  extract-oid VOLUME OID OUTPUT\n  preview-oid VOLUME OID OUTPUT.html\n  export-attr VOLUME OID ATTR_ID WIRE_TYPE raw|metadata|rtf OUTPUT\n\n\
             Recovery\n  recover DATA_ROOT [--dry-run]"
        );
        return Ok(());
    }
    if command == "export-kod" {
        let [volume, id, output] = &args[2..] else {
            return Err("usage: codex-AIs export-kod VOLUME_PATH OID OUTPUT.kod".into());
        };
        let oid = id.parse::<u32>()?;
        let size = db::writer::kod::export_file(volume.as_ref(), oid, output.as_ref())?;
        println!("Exported OID {oid}: {size} bytes");
        return Ok(());
    }
    if command == "recover" {
        let root = args
            .get(2)
            .ok_or("usage: codex-AIs recover DATA_ROOT [--dry-run]")?;
        let dry_run = match args.get(3).map(String::as_str) {
            None => false,
            Some("--dry-run") => true,
            Some(_) => return Err("usage: codex-AIs recover DATA_ROOT [--dry-run]".into()),
        };
        let root = std::path::Path::new(root);
        if dry_run {
            let preview = db::writer::cleanup_orphan_locks_detailed(root, true)?;
            println!(
                "Dry run: would remove {} orphan DB40 locks",
                preview.candidates.len()
            );
            for path in preview.candidates {
                println!("Would remove {}", path.display());
            }
            return Ok(());
        }
        let count = db::writer::recover_directory(root)?;
        db::writer::cleanup_volume_locks();
        let locks = db::writer::cleanup_orphan_locks(root)?;
        println!("Recovered {count} DB40 journals; removed {locks} orphan DB40 locks");
        return Ok(());
    }
    if command == "audit-local-paths" {
        let root = args.get(2).ok_or("usage: audit-local-paths DATA_ROOT")?;
        let engine = db::Db4Engine::init_from_config_root(root)?;
        fn visit(reg: &db::registry::Registry, id: u32, parent: &str) -> Result<(), String> {
            let key = reg.key(id)?;
            let path = format!("{parent}/{}", key.name);
            for v in &key.values {
                if v.value.contains(":\\") || v.value.starts_with("\\\\") {
                    println!("{path}/{}\t{:?}", v.name, v.value);
                }
            }
            for child in &key.children {
                visit(reg, *child, &path)?;
            }
            Ok(())
        }
        visit(&engine.registry, engine.registry.root, "")?;
        for d in &engine.virtual_dirs {
            if d.path.trim_end_matches('/') == "/99" {
                println!(
                    "/99: mapped_to={}, bases={:?}, properties={:?}",
                    d.mapped_to, d.bases, d.properties
                );
            }
        }
        return Ok(());
    }
    if command == "test-indexes" {
        let path = args.get(2).ok_or("usage: test-indexes VOLUME_PATH")?;
        let errors = db::writer::test_indexes(std::path::Path::new(path))?;
        if errors.is_empty() { println!("Index test passed: no broken indexes"); }
        else {
            for (area, attr) in &errors { println!("broken index: area={area}, attr={attr}"); }
            return Err("index test found broken indexes".into());
        }
        return Ok(());
    }
    if command == "reindex" {
        let path = args.get(2).ok_or("usage: reindex VOLUME_PATH")?;
        db::writer::reindex(std::path::Path::new(path))?;
        println!("Reindex completed: {path}");
        return Ok(());
    }
    if command == "inspect-word-index" {
        let path = args.get(2).ok_or("usage: inspect-word-index VOLUME [OID]")?;
        let oid = args.get(3).map(|s| s.parse::<u32>()).transpose()?;
        let mut index = db::mainkey::MainKey::open(std::path::Path::new(path))?;
        for (word, id, frequency) in index.inspect_word_index()? {
            if oid.is_none_or(|oid| oid == id) {
                let hex = word.iter().map(|b| format!("{b:02x}")).collect::<String>();
                println!("{id}\t{frequency}\t{hex}\t{}", db::decode(&word));
            }
        }
        return Ok(());
    }
    if command == "inspect-sql" {
        use ks::database::DatabaseHost;
        if !(6..=7).contains(&args.len()) {
            return Err(
                "usage: inspect-sql DATA_ROOT VIRTUAL_DIR SQL_FILE OUTPUT [MOUNTS_FILE]".into(),
            );
        }
        let engine = Arc::new(
            db::Db4Engine::init_from_config_root(&args[2]).map_err(std::io::Error::other)?,
        );
        let dir = engine
            .resolve_virtual_dir(&args[3])
            .ok_or("virtual directory absent")?
            .clone();
        let mut context =
            db::context::Contexts::new(engine, &dir).map_err(std::io::Error::other)?;
        if let Some(path) = args.get(6) {
            for volume in std::fs::read_to_string(path)?
                .lines()
                .filter(|s| !s.trim().is_empty())
            {
                context
                    .open(0, volume.trim(), &[false, false, true, false])
                    .map_err(|e| std::io::Error::other(format!("{e:?}")))?;
            }
        }
        let query = std::fs::read_to_string(&args[4])?;
        let result = context.select(0, &query).map_err(std::io::Error::other)?;
        let mut out = format!("area={:?}, rows={}\n", result.area, result.oids.len());
        for (i, oid) in result.oids.iter().enumerate().take(1000) {
            out.push_str(&format!(
                "{oid}\t{:?}\t{:?}\n",
                result.cells.get(i),
                context.document_volume(0, *oid).map(|v| v.name)
            ));
        }
        std::fs::write(&args[5], out)?;
        return Ok(());
    }
    if command == "inspect-links" {
        if args.len() != 4 {
            return Err("usage: inspect-links VOLUME_PATH OID".into());
        }
        let r = db::read_file_oid(std::path::Path::new(&args[2]), args[3].parse()?)?
            .ok_or("OID absent")?;
        println!(
            "area={} name={}",
            r.area,
            r.string(1).map(db::decode).unwrap_or_default()
        );
        for f in r.fields.iter() {
            if let db::fields::Value::Integer(n) = f.value {
                println!("{}\t{n}", f.id);
            }
        }
        return Ok(());
    }
    if command == "inspect-host-config" {
        let engine = db::Db4Engine::init_from_config_root(std::env::var("KODEKS_DATA_DIR")?)?;
        for id in &engine.registry.key(engine.registry.root)?.children {
            let key = engine.registry.key(*id)?;
            println!("key: {}", key.name);
            if key.name.to_lowercase().contains("mime") {
                for v in &key.values {
                    println!("{}={}", v.name, v.value);
                }
                for child in &key.children {
                    println!("child: {:?}", engine.registry.key(*child)?);
                }
            }
        }
        for dir in engine
            .virtual_dirs
            .iter()
            .filter(|d| d.path.trim_end_matches('/') == "/20a")
        {
            for (k, v) in &dir.properties {
                if k.to_lowercase().contains("find") || k.to_lowercase().contains("where") {
                    println!("{k}={v:?}");
                }
            }
        }
        return Ok(());
    }
    if command == "extract-forms" {
        if !(4..=5).contains(&args.len()) {
            return Err("usage: extract-forms VOLUME_PATH OUTPUT_DIRECTORY [AREA]".into());
        }
        let path = std::path::Path::new(&args[2]);
        let out = std::path::Path::new(&args[3]);
        std::fs::create_dir_all(out)?;
        let mut catalog = String::new();
        let area = args
            .get(4)
            .map(|s| s.parse::<u16>())
            .transpose()?
            .unwrap_or(1002);
        for oid in db::mainkey::MainKey::open(path)?.area_candidates(area, 10000)? {
            let Some(record) = db::read_file_oid(path, oid)? else {
                continue;
            };
            if record.area != area {
                continue;
            }
            catalog.push_str(&format!(
                "{}\t{}\t{:?}\n",
                oid,
                record.string(1).map(db::decode).unwrap_or_default(),
                record
                    .fields
                    .iter()
                    .filter(|f| f.id == if area == 8 { 20 } else { 3 })
                    .map(|f| format!("{:?}", f.value))
                    .collect::<Vec<_>>()
            ));
            for field in record.fields.iter() {
                if field.wire_type == 4 {
                    use std::io::Write;
                    std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(out.join(format!("{}-{}.ks", oid, field.id)))?
                        .write_all(db::decode(document::bytes(field)?).as_bytes())?;
                }
            }
        }
        std::fs::write(out.join("catalog.tsv"), catalog)?;
        return Ok(());
    }
    if command == "extract-file" {
        if args.len() != 5 {
            return Err("usage: extract-file VOLUME_PATH OBJECT OUTPUT".into());
        }
        let path = std::path::Path::new(&args[2]).canonicalize()?;
        let mut engine = db::Db4Engine::default();
        let (_, key) = engine
            .mount_readonly(
                path.parent().ok_or("volume parent missing")?,
                path.file_name()
                    .ok_or("volume name missing")?
                    .to_str()
                    .ok_or("invalid volume name")?,
            )
            .map_err(std::io::Error::other)?;
        let record = engine
            .named(&key, &args[3])
            .map_err(std::io::Error::other)?
            .ok_or("named source missing")?;
        eprintln!(
            "Exporting source: area={}, OID={:?}, code={}",
            record.area,
            record.integer(0x400),
            record.code().is_some()
        );
        use std::io::Write;
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&args[4])?
            .write_all(record.source().ok_or("no source")?)?;
        return Ok(());
    }
    if command == "inspect-paths" {
        let root = std::env::var("KODEKS_DATA_DIR")?;
        let engine = db::Db4Engine::init_from_config_root(root).map_err(std::io::Error::other)?;
        for id in &engine.registry.key(engine.registry.root)?.children {
            if let Some(path) = engine.registry.query(*id, "Path")? {
                println!("{}\t{}\t{}", id, engine.registry.key(*id)?.name, path.value);
            }
        }
        return Ok(());
    }
    if command == "inspect-registry" {
        if args.len() != 4 {
            return Err("usage: inspect-registry KEY VALUE_NAME".into());
        }
        let root = std::env::var("KODEKS_DATA_DIR")?;
        let engine = db::Db4Engine::init_from_config_root(root).map_err(std::io::Error::other)?;
        let id = engine
            .registry
            .open(&args[2])
            .map_err(std::io::Error::other)?
            .ok_or("registry key absent")?;
        for entry in &engine
            .registry
            .key(id)
            .map_err(std::io::Error::other)?
            .values
        {
            if entry.name == args[3] {
                println!("{}: {:?}", entry.kind, entry.value);
            }
        }
        return Ok(());
    }
    if command == "preview-oid" {
        if args.len() != 5 {
            return Err("usage: preview-oid VOLUME_PATH OID OUTPUT.html".into());
        }
        let record = db::read_file_oid(std::path::Path::new(&args[2]), args[3].parse()?)
            .map_err(std::io::Error::other)?
            .ok_or("OID absent or deleted")?;
        let html = document::plain_html(&record).map_err(std::io::Error::other)?;
        use std::io::Write;
        let mut output = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&args[4])?;
        output.write_all(html.as_bytes())?;
        output.sync_all()?;
        return Ok(());
    }
    if command == "inspect-schema" {
        if !(args.len() == 3 || args.len() == 4) {
            return Err("usage: inspect-schema VOLUME_PATH [AREA_NAME_OR_ID]".into());
        }
        let schema = db::schema::Schema::read(std::path::Path::new(&args[2]))
            .map_err(std::io::Error::other)?;
        let areas = if let Some(key) = args.get(3) {
            vec![schema.area(key).ok_or("area absent from volume schema")?]
        } else {
            schema.areas.values().collect()
        };
        println!("AREA_ID\tAREA_NAME\tFIELD_ID\tFIELD_NAME\tNATIVE_TYPE\tFLAGS\tREFERENCE");
        for a in areas {
            for f in a.fields.values() {
                println!(
                    "{}\t{}\t{}\t{}\t{}\t{}\t{}",
                    a.id, a.name, f.id, f.name, f.kind, f.flags, f.reference
                );
            }
        }
        return Ok(());
    }
    if command == "audit-ks-code" {
        if !(3..=4).contains(&args.len()) {
            return Err("usage: audit-ks-code VOLUME_PATH [EXPORT_DIRECTORY]".into());
        }
        let path = std::path::Path::new(&args[2]);
        let entries = db::mainkey::MainKey::open(path)
            .map_err(std::io::Error::other)?
            .entries(usize::MAX)
            .map_err(std::io::Error::other)?;
        let schema = db::schema::Schema::read(path).map_err(std::io::Error::other)?;
        let export = args.get(3).map(std::path::Path::new);
        if let Some(dir) = export { std::fs::create_dir_all(dir)?; }
        let (mut parsed, mut failed) = (0, 0);
        for entry in entries.into_iter().filter(|e| e.block != u32::MAX) {
            let Some(record) = db::read_file_oid(path, entry.oid).map_err(std::io::Error::other)? else { continue; };
            for (index, field) in record.fields.iter().enumerate() {
                if !audit_program_field(&schema, record.area, field.id) { continue; }
                let Some(data) = field.compiled_code(field.id) else { continue; };
                if let Some(dir) = export {
                    use std::io::Write;
                    let name = format!("{}-{}-{}-{index}.ksbc", record.area, entry.oid, field.id);
                    std::fs::OpenOptions::new().write(true).create_new(true).open(dir.join(name))?.write_all(data)?;
                }
                match ks::compiled::validate(data) {
                    Ok(_) => parsed += 1,
                    Err(error) => {
                        failed += 1;
                        println!("OID {} area {} field {}: {}", entry.oid, record.area, field.id, error);
                    }
                }
            }
        }
        println!("KS bytecode audit: {parsed} parsed, {failed} failures");
        if failed > 0 { return Err("KS bytecode audit has failures".into()); }
        return Ok(());
    }
    if command == "audit-kod-code" {
        if args.len() != 3 { return Err("usage: audit-kod-code VOLUME_PATH".into()); }
        let path=std::path::Path::new(args.get(2).ok_or("usage: audit-kod-code VOLUME_PATH")?);
        let mut reader=db::mainkey::MainKey::open(path).map_err(std::io::Error::other)?;
        let entries=reader.entries(usize::MAX).map_err(std::io::Error::other)?;
        let (mut checked,mut failed)=(0,0);
        for entry in entries.into_iter().filter(|e|e.block!=u32::MAX) {
            let Some(record)=db::read_file_oid(path,entry.oid).map_err(std::io::Error::other)? else {continue;};
            if !db::writer::kod::has_programs(record.area){continue;}
            match db::writer::kod::prepare(&record){Ok(_)=>checked+=1,Err(error)=>{failed+=1;println!("OID {} area {}: {error}",entry.oid,record.area);}}
        }
        println!("KS KOD preparation: {checked} successful, {failed} failures; no writes");
        if failed>0{return Err("KS KOD preparation has failures".into());}
        return Ok(());
    }
    if command == "audit-ks" {
        if args.len() != 3 {
            return Err("usage: audit-ks VOLUME_PATH".into());
        }
        let path = std::path::Path::new(&args[2]);
        let entries = db::mainkey::MainKey::open(path)
            .map_err(std::io::Error::other)?
            .entries(usize::MAX)
            .map_err(std::io::Error::other)?;
        let schema = db::schema::Schema::read(path).map_err(std::io::Error::other)?;
        let (mut parsed, mut failed, mut binary_only, mut no_script) = (0, 0, 0, 0);
        for entry in entries.into_iter().filter(|e| e.block != u32::MAX) {
            let Some(r) = db::read_file_oid(path, entry.oid).map_err(std::io::Error::other)? else {
                continue;
            };
            let mut attrs = std::collections::BTreeSet::new();
            for f in r.fields.iter() {
                if f.compiled_code(f.id).is_some() && audit_program_field(&schema, r.area, f.id) {
                    attrs.insert(f.id);
                }
            }
            // Include source-only scripts, but not the HTML, XML or pictures
            // stored alongside them in other text attributes.
            for &id in db::writer::kod::program_fields(r.area) {
                if r.fields.iter().any(|f| f.id == id && f.wire_type == 4) {
                    attrs.insert(id);
                }
            }
            if attrs.is_empty() && db::writer::kod::has_programs(r.area) {
                no_script += 1;
            }
            for id in attrs {
                let mut sources = r.fields.iter().filter(|f| f.id == id && f.wire_type == 4).peekable();
                if sources.peek().is_none() {
                    binary_only += 1;
                }
                for field in sources {
                    let source = db::decode(document::bytes(field)?);
                    match ks::parser::parse(&source) {
                        Ok(_) => parsed += 1,
                        Err(e) => {
                            failed += 1;
                            println!("OID {} area {} field {}: {}", entry.oid, r.area, id, e);
                        }
                    }
                }
            }
        }
        println!("KS source audit: {parsed} parsed, {failed} syntax failures, {binary_only} compiled-only, {no_script} without script field");
        if failed > 0 {
            return Err("KS source audit has failures".into());
        }
        return Ok(());
    }
    if command == "inspect-oid" || command == "export-attr" {
        let expected = if command == "inspect-oid" { 4 } else { 8 };
        if args.len() != expected {
            return Err("usage: inspect-oid VOLUME_PATH OID | export-attr VOLUME_PATH OID ATTR_ID WIRE_TYPE raw|metadata|rtf OUTPUT".into());
        }
        let record = db::read_file_oid(std::path::Path::new(&args[2]), args[3].parse()?)
            .map_err(std::io::Error::other)?
            .ok_or("OID absent or deleted")?;
        if command == "inspect-oid" {
            print!("{}", document::describe(&record));
        } else {
            let data = document::export(&record, args[4].parse()?, args[5].parse()?, &args[6])
                .map_err(std::io::Error::other)?;
            // Never overwrite a source volume or any existing output file.
            use std::io::Write;
            let mut output = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&args[7])?;
            output.write_all(data)?;
            output.sync_all()?;
            eprintln!("Exported {} bytes", data.len());
        }
        return Ok(());
    }
    if command == "lookup-oid" {
        if args.len() != 4 {
            return Err("usage: lookup-oid VOLUME_PATH OID".into());
        }
        let mut index = db::mainkey::MainKey::open(std::path::Path::new(&args[2]))
            .map_err(std::io::Error::other)?;
        let oid = args[3].parse::<u32>()?;
        match index
            .lookup_including_deleted(oid)
            .map_err(std::io::Error::other)?
        {
            Some(entry) if entry.block == u32::MAX => {
                println!("OID {oid}: deletion marker, checksum {:#x}", entry.checksum)
            }
            Some(entry) => {
                let off = index.record_offset(entry).map_err(std::io::Error::other)?;
                println!(
                    "OID {}: block {}, offset {:#x}, header checksum {:#x}",
                    oid, entry.block, off, entry.checksum
                );
            }
            None => println!("OID {oid}: absent or deleted"),
        }
        println!("Index reads: {}, bytes: {}", index.reads, index.bytes);
        return Ok(());
    }
    if command == "compile-ks" {
        if !(args.len()==4 || args.len()==5 && matches!(args[4].as_str(),"utf8"|"cp1251")) {return Err("usage: compile-ks SOURCE OUTPUT [utf8|cp1251]".into());}
        let bytes=std::fs::read(&args[2])?;
        let source=if args.get(4).is_some_and(|s|s=="cp1251"){db::decode(&bytes)}else{String::from_utf8(bytes)?};
        let code=ks::compiler::compile(&source).map_err(std::io::Error::other)?;
        std::fs::write(&args[3],code)?;
        return Ok(());
    }
    if matches!(command, "check-ks-code" | "run-ks-code") {
        if args.len() != 3 {
            return Err("usage: check-ks-code|run-ks-code BYTECODE_FILE".into());
        }
        let ast = ks::compiled::parse(&std::fs::read(&args[2])?)
            .map_err(std::io::Error::other)?;
        if command == "check-ks-code" {
            println!("KS bytecode parsed: {} top-level statements", ast.len());
        } else {
            print!("{}", ks::runtime::Runtime::new("/test")
                .run(&ast).map_err(std::io::Error::other)?);
        }
        return Ok(());
    }
    if command == "check-ks" || command == "run-ks" {
        if !(args.len() == 3 || args.len() == 4 && matches!(args[3].as_str(), "utf8" | "cp1251")) {
            return Err("usage: check-ks|run-ks FILE [utf8|cp1251]".into());
        }
        let file = args
            .get(2)
            .ok_or("usage: check-ks|run-ks FILE [utf8|cp1251]")?;
        let bytes = std::fs::read(file)?;
        let source = if args.get(3).map(String::as_str) == Some("cp1251") {
            db::decode(&bytes)
        } else {
            String::from_utf8(bytes)?
        };
        let ast = ks::parser::parse(&source).map_err(|e| {
            std::io::Error::other(format!(
                "{}:{}:{}: {}",
                file,
                source[..e.offset.min(source.len())]
                    .bytes()
                    .filter(|&b| b == b'\n')
                    .count()
                    + 1,
                e.offset,
                e.message
            ))
        })?;
        if command == "check-ks" {
            println!("KS parsed: {} top-level statements", ast.len());
        } else {
            print!(
                "{}",
                ks::runtime::Runtime::new("/test")
                    .run(&ast)
                    .map_err(std::io::Error::other)?
            );
        }
        return Ok(());
    }
    match command {
        "serve" | "inspect" if args.len() <= 2 => {}
        "diagnose" if args.len() <= 3 => {}
        "extract-oid" if args.len() == 5 => {}
        "extract" if args.len() == 6 && matches!(args[4].as_str(), "source" | "code") => {}
        _ => {
            return Err(
                "usage: codex-AIs [serve|inspect|extract VOLUME OBJECT source|code OUTPUT]".into(),
            )
        }
    }
    if command == "serve" {
        shutdown::install()?;
    }
    let root = listen_config::data_root(std::env::var_os("KODEKS_DATA_DIR").map(PathBuf::from),
        &std::env::current_exe()?,&std::env::current_dir()?,command=="serve");
    eprintln!(
        "codex-AIs {}; data directory: {}",
        product::version(),
        root.display()
    );
    if matches!(command, "serve" | "diagnose") {
        runtime_logs::initialize(&root).map_err(std::io::Error::other)?;
    }
    let engine = Db4Engine::init_from_config_root(&root).map_err(std::io::Error::other)?;
    match Some(command) {
        Some("diagnose") => {
            let target = args.get(2).map(String::as_str).unwrap_or("/20a/");
            let response = server::route(&engine, target);
            println!("{} {}", response.status, target);
            println!(
                "{}",
                if response.mime.contains("windows-1251") {
                    db::decode(&response.body)
                } else {
                    String::from_utf8_lossy(&response.body).into_owned()
                }
            );
            if response.status != "200 OK" {
                return Err("diagnostic request did not complete successfully".into());
            }
        }
        Some("extract-oid") => {
            let record = engine
                .read_oid(args[3].parse()?, &args[2])
                .map_err(std::io::Error::other)?
                .ok_or("OID not found")?;
            std::fs::write(&args[4], record.source().ok_or("no source field")?)?;
        }
        Some("extract") => {
            if args.len() != 6 {
                return Err("usage: codex-AIs extract VOLUME OBJECT source|code OUTPUT".into());
            }
            let record = engine
                .named(&args[2], &args[3])
                .map_err(std::io::Error::other)?
                .ok_or("object not found")?;
            let bytes = match args[4].as_str() {
                "source" => record.source(),
                "code" => record.code(),
                _ => return Err("kind must be source or code".into()),
            }
            .ok_or("requested field not found")?;
            std::fs::write(&args[5], bytes)?;
            eprintln!("Wrote {} bytes", bytes.len());
        }
        Some("inspect") => {
            for line in &engine.mount_report {
                println!("{line}");
            }
            for d in &engine.virtual_dirs {
                println!("{}\t{}\t{}\t{}", d.path, d.kind, d.mapped_to, d.title);
            }
        }
        Some("serve") => {
            let selected = listen_config::configured(Some(&engine.registry))
                .map_err(std::io::Error::other)?;
            eprintln!("HTTP port: {} ({})", selected.port, selected.source);
            server::run_server(Arc::new(engine), selected.port).await?;
        }
        _ => {
            return Err(
                "commands: inspect | extract VOLUME OBJECT source|code OUTPUT | serve".into(),
            )
        }
    }
    Ok(())
}
use db::Db4Engine;
