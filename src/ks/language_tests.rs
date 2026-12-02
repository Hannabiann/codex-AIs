use super::*;
include!("language_cases.rs");
include!("numeric_cases.rs");
include!("bytecode_cases.rs");
include!("compatibility_cases.rs");
include!("finally_cases.rs");
include!("host_api_cases.rs");
include!("function_argument_cases.rs");
include!("scalar_order_cases.rs");

#[test]
fn scalar_comparison_matrix_matches_native() {
    for compiled in [false, true] {
        for (i, a) in SCALAR_VALUES.iter().enumerate() {
            for (j, b) in SCALAR_VALUES.iter().enumerate() {
                let mut source = format!("var x={a};var y={b};");
                let mut expected = String::new();
                for (k, op) in ["<", ">", "<=", ">=", "==", "!=", "===", "!=="].iter().enumerate() {
                    source.push_str(&format!("Output().PrintS(x{op}y,'|');"));
                    expected.push_str(if SCALAR_COMPARISONS[i*SCALAR_VALUES.len()+j] & (1<<k) != 0 { "True|" } else { "False|" });
                }
                let ast = if compiled {
                    crate::ks::compiled::parse(&crate::ks::compiler::compile(&source).unwrap()).unwrap()
                } else { parser::parse(&source).unwrap() };
                assert_eq!(Runtime::new("/test").run(&ast).as_deref(), Ok(expected.as_str()), "{a}, {b}, compiled={compiled}");
            }
        }
    }
}

#[test]
fn scalar_order_source_and_bytecode_match_native() {
    for &(name, source, expected) in SCALAR_ORDER_CASES {
        for compiled in [false, true] {
            let ast = if compiled {
                crate::ks::compiled::parse(&crate::ks::compiler::compile(source).unwrap()).unwrap()
            } else { parser::parse(source).unwrap() };
            let actual = Runtime::new("/test").run(&ast).unwrap();
            let actual_rows: Vec<_> = actual.split("\\n").collect();
            let expected_rows: Vec<_> = expected.split("\\n").collect();
            assert_eq!(actual_rows.len(), expected_rows.len(), "{name}");
            let differences: Vec<_> = actual_rows.iter().zip(expected_rows).enumerate()
                .filter(|(_, (a, b))| **a != *b).map(|(i, (a,b))| format!("{i}: {a} != {b}")).collect();
            assert!(differences.is_empty(), "{name}, compiled={compiled}: {}", differences.join("\n"));
        }
    }
}

#[test]
fn document_execute_scope_matches_native() {
    for &(name, source, expected) in EXECUTE_SCOPE_CASES {
        for compiled in [false, true] {
            let ast = if compiled {
                crate::ks::compiled::parse(&crate::ks::compiler::compile(source).unwrap()).unwrap()
            } else { parser::parse(source).unwrap() };
            let mut runtime = Runtime::new("/test").with_loader(|oid, attr| {
                assert_eq!(attr, 3);
                Ok(EXECUTE_SCOPE_LIBRARIES.iter().find(|(id, _)| *id == oid).unwrap().1.into())
            });
            assert_eq!(runtime.run(&ast).as_deref(), Ok(expected), "{name}, compiled={compiled}");
        }
    }
}

#[test]
fn function_arguments_source_and_bytecode_match_native() {
    let mut failures = Vec::new();
    for &(name, source, expected) in FUNCTION_ARGUMENT_CASES {
        for compiled in [false, true] {
            let result = (if compiled {
                crate::ks::compiler::compile(source).and_then(|b| crate::ks::compiled::parse(&b))
            } else { parser::parse(source).map_err(|e| e.to_string()) }).and_then(|a| Runtime::new("/test").run(&a));
            if result.as_deref() != Ok(expected) {
                failures.push(format!("{name} compiled={compiled}: {result:?}, expected {expected:?}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn unavailable_ole_component_is_catchable_without_a_fake_object() {
    let source = r#"var component;try{component=new OLEobject('CodexAIs.Nonexistent.Host035');}
        catch(e){Output().PrintS(typeof e,':',e.Code,':',e.errText.indexOf('not implemented')>=0,'|');}
        Output().PrintS(typeof component);"#;
    for compiled in [false, true] {
        let ast = if compiled {
            crate::ks::compiled::parse(&crate::ks::compiler::compile(source).unwrap()).unwrap()
        } else { parser::parse(source).unwrap() };
        assert_eq!(Runtime::new("/test").run(&ast).unwrap(), "Error:7075:True|undefined");
    }
}

#[test]
fn host_api_source_and_emitted_bytecode_match_native() {
    let mut failures = Vec::new();
    for &(name, source, expected) in HOST_API_CASES {
        let expected = if !cfg!(windows) && name.contains("path") {
            expected.replace('\\', "/")
        } else { expected.to_owned() };
        for compiled in [false, true] {
            let result = (if compiled {
                crate::ks::compiler::compile(source).and_then(|b| crate::ks::compiled::parse(&b))
            } else { parser::parse(source).map_err(|e| e.to_string()) }).and_then(|a| Runtime::new("/test").run(&a));
            if result.as_deref() != Ok(expected.as_str()) {
                failures.push(format!("{name} compiled={compiled}: {result:?}, expected {expected:?}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn jdbc_host_errors_are_catchable_in_source_and_bytecode() {
    let source = r#"var c=DriverManager.getConnection();var s=c.prepareStatement('SELECT OID FROM "test"');s.execute();var r=s.getResultSet();r.next();
        try {r.getObject(1);} catch(e) {Output().PrintS(typeof e,':',e.Code,':',e.errText,'|');}
        try {c.close();} catch(e) {Output().PrintS(typeof e,':',e.Code,':',e.errText);}"#;
    for compiled in [false, true] {
        let ast = if compiled {
            crate::ks::compiled::parse(&crate::ks::compiler::compile(source).unwrap()).unwrap()
        } else { parser::parse(source).unwrap() };
        let result = Runtime::new("/test").with_query(|_| Ok(vec![17])).run(&ast).unwrap();
        assert_eq!(result, "Error:668:Ошибка выполнения SQL 22018 \nНевозможное преобразование: Object|Error:7010:");
    }
}

#[test]
fn source_and_bytecode_execute_share_context_and_unwind() {
    for compiled in [false, true] {
        for explicit in [false, true] {
            let mut runtime = Runtime::new("/test");
            let object = Rc::new(RefCell::new(HashMap::new()));
            let context = explicit.then(|| Value::Object(object.clone()));
            let source = "var privateValue=41;answer=41;this.member=17;function result(){return answer+1;}return result();";
            let ast = if compiled {
                crate::ks::compiled::parse(&crate::ks::compiler::compile(source).unwrap()).unwrap()
            } else { parser::parse(source).unwrap() };
            let result = runtime.execute_in_context(context.clone(), |r| r.list(&ast)).unwrap();
            assert!(equal(&result, &Value::integer(42)), "compiled={compiled}, explicit={explicit}");
            let answer = runtime.get("answer").unwrap();
            assert!(equal(&answer, &Value::integer(41)));
            assert!(matches!(runtime.get("privateValue").unwrap(), Value::Null));
            assert!(matches!(runtime.get("result").unwrap(), Value::Function(_)));
            if explicit {
                assert!(object.borrow().get("answer").is_none());
                assert!(equal(object.borrow().get("member").unwrap(), &Value::integer(17)));
            }
            let error_source = "throw 'expected';";
            let ast = if compiled {
                crate::ks::compiled::parse(&crate::ks::compiler::compile(error_source).unwrap()).unwrap()
            } else { parser::parse(error_source).unwrap() };
            assert!(runtime.execute_in_context(context, |r| r.list(&ast)).is_err());
            assert_eq!(runtime.include_depth, 0);
            assert_eq!(runtime.scopes.len(), 1);
        }
    }
}

#[test]
fn single_trailing_parenthesis_in_direct_case_expression_matches_native() {
    for (source,expected) in [
        ("function f(){switch(3){case 3:Output().PrintS('A'));break;}Output().PrintS('B');}f();","AB"),
        ("switch(1){case 1:var x=2;x++);Output().PrintS(x);break;}","3"),
    ] {
        assert_eq!(Runtime::new("/test").run(&parser::parse(source).unwrap()).unwrap(),expected);
        let code=crate::ks::compiler::compile(source).unwrap();
        assert_eq!(Runtime::new("/test").run(&crate::ks::compiled::parse(&code).unwrap()).unwrap(),expected);
    }
    for source in ["Output().PrintS('A'));", "var x=3);", "function f(){Output().PrintS('A'));}",
        "switch(1){case 1:Output().PrintS('A')));break;}", "switch(1){case 1:var x=3);break;}",
        "switch(1){case 1:{Output().PrintS('A'));}break;}", "switch(1){case 1:if(true)Output().PrintS('A'));break;}"] {
        assert!(parser::parse(source).is_err(),"{source}");
    }
}

#[test]
fn emitted_bytecode_matches_native_language_references() {
    let mut failures=Vec::new();
    for &(name,source,expected,_) in COMPATIBILITY_CASES.iter().chain(FINALLY_STRING_CASES).chain(NUMBER_CASES).chain(CASES).chain(BYTECODE_CASES) {
        let result=crate::ks::compiler::compile(source).and_then(|b|crate::ks::compiled::parse(&b)).and_then(|a|{let mut rt=Runtime::new("/test");rt.set_instruction_limit(1_000_000);rt.run(&a)});
        if result.as_deref()!=Ok(expected){failures.push(format!("{name}: {result:?}, expected {expected:?}"));}
    }
    assert!(failures.is_empty(),"{}",failures.join("\n"));
}

#[test]
fn preview_stream_does_not_require_postal_report_mode() {
    for preview in [false, true] {
        let (sender, mut receiver) = crate::server::streaming::channel();
        let mut runtime = Runtime::new("/test");
        runtime.enable_report_stream(sender, preview);
        let body = runtime.render(&parser::parse("Output().PrintS('preview');").unwrap()).unwrap();
        if preview {
            assert!(body.is_empty());
            assert!(matches!(receiver.try_recv().unwrap(), crate::server::streaming::Event::Start(_)));
            assert!(matches!(receiver.try_recv().unwrap(), crate::server::streaming::Event::Data(b) if b==b"preview"));
        } else {
            assert_eq!(body, "preview");
            assert!(receiver.try_recv().is_err());
        }
    }
}

#[test]
fn finally_and_string_source_match_kodweb_53() {
    let mut failures = Vec::new();
    for &(name, source, expected, _) in FINALLY_STRING_CASES {
        let ast = parser::parse_named(source, name).unwrap_or_else(|e| panic!("{name}: {e}"));
        let actual = Runtime::new("/test").run(&ast);
        if actual.as_deref() != Ok(expected) { failures.push(format!("{name}: {actual:?}, expected {expected:?}")); }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn finally_and_string_bytecode_match_kodweb_53() {
    let mut failures = Vec::new();
    for &(name, _, expected, code) in FINALLY_STRING_CASES {
        let ast = crate::ks::compiled::parse(code).unwrap_or_else(|e| panic!("{name}: {e}"));
        let actual = Runtime::new("/test").run(&ast);
        if actual.as_deref() != Ok(expected) { failures.push(format!("{name}: {actual:?}, expected {expected:?}")); }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn nonlocal_finally_return_restores_call_state_without_error_diagnostic() {
    for name in ["fin_return_parent", "fin_return_caller_finally", "fin_return_sideeffects", "fin_two_returns_parent"] {
        let (_, source, expected, code) = FINALLY_STRING_CASES.iter().find(|c| c.0 == name).unwrap();
        for ast in [parser::parse_named(source, name).unwrap(), crate::ks::compiled::parse(code).unwrap()] {
            let mut runtime = Runtime::new("/test");
            runtime.profile_functions = true;
            assert_eq!(runtime.render(&ast).unwrap(), *expected, "{name}");
            assert_eq!(runtime.scopes.len(), 1, "{name}");
            assert!(runtime.call_arguments.is_empty() && runtime.with_objects.is_empty() && runtime.caught.is_empty(), "{name}");
            assert!(runtime.function_children.is_empty() && runtime.diagnostics.frames.is_empty(), "{name}");
            assert!(runtime.diagnostics.fault.is_none(), "{name}");
            assert_eq!(runtime.render(&parser::parse("function after(x){return x+1;}Output().PrintS(after(4));").unwrap()).unwrap(), "5");
        }
    }
}

#[test]
fn finally_cannot_replace_budget_failure_with_a_nonlocal_return() {
    let (_, source, _, code) = FINALLY_STRING_CASES.iter().find(|c| c.0 == "fin_return_caller_finally").unwrap();
    for ast in [parser::parse_named(source, "budget").unwrap(), crate::ks::compiled::parse(code).unwrap()] {
        let mut complete = Runtime::new("/test");
        complete.render(&ast).unwrap();
        for limit in 1..complete.steps {
            let mut runtime = Runtime::new("/test");
            runtime.set_instruction_limit(limit);
            assert!(runtime.render(&ast).unwrap_err().contains("budget exceeded"), "limit {limit}");
            assert_eq!(runtime.scopes.len(), 1);
            assert!(runtime.call_arguments.is_empty() && runtime.caught.is_empty());
        }
    }
}

#[test]
fn nonlocal_empty_return_uses_no_content_without_replacing_explicit_status() {
    let (_, source, _, code) = FINALLY_STRING_CASES.iter().find(|c| c.0 == "fin_return_nested_catch").unwrap();
    for ast in [parser::parse_named(source, "empty return").unwrap(), crate::ks::compiled::parse(code).unwrap()] {
        for explicit in [None, Some(202)] {
            let mut runtime = Runtime::new("/test");
            if let Some(code) = explicit { runtime.http_output.borrow_mut().insert("Code".into(), Value::integer(code)); }
            assert_eq!(runtime.render(&ast).unwrap(), "");
            assert_eq!(runtime.response_headers().unwrap().0, explicit.unwrap_or(204) as u16);
        }
    }
}

#[test]
fn compatibility_034_source_matches_kodweb_53() {
    for &(name, source, expected, _) in COMPATIBILITY_CASES {
        // Named-source parsing also preserves the diagnostic wrappers used by
        // production libraries, not just the unlocated CLI representation.
        let ast = parser::parse_named(source, name).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(Runtime::new("/test").run(&ast).unwrap_or_else(|e| panic!("{name}: {e}")), expected, "{name}");
    }
}

#[test]
fn compatibility_034_bytecode_matches_kodweb_53() {
    for &(name, _, expected, code) in COMPATIBILITY_CASES {
        let ast = crate::ks::compiled::parse(code).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(Runtime::new("/test").run(&ast).unwrap_or_else(|e| panic!("{name}: {e}")), expected, "{name}");
    }
}

#[test]
fn sparse_array_enumeration_does_not_allocate_all_positions() {
    let source = "var a=new Array();a[4294967293]=1;for(var k in a){Output().PrintS(k);break;}";
    assert_eq!(Runtime::new("/test").run(&parser::parse(source).unwrap()).unwrap(), "0");
}

#[test]
fn native_boolean_text_keeps_json_boolean_tokens() {
    let source = "function arbitrarySerializer(value){return ''+value;} Output().PrintS(arbitrarySerializer(true),'|',arbitrarySerializer(false),'|',KJSON.stringify(true),'|',KJSON.stringify(false));";
    for compiled in [false, true] {
        let ast = if compiled {
            crate::ks::compiled::parse(&crate::ks::compiler::compile(source).unwrap()).unwrap()
        } else { parser::parse(source).unwrap() };
        assert_eq!(Runtime::new("/test").run(&ast).unwrap(), "True|False|true|false");
    }
}

#[test]
fn named_function_binding_still_rejects_unknown_instructions() {
    let mut code = COMPATIBILITY_CASES.iter().find(|c| c.0 == "named_loop").unwrap().3.to_vec();
    // Own fixture: offset 0xe0 is the alternative 0x2d argument discard.
    assert_eq!(&code[0xe6..0xe8], &0x2du16.to_le_bytes());
    code[0xe6..0xe8].copy_from_slice(&0x25u16.to_le_bytes());
    assert!(crate::ks::compiled::parse(&code).unwrap_err().contains("argument binding"));
}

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
