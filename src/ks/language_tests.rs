use super::*;
include!("language_cases.rs");
include!("numeric_cases.rs");
include!("bytecode_cases.rs");

#[test]
fn remaining_bytecode_matches_kodweb_53() {
    for &(name, _, expected, code) in BYTECODE_CASES {
        let ast = crate::ks::compiled::parse(code).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(Runtime::new("/test").run(&ast).unwrap_or_else(|e| panic!("{name}: {e}")), expected, "{name}");
    }
}

#[test]
fn remaining_bytecode_source_matches_kodweb_53() {
    for &(name, source, expected, _) in BYTECODE_CASES {
        // Native named nested functions are global bytecode declarations;
        // the source interpreter retains lexical closures.
        if name == "local_capture" { continue; }
        let ast = parser::parse(source).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(Runtime::new("/test").run(&ast).unwrap_or_else(|e| panic!("{name}: {e}")), expected, "{name}");
    }
}

#[test]
fn synchronized_bytecode_keeps_lock_and_rejects_truncated_header() {
    let code = BYTECODE_CASES.iter().find(|c| c.0 == "synchronized").unwrap().3;
    let ast = crate::ks::compiled::parse(code).unwrap();
    assert!(matches!(&ast[0], Stmt::Synchronized(inner) if matches!(inner.as_ref(), Stmt::Function(..))));
    // The name and the four-byte entry address are required, even when the
    // body is never called. Previously opcode 0x37 consumed no payload.
    let name_length = code[8] as usize;
    assert!(crate::ks::compiled::parse(&code[..9 + name_length + 3]).is_err());
}

#[test]
fn continue_unwind_rejects_invalid_destination() {
    let mut code = vec![0u8; 14];
    code[6..8].copy_from_slice(&0x3eu16.to_le_bytes());
    code[8..12].copy_from_slice(&(-1i32).to_le_bytes());
    assert!(crate::ks::compiled::parse(&code).unwrap_err().contains("boundary"));
    assert!(crate::ks::compiled::parse(&code[..13]).unwrap_err().contains("truncated"));
}

#[test]
fn numeric_source_matches_kodweb_53() {
    for &(name, source, expected, _) in NUMBER_CASES {
        let ast = parser::parse(source).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(Runtime::new("/test").run(&ast).unwrap(), expected, "{name}");
    }
}

#[test]
fn numeric_bytecode_matches_kodweb_53() {
    for &(name, _, expected, code) in NUMBER_CASES {
        let ast = crate::ks::compiled::parse(code).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(Runtime::new("/test").run(&ast).unwrap(), expected, "{name}");
    }
}

#[test]
fn json_retains_integer_precision_and_real_type() {
    let source = r#"var a=KJSON.parse('9007199254740993'); var b=KJSON.parse('9.0'); Output().PrintS(KJSON.stringify(a), '|', b/2);"#;
    assert_eq!(Runtime::new("/test").run(&parser::parse(source).unwrap()).unwrap(), "9007199254740993|4.5");
}

#[test]
fn source_matches_kodweb_53_reference_programs() {
    for &(name, source, expected, _) in CASES {
        let ast = parser::parse(source).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(Runtime::new("/test").run(&ast).unwrap(), expected, "{name}");
    }
}

#[test]
fn bytecode_matches_kodweb_53_reference_programs() {
    for &(name, _, expected, code) in CASES {
        let ast = crate::ks::compiled::parse(code).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(Runtime::new("/test").run(&ast).unwrap(), expected, "{name}");
    }
}

#[test]
fn compiled_handlers_cannot_swallow_execution_budget_errors() {
    let code = CASES.iter().find(|c| c.0 == "catch_finally").unwrap().3;
    let ast = crate::ks::compiled::parse(code).unwrap();
    let mut runtime = Runtime::new("/test");
    runtime.set_instruction_limit(3);
    assert!(runtime.render(&ast).unwrap_err().contains("budget exceeded"));
    assert!(runtime.caught.is_empty());
}

#[test]
fn compiled_with_unwinds_on_host_failure() {
    let mut code = CASES.iter().find(|c| c.0 == "with_object").unwrap().3.to_vec();
    let at = code.windows(6).position(|bytes| bytes == b"Output").unwrap();
    code[at..at + 6].copy_from_slice(b"Absent");
    let ast = crate::ks::compiled::parse(&code).unwrap();
    let mut runtime = Runtime::new("/test");
    assert!(runtime.render(&ast).is_err());
    assert!(runtime.with_objects.is_empty());
    assert_eq!(runtime.render(&parser::parse("Output().PrintS('ok');").unwrap()).unwrap(), "ok");
}

#[test]
fn malformed_bytecode_does_not_execute() {
    let mut unknown = vec![0; 8];
    unknown[6..8].copy_from_slice(&0xffffu16.to_le_bytes());
    assert!(crate::ks::compiled::parse(&unknown).unwrap_err().contains("opcode"));
    let mut branch = vec![0; 12];
    branch[6..8].copy_from_slice(&0x23u16.to_le_bytes());
    branch[8..12].copy_from_slice(&(-1i32).to_le_bytes());
    assert!(crate::ks::compiled::parse(&branch).unwrap_err().contains("boundary"));
    let mut string = vec![0; 11];
    string[6..8].copy_from_slice(&0x34u16.to_le_bytes());
    string[8..10].copy_from_slice(&10u16.to_le_bytes());
    assert!(crate::ks::compiled::parse(&string).unwrap_err().contains("truncated"));
}
