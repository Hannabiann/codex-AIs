//! Portable subset of MSXML used by the stored XML/BRAS libraries.
//! These are data objects, not general COM activation or external resolvers.
use super::*;
use std::collections::BTreeMap;
#[path = "xml_dom.rs"]
mod dom;
#[cfg(test)]
#[path = "xml_dom_extra_tests.rs"]
mod extra_tests;
#[cfg(test)]
#[path = "xml_move_tests.rs"]
mod move_tests;

pub(super) type Handle = Arc<crate::ks::shared_cell::Cell<XmlObject>>;
const NOT_WELL_FORMED: u32 = 0xc00ce223;
const NO_SCHEMA: u32 = 0xc00ce224;
const INVALID_CONTENT: u32 = 0xc00ce014;

fn file_encoding(source: &str) -> Result<&'static encoding_rs::Encoding, String> {
    let prefix = source.trim_start_matches('\u{feff}');
    if !prefix.starts_with("<?xml ") {
        return Ok(encoding_rs::UTF_8);
    }
    let end = prefix.find("?>").ok_or("Invalid XML declaration")?;
    let attrs = parse(&format!("<n {}/>", &prefix[6..end]))?;
    let name = attrs
        .attribute(attrs.root_element().unwrap(), "encoding")
        .unwrap_or("utf-8");
    encoding_rs::Encoding::for_label(name.as_bytes())
        .ok_or_else(|| format!("Unknown XML encoding {name}"))
}
fn decode_file(bytes: &[u8]) -> Result<String, String> {
    let (encoding, skip) = if bytes.starts_with(&[0xff, 0xfe]) {
        (encoding_rs::UTF_16LE, 2)
    } else if bytes.starts_with(&[0xfe, 0xff]) {
        (encoding_rs::UTF_16BE, 2)
    } else if bytes.starts_with(&[b'<', 0, b'?', 0]) {
        (encoding_rs::UTF_16LE, 0)
    } else if bytes.starts_with(&[0, b'<', 0, b'?']) {
        (encoding_rs::UTF_16BE, 0)
    } else {
        // The declaration is ASCII even when the body is Windows-1251.
        let end = bytes
            .windows(2)
            .position(|s| s == b"?>")
            .map(|i| i + 2)
            .unwrap_or(0);
        (
            file_encoding(std::str::from_utf8(&bytes[..end]).map_err(|e| e.to_string())?)?,
            0,
        )
    };
    let (s, _, bad) = encoding.decode(&bytes[skip..]);
    if bad {
        return Err("Invalid encoded XML file".into());
    }
    Ok(s.into_owned())
}
fn encode_file(source: &str) -> Result<Vec<u8>, String> {
    let encoding = file_encoding(source)?;
    if encoding == encoding_rs::UTF_16LE || encoding == encoding_rs::UTF_16BE {
        let little = encoding == encoding_rs::UTF_16LE;
        let mut out = if little {
            vec![0xff, 0xfe]
        } else {
            vec![0xfe, 0xff]
        };
        for c in source.encode_utf16() {
            out.extend_from_slice(&if little {
                c.to_le_bytes()
            } else {
                c.to_be_bytes()
            });
        }
        return Ok(out);
    }
    let (out, _, bad) = encoding.encode(source);
    if bad {
        return Err("XML contains characters outside its declared encoding".into());
    }
    Ok(out.into_owned())
}

#[derive(Clone, Debug, Default)]
struct ParseError {
    code: u32,
    reason: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    const SCHEMA: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="Case"><xs:complexType><xs:sequence><xs:element name="Number" type="xs:nonNegativeInteger"/><xs:element name="Name" type="xs:string" minOccurs="0" maxOccurs="2"/></xs:sequence><xs:attribute name="version" fixed="7" use="required"/></xs:complexType></xs:element></xs:schema>"#;

    fn run(source: &str, compiled: bool) -> String {
        let ast = if compiled {
            crate::ks::compiled::parse(&crate::ks::compiler::compile(source).unwrap()).unwrap()
        } else {
            crate::ks::parser::parse(source).unwrap()
        };
        Runtime::new("/xml-test").render(&ast).unwrap()
    }
    #[test]
    fn dom_views_mutation_xpath_and_reload_match_msxml() {
        for compiled in [false, true] {
            assert_eq!(
                run(
                    r#"
                var d=new OLEobject('Msxml2.DOMDocument.6.0');d.validateOnParse=false;
                d.loadXML('<r><x a="1">one</x><x a="2">two</x></r>');
                var r=d.documentElement;var first=r.firstChild;var live=r.childNodes;var fixed=d.selectNodes('//x');
                var fresh=d.createElement('x');fresh.text='three';r.appendChild(fresh);
                Output().PrintS(live.length,'/',fixed.length,'/',d.selectSingleNode('//x[@a="2"]').text,'/');
                r.removeChild(first);Output().PrintS(first.xml,'/',first.parentNode,'/',live.length,'/');
                var clone=r.cloneNode(true);clone.firstChild.text='changed';Output().PrintS(r.text,'/',clone.text,'/');
                d.loadXML('<new/>');Output().PrintS(r.text,'/',r.parentNode,'/',d.xml);
            "#,
                    compiled
                ),
                "3/2/two/<x a=\"1\">one</x>//2/twothree/changedthree/twothree//<new/>\r\n"
            );
            assert_eq!(
                run(
                    r#"
                var d=new OLEobject('Msxml2.DOMDocument.6.0');d.loadXML('<r xmlns:q="urn:q"><q:x q:a="v"/></r>');
                d.setProperty('SelectionNamespaces','xmlns:p="urn:q"');var x=d.selectSingleNode('//p:x');
                Output().PrintS(x.nodeName,'/',x.namespaceURI,'/',x.attributes.length,'/',x.attributes.item(0).nodeName,'/',x.ownerDocument.nodeName);
            "#,
                    compiled
                ),
                "q:x/urn:q/1/q:a/#document"
            );
            assert_eq!(
                run(
                    r#"
                var d=new OLEobject('Msxml2.DOMDocument.6.0');var t=d.createTextNode('text');var r=d.createElement('r');d.appendChild(r);r.appendChild(t);
                var c=d.createCDATASection('<&');r.appendChild(c);Output().PrintS(d.xml,'/',c.nodeType,'/');
                try{r.appendChild(r);}catch(e){Output().PrintS(e.Code,'/');}
                try{Output().PrintS(d.selectSingleNode('//absent').text);}catch(e){Output().PrintS(e.Code);}
            "#,
                    compiled
                ),
                "<r>text<![CDATA[<&]]></r>\r\n/4/7075/7010"
            );
        }
    }
    #[test]
    fn dom_validation_observes_edits_and_read_only_errors_are_catchable() {
        for compiled in [false, true] {
            let source = format!(
                r#"
                var schema=new OLEobject('Msxml2.DOMDocument.6.0');schema.loadXML('{}');
                var cache=new OLEobject('Msxml2.XMLSchemaCache.6.0');cache.add('',schema);
                var d=new OLEobject('Msxml2.DOMDocument.6.0');d.schemas=cache;d.validateOnParse=false;
                d.loadXML('<Case version="7"><Number>1</Number></Case>');
                Output().PrintS(d.validate().errorCode==0,'/');d.selectSingleNode('//Number').text='-1';
                Output().PrintS(d.validate().errorCode!=0,'/',d.parseError.errorCode,'/');
                try{{d.selectNodes('count(//Case)');}}catch(e){{Output().PrintS(e.Code,'/');}}
                try{{var f=d.loadXML;}}catch(e){{Output().PrintS(e.Code);}}
            "#,
                SCHEMA
            );
            assert_eq!(run(&source, compiled), "True/True/0/7075/7075");
        }
    }
    #[test]
    fn dom_cdata_declaration_cursor_and_owner_document() {
        for compiled in [false, true] {
            assert_eq!(run(r#"
                var d=new OLEobject('Msxml2.DOMDocument.6.0');
                d.loadXML('<?xml version="1.0" encoding="windows-1251"?><r><![CDATA[a<&]]><x/>text<![CDATA[b]]>end</r>');
                var r=d.documentElement;Output().PrintS(r.childNodes.length,'/',r.firstChild.nodeType,'/',r.xml,'/',d.firstChild.xml,'/',d.firstChild.text,'/');
                var l=r.childNodes;l.nextNode();l.item(1);Output().PrintS(l.nextNode().nodeName,'/');
                r.ownerDocument.loadXML('<new/>');Output().PrintS(d.xml,'/',r.parentNode);
            "#,compiled),"5/4/<r><![CDATA[a<&]]><x/>text<![CDATA[b]]>end</r>/<?xml version=\"1.0\"?>/version=\"1.0\" encoding=\"windows-1251\"/x/<new/>\r\n/");
        }
    }
    #[test]
    fn dom_file_encodings_and_namespace_fragments_round_trip() {
        for encoding in ["utf-8", "windows-1251", "utf-16", "utf-16be"] {
            let source =
                format!("<?xml version=\"1.0\" encoding=\"{encoding}\"?><r>Суд &amp; документ</r>");
            let tree = dom::Tree::parse(&source, false).unwrap();
            let bytes = encode_file(&tree.file_xml()).unwrap();
            let decoded = decode_file(&bytes).unwrap();
            assert_eq!(
                parse(&decoded)
                    .unwrap()
                    .text(parse(&decoded).unwrap().root_element().unwrap()),
                "Суд & документ"
            );
        }
        for compiled in [false, true] {
            assert_eq!(run(r#"
                var d=new OLEobject('Msxml2.DOMDocument.6.0');d.loadXML('<r xmlns:q="urn:q"><q:x q:a="v"><q:z/></q:x></r>');
                var x=d.documentElement.firstChild;Output().PrintS(x.xml,'/',x.cloneNode(true).xml);
            "#,compiled),"<q:x xmlns:q=\"urn:q\" q:a=\"v\"><q:z/></q:x>/<q:x xmlns:q=\"urn:q\" q:a=\"v\"><q:z/></q:x>");
        }
    }
    #[test]
    fn dom_load_and_save_use_existing_scoped_file_access() {
        let root = std::env::temp_dir().join(format!(
            "codex-dom-files-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(root.join(crate::runtime_logs::DIRECTORY)).unwrap();
        std::fs::write(root.join("source.xml"), b"<r>source</r>").unwrap();
        let root = root.canonicalize().unwrap();
        let mut r = Runtime::new("/xml-test").with_data_root(root.to_str().unwrap());
        r.log_root = Some(root.join(crate::runtime_logs::DIRECTORY));
        let source = r#"
            var d=new OLEobject('Msxml2.DOMDocument.6.0');d.validateOnParse=false;
            Output().PrintS(d.load('source.xml'),'/',d.documentElement.text,'/');
            d.loadXML('<?xml version="1.0" encoding="windows-1251"?><r>Суд</r>');d.save('Log/result.xml');
            d.loadXML('<empty/>');Output().PrintS(d.load('Log/result.xml'),'/',d.documentElement.text,'/');
            Output().PrintS(d.load('Log/absent.xml'),'/',d.parseError.errorCode!=0);
        "#;
        assert_eq!(
            r.render(&crate::ks::parser::parse(source).unwrap())
                .unwrap(),
            "True/source/True/Суд/False/True"
        );
        drop(r);
        std::fs::remove_file(root.join("source.xml")).unwrap();
        std::fs::remove_file(root.join(crate::runtime_logs::DIRECTORY).join("result.xml")).unwrap();
        std::fs::remove_dir(root.join(crate::runtime_logs::DIRECTORY)).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
    #[test]
    fn shared_dom_mutations_from_worker_threads_keep_all_nodes() {
        let Value::Xml(handle) = from_source("<r/>".into(), false).unwrap() else {
            panic!()
        };
        let weak = Arc::downgrade(&handle);
        let workers:Vec<_>=(0..4).map(|i|{let handle=handle.clone();std::thread::spawn(move||{
            let mut r=Runtime::new("/xml-worker");r.scopes[0].borrow_mut().insert("d".into(),Value::Xml(handle));
            let script=format!("var root=d.documentElement;for(var i=0;i<50;i++){{var x=d.createElement('x');x.setAttribute('worker',{});x.text='value';root.appendChild(x);}}",i);
            r.render(&crate::ks::parser::parse(&script).unwrap()).unwrap();
        })}).collect();
        for w in workers {
            w.join().unwrap();
        }
        let n = dom::context(&handle).unwrap();
        let count = dom::call(&n, "selectNodes", &[Value::String("//x".into())]).unwrap();
        let Value::Xml(count) = count else { panic!() };
        assert_eq!(member(&count, "length").unwrap().text(), "200");
        drop(count);
        drop(n);
        drop(handle);
        assert!(weak.upgrade().is_none());
    }

    fn document(source: &str, cache: Option<Handle>) -> XmlDocument {
        let mut d = XmlDocument {
            schemas: cache,
            validate_on_parse: false,
            ..Default::default()
        };
        assert!(load(&mut d, source.into()));
        d
    }
    fn cache() -> Handle {
        Arc::new(crate::ks::shared_cell::Cell::new(XmlObject::Schemas(
            BTreeMap::from([(String::new(), compile(SCHEMA, "").unwrap())]),
        )))
    }
    #[test]
    fn xsd_checks_values_structure_attributes_and_occurrences() {
        let c = cache();
        for xml in [
            "<Case version='7'><Number>12</Number></Case>",
            "<Case version='7'><Number>0</Number><Name>Суд</Name><Name/></Case>",
        ] {
            assert_eq!(validate(&document(xml, Some(c.clone()))).code, 0, "{xml}");
        }
        for xml in [
            "<Case version='7'/>",
            "<Case version='7'><Number>-1</Number></Case>",
            "<Case version='7'><Number>x</Number></Case>",
            "<Case><Number>1</Number></Case>",
            "<Case version='8'><Number>1</Number></Case>",
            "<Case version='7'><Name/><Number>1</Number></Case>",
            "<Case version='7'><Number>1</Number><Name/><Name/><Name/></Case>",
            "<Wrong/>",
            "<Case version='7' extra='1'><Number>1</Number></Case>",
            "<Case version='7'>text<Number>1</Number></Case>",
            "<Case version='7'><Number xmlns='urn:wrong'>1</Number></Case>",
        ] {
            assert_ne!(validate(&document(xml, Some(c.clone()))).code, 0, "{xml}");
        }
    }
    #[test]
    fn script_uses_cache_and_validate_without_changing_parse_error() {
        let mut r = Runtime::new("/test");
        r.scopes[0]
            .borrow_mut()
            .insert("schemaText".into(), Value::String(SCHEMA.into()));
        let source = r#"
            var schema = new OLEobject('Msxml2.DOMDocument.6.0');
            if (!schema.loadXML(schemaText)) throw 'schema parse';
            var cache = new OLEobject('Msxml2.XMLSchemaCache.6.0');
            cache.add(null, schema);
            var xml = new OLEobject('Msxml2.DOMDocument.6.0');
            xml.async = false; xml.validateOnParse = false; xml.schemas = cache;
            if (!xml.loadXML('<Case version="7"><Number>-1</Number></Case>')) throw 'parse';
            if (xml.validate().errorCode == 0) throw 'validation bypass';
            if (xml.parseError.errorCode != 0) throw 'parseError changed';
            xml.validateOnParse = true;
            if (xml.loadXML('<Case/>')) throw 'load validation bypass';
            if (xml.parseError.errorCode == 0) throw 'missing parse error';
            if (!xml.loadXML('<Case version="7"><Number>1</Number></Case>')) throw 'valid';
            if (xml.validate().errorCode != 0) throw 'valid schema';
            cache.remove('');
            if (xml.validate().errorCode == 0) throw 'missing schema';
        "#;
        let ast = r.parse_cached_named(source, "xml-fixture.ks").unwrap();
        assert_eq!(r.render(&ast).unwrap(), "");
    }
    #[test]
    fn malformed_schema_and_external_resources_fail_explicitly() {
        assert!(compile("<not-schema/>", "").is_err());
        assert!(compile(SCHEMA, "urn:wrong").is_err());
        for xsd in [
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:include schemaLocation="file:///never-read.xsd"/></xs:schema>"#,
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="T"><xs:assert test="false()"/></xs:complexType></xs:schema>"#,
        ] {
            assert!(compile(xsd, "").is_err(), "{xsd}");
        }
        for xml in [
            "<broken>",
            "<!--x--><?test?><!DOCTYPE a SYSTEM 'file:///never-read'><a/>",
            "<!DOCTYPE a [<!ENTITY e 'x'>]><a>&e;</a>",
        ] {
            assert!(parse(xml).is_err(), "{xml}");
        }
        assert!(parse("<a><![CDATA[<!DOCTYPE text>]]></a>").is_ok());
        assert!(construct(&[Value::String("WScript.Shell".into())]).is_err());
        assert_ne!(validate(&document("<Case/>", None)).code, 0);
    }
    #[test]
    #[ignore = "requires a local XSD and XML corpus with expected MSXML validation results"]
    fn external_msxml_corpus() {
        let root =
            std::path::PathBuf::from(std::env::var("CODEX_XSD_CORPUS").expect("CODEX_XSD_CORPUS"));
        let source = std::fs::read_to_string(root.join("schema.xsd")).unwrap();
        let cache = Arc::new(crate::ks::shared_cell::Cell::new(XmlObject::Schemas(
            BTreeMap::from([(String::new(), compile(&source, "").unwrap())]),
        )));
        let expected = std::fs::read_to_string(root.join("expected.tsv")).unwrap();
        let mut count = 0;
        for line in expected.lines() {
            let (name, valid) = line.split_once('\t').unwrap();
            let source = std::fs::read_to_string(root.join(name)).unwrap();
            let d = document(&source, Some(cache.clone()));
            assert_eq!(
                validate(&d).code == 0,
                valid == "true",
                "{name}: {}",
                validate(&d).reason
            );
            count += 1;
        }
        assert!(count > 0);
    }
}
impl ParseError {
    fn new(code: u32, reason: impl Into<String>) -> Self {
        Self {
            code,
            reason: reason.into(),
        }
    }
    fn value(&self) -> Value {
        Value::ReadOnlyObject(Rc::new(RefCell::new(HashMap::from([
            ("errorCode".into(), Value::numeric(self.code as i32 as f64)),
            ("reason".into(), Value::String(self.reason.clone().into())),
        ]))))
    }
}

pub(super) enum XmlObject {
    Implementation,
    Document(XmlDocument),
    DocumentView(Handle),
    Schemas(BTreeMap<String, SchemaEntry>),
    Node(dom::NodeHandle),
    Nodes(dom::Nodes),
}
impl std::fmt::Debug for XmlObject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Implementation => f.write_str("XMLDOMImplementation"),
            Self::Document(d) => write!(f, "XMLDocument({} nodes)", d.tree.borrow().doc.len()),
            Self::DocumentView(_) => write!(f, "XMLDocumentView"),
            Self::Schemas(s) => write!(f, "XMLSchemaCache({} schemas)", s.len()),
            Self::Node(_) => write!(f, "XMLNode"),
            Self::Nodes(_) => write!(f, "XMLNodeList"),
        }
    }
}
pub(super) struct SchemaEntry {
    source: String,
    schema: xmlschema::Schema,
}
pub(super) struct XmlDocument {
    tree: dom::TreeHandle,
    preserve: bool,
    namespaces: String,
    schemas: Option<Handle>,
    validate_on_parse: bool,
    asynchronous: bool,
    parse_error: ParseError,
}
impl Default for XmlDocument {
    fn default() -> Self {
        Self {
            tree: dom::tree_handle(dom::Tree::new(oxml::Document::empty(), "", false)),
            preserve: false,
            namespaces: String::new(),
            schemas: None,
            validate_on_parse: true,
            asynchronous: true,
            parse_error: ParseError::default(),
        }
    }
}

fn parse(source: &str) -> Result<oxml::Document, String> {
    // MSXML 6's ProhibitDTD remains enabled. Skip only actual prolog comments
    // and processing instructions, not occurrences inside text/CDATA.
    let mut prolog = source.trim_start_matches('\u{feff}').trim_start();
    loop {
        let (start, end) = if prolog.starts_with("<!--") {
            (4, "-->")
        } else if prolog.starts_with("<?") {
            (2, "?>")
        } else {
            break;
        };
        let Some(at) = prolog[start..].find(end) else {
            break;
        };
        prolog = prolog[start + at + end.len()..].trim_start();
    }
    if prolog.starts_with("<!DOCTYPE") {
        return Err("XML DTD is prohibited; external entities are not resolved".into());
    }
    let mut limits = oxml::Limits::default();
    limits.max_input_bytes = Some(128 * 1024 * 1024);
    limits.max_nodes = Some(1_000_000);
    oxml::parse_with(source, limits).map_err(|e| e.to_string())
}

fn compile(source: &str, namespace: &str) -> Result<SchemaEntry, Fault> {
    let doc = parse(source)?;
    let root = doc.root_element().ok_or("XML schema has no root")?;
    let name = doc
        .element_name(root)
        .ok_or("XML schema root is not an element")?;
    if name.local != "schema"
        || name.namespace.as_deref() != Some("http://www.w3.org/2001/XMLSchema")
    {
        return Err("XMLSchemaCache.add requires an XSD schema document".into());
    }
    let unsupported = xmlschema::support::unsupported(&doc);
    if !unsupported.is_empty() {
        return Err(format!(
            "XSD constraints are not supported: {}",
            unsupported
                .iter()
                .map(|u| u.construct.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )
        .into());
    }
    // The cache accepts in-memory schemas. It must never turn schemaLocation
    // into unrestricted file/network access or silently omit an import.
    if doc.descendants().any(|id| {
        doc.element_name(id).is_some_and(|n| {
            n.namespace.as_deref() == Some("http://www.w3.org/2001/XMLSchema")
                && matches!(
                    n.local.as_str(),
                    "import" | "include" | "redefine" | "override"
                )
        })
    }) {
        return Err(
            "External XSD imports/includes are not supported by the in-memory schema cache".into(),
        );
    }
    if doc.descendants().any(|id| {
        doc.element_name(id).is_some_and(|n| {
            n.namespace.as_deref() == Some("http://www.w3.org/2001/XMLSchema")
                && (matches!(n.local.as_str(), "any" | "anyAttribute")
                    || doc.attribute(id, "form").is_some()
                    || doc
                        .attribute(id, "mixed")
                        .is_some_and(|v| v != "false" && v != "0"))
        })
    }) || doc.attribute(root, "attributeFormDefault") == Some("qualified")
        || (!namespace.is_empty() && doc.attribute(root, "elementFormDefault") != Some("qualified"))
    {
        return Err(
            "XSD wildcards, mixed content and local namespace overrides are not supported".into(),
        );
    }
    let mut schema = xmlschema::parse_schema(source).map_err(|e| e.to_string())?;
    if schema.target_namespace.as_deref().unwrap_or("") != namespace {
        return Err("XMLSchemaCache namespace differs from XSD targetNamespace".into());
    }
    // xmlschema 0.0.14 checks undeclared attributes only when a wildcard is
    // present. An empty namespace set expresses the XSD default: reject them.
    fn attributes(content: &mut xmlschema::Content) {
        if let xmlschema::Content::Sequence(p)
        | xmlschema::Content::All(p)
        | xmlschema::Content::Choice(p) = content
        {
            for p in p {
                particle(p);
            }
        }
    }
    fn particle(p: &mut xmlschema::Particle) {
        if p.any_attribute.is_none() && !matches!(*p.content, xmlschema::Content::Any) {
            p.any_attribute = Some(xmlschema::Wildcard {
                namespaces: xmlschema::NamespaceConstraint::List(Vec::new()),
                process: xmlschema::ProcessContents::Strict,
            });
        }
        attributes(&mut p.content);
    }
    for p in schema.elements.values_mut() {
        particle(p);
    }
    for c in schema.named_complex_types.values_mut() {
        attributes(c);
    }
    Ok(SchemaEntry {
        source: source.into(),
        schema,
    })
}

fn validate(doc: &XmlDocument) -> ParseError {
    let tree = doc.tree.borrow();
    let parsed = &tree.doc;
    if parsed.root_element().is_none() {
        return ParseError::new(NOT_WELL_FORMED, "XML document has no valid root element");
    }
    let Some(cache) = &doc.schemas else {
        return ParseError::new(NO_SCHEMA, "No XML schema is associated with this document");
    };
    let cache = cache.borrow();
    let XmlObject::Schemas(entries) = &*cache else {
        unreachable!()
    };
    let namespace = parsed
        .root_element()
        .and_then(|id| parsed.element_name(id))
        .and_then(|n| n.namespace.as_deref())
        .unwrap_or("");
    let Some(entry) = entries.get(namespace) else {
        return ParseError::new(
            NO_SCHEMA,
            format!("No XML schema for namespace {namespace:?}"),
        );
    };
    // The dependency matches declared child elements by local name and does
    // not reject character data in element-only content. Enforce both rules
    // before accepting its result; the supported schemas have uniform names.
    fn check(
        doc: &oxml::Document,
        id: oxml::NodeId,
        p: &xmlschema::Particle,
        namespace: Option<&str>,
    ) -> Result<(), String> {
        let name = doc.element_name(id).ok_or("XML element missing")?;
        if name.namespace.as_deref() != namespace {
            return Err(format!("{}: unexpected element namespace", name.local));
        }
        for a in doc.attributes(id) {
            let n = doc.name(a.name).ok_or("XML attribute name missing")?;
            if let Some(ns) = n.namespace.as_deref() {
                if ns != "http://www.w3.org/2001/XMLSchema-instance" {
                    return Err(format!("{}: unexpected attribute namespace", n.local));
                }
                match n.local.as_str() {
                    "schemaLocation" | "noNamespaceSchemaLocation" => {}
                    "nil" if a.value == "false" || a.value == "0" => {}
                    // Do not silently accept dynamic types or unimplemented
                    // nil semantics. The BRAS schema does not use either.
                    _ => return Err(format!("xsi:{} is not supported with this value", n.local)),
                }
            }
        }
        if let xmlschema::Content::Sequence(children)
        | xmlschema::Content::All(children)
        | xmlschema::Content::Choice(children) = &*p.content
        {
            for &child in doc.children(id) {
                if matches!(doc.kind(child), Some(oxml::NodeKind::Text(text)) if !text.trim().is_empty())
                {
                    return Err(format!("{}: character data is not allowed", name.local));
                }
                if let Some(n) = doc.element_name(child) {
                    if let Some(decl) = children.iter().find(|p| p.name == n.local) {
                        check(doc, child, decl, namespace)?;
                    }
                }
            }
        }
        Ok(())
    }
    if let Some(root) = parsed.root_element() {
        if let Some(p) = parsed
            .element_name(root)
            .and_then(|n| entry.schema.elements.get(&n.local))
        {
            if let Err(e) = check(parsed, root, p, entry.schema.target_namespace.as_deref()) {
                return ParseError::new(INVALID_CONTENT, e);
            }
        }
    }
    let report = xmlschema::validate(parsed, &entry.schema);
    if report.is_valid() {
        ParseError::default()
    } else {
        ParseError::new(
            INVALID_CONTENT,
            report
                .violations
                .iter()
                .take(8)
                .map(|v| format!("{}: {}", v.path, v.message))
                .collect::<Vec<_>>()
                .join("\n"),
        )
    }
}

fn load(doc: &mut XmlDocument, source: String) -> bool {
    // Old element handles remain usable after loadXML, but cease to be children
    // of the document. Do not invalidate their arena IDs.
    {
        let mut old = doc.tree.borrow_mut();
        let root = old.doc.root();
        for child in old.doc.children(root).to_vec() {
            let _ = old.doc.detach(child);
        }
    }
    doc.tree = dom::tree_handle(dom::Tree::new(oxml::Document::empty(), "", doc.preserve));
    doc.parse_error = ParseError::default();
    match dom::Tree::parse(&source, doc.preserve) {
        Ok(tree) => {
            doc.tree = dom::tree_handle(tree);
        }
        Err(e) => {
            doc.parse_error = ParseError::new(NOT_WELL_FORMED, e);
            return false;
        }
    }
    if doc.validate_on_parse && doc.schemas.is_some() {
        doc.parse_error = validate(doc);
    }
    doc.parse_error.code == 0
}

pub(super) fn from_source(source: String, validate_on_parse: bool) -> Result<Value, Fault> {
    let mut doc = XmlDocument {
        validate_on_parse,
        asynchronous: false,
        ..Default::default()
    };
    if !source.is_empty() && !load(&mut doc, source) {
        return Err(doc.parse_error.reason.into());
    }
    Ok(Value::Xml(Arc::new(crate::ks::shared_cell::Cell::new(
        XmlObject::Document(doc),
    ))))
}

pub(super) fn construct(values: &[Value]) -> Result<Value, Fault> {
    let [Value::String(progid)] = values else {
        return Err("OLEobject expects a ProgID string".into());
    };
    let id = progid.to_ascii_lowercase();
    if id == "cadescom.hasheddata" {
        return Ok(hashed_data::construct());
    }
    let object = match id.as_str() {
        "msxml2.domdocument.6.0"
        | "msxml2.freethreadeddomdocument.6.0"
        | "msxml2.domdocument.4.0"
        | "msxml2.freethreadeddomdocument.4.0"
        | "msxml2.domdocument.3.0"
        | "msxml2.freethreadeddomdocument.3.0"
        | "msxml2.domdocument"
        | "msxml2.freethreadeddomdocument"
        | "microsoft.xmldom" => XmlObject::Document(XmlDocument::default()),
        "msxml2.xmlschemacache.6.0" => XmlObject::Schemas(BTreeMap::new()),
        _ => {
            // Native automation construction failures are catchable (7075).
            // Application forms use this to show missing-component UI. Do not pretend
            // that the component exists or silently activate arbitrary COM.
            return Err(Fault::api(7075, format!(
                "OLEobject {progid:?} is not implemented in Codex-AIs; arbitrary COM activation is unavailable"
            )));
        }
    };
    Ok(Value::Xml(Arc::new(crate::ks::shared_cell::Cell::new(
        object,
    ))))
}

pub(super) fn member(object: &Handle, key: &str) -> Result<Value, Fault> {
    let _guard = dom::read_guard();
    member_inner(object, key)
}
fn member_inner(object: &Handle, key: &str) -> Result<Value, Fault> {
    if let Some(target) = document_view(object) {
        return member_inner(&target, key);
    }
    if let Some(n) = dom::context(object) {
        if !matches!(
            key,
            "parseError"
                | "schemas"
                | "validateOnParse"
                | "async"
                | "resolveExternals"
                | "readyState"
                | "preserveWhiteSpace"
        ) {
            return dom::member(&n, key);
        }
    }
    match &*object.borrow() {
        XmlObject::Implementation => Err(dom::error(format!(
            "Implementation member {key} is unavailable"
        ))),
        XmlObject::Node(_) => Err(dom::error(format!("node member {key} is unavailable"))),
        XmlObject::DocumentView(_) => unreachable!(),
        XmlObject::Nodes(list) => dom::list_member(list, key),
        XmlObject::Document(doc) => match key {
            "parseError" => Ok(doc.parse_error.value()),
            "schemas" => Ok(doc
                .schemas
                .as_ref()
                .map(|s| Value::Xml(s.clone()))
                .unwrap_or(Value::Null)),
            "validateOnParse" => Ok(Value::Bool(doc.validate_on_parse)),
            "async" => Ok(Value::Bool(doc.asynchronous)),
            "preserveWhiteSpace" => Ok(Value::Bool(doc.preserve)),
            "resolveExternals" => Ok(Value::Bool(false)),
            "readyState" => Ok(Value::numeric(4.0)),
            "loadXML" | "validate" | "setProperty" | "getProperty" => {
                Ok(Value::XmlMethod(object.clone(), key.into()))
            }
            _ => Err(dom::error(format!(
                "MSXML document member {key} is not implemented"
            ))),
        },
        XmlObject::Schemas(entries) => match key {
            "length" => Ok(Value::numeric(entries.len() as f64)),
            "add" | "get" | "remove" | "namespaceURI" => {
                Ok(Value::XmlMethod(object.clone(), key.into()))
            }
            _ => Err(dom::error(format!(
                "MSXML schema cache member {key} is not implemented"
            ))),
        },
    }
}
fn document_view(object: &Handle) -> Option<Handle> {
    match &*object.borrow() {
        XmlObject::DocumentView(target) => Some(target.clone()),
        XmlObject::Node(handle) => {
            let n = handle.borrow().clone();
            if n.id == n.tree.borrow().doc.root() {
                Some(n.owner.clone())
            } else {
                None
            }
        }
        _ => None,
    }
}

pub(super) fn member_for_call(object: &Handle, key: &str) -> Result<Value, Fault> {
    if dom::is_method(key)
        || matches!(
            key,
            "loadXML"
                | "hasFeature"
                | "load"
                | "save"
                | "validate"
                | "setProperty"
                | "getProperty"
                | "add"
                | "get"
                | "remove"
                | "namespaceURI"
        )
    {
        return Ok(Value::XmlMethod(object.clone(), key.into()));
    }
    member(object, key)
}

pub(super) fn set_property(object: &Handle, key: &str, value: Value) -> Result<(), Fault> {
    let _guard = dom::property_guard(object, key);
    set_property_inner(object, key, value)
}
fn set_property_inner(object: &Handle, key: &str, value: Value) -> Result<(), Fault> {
    if let Some(target) = document_view(object) {
        return set_property_inner(&target, key, value);
    }
    if key == "documentElement" {
        return dom::set_root(object, &value);
    }
    if matches!(
        key,
        "text" | "nodeValue" | "value" | "data" | "nodeTypedValue"
    ) {
        if let Some(n) = dom::context(object) {
            return dom::set(&n, key, &value);
        }
    }
    let schemas = if key == "schemas" {
        match &value {
            Value::Null => None,
            Value::Xml(other)
                if !Arc::ptr_eq(object, other)
                    && matches!(&*other.borrow(), XmlObject::Schemas(_)) =>
            {
                Some(other.clone())
            }
            _ => {
                return Err(dom::error(
                    "XML document schemas requires an XMLSchemaCache",
                ))
            }
        }
    } else {
        None
    };
    let mut object = object.borrow_mut();
    let XmlObject::Document(doc) = &mut *object else {
        return Err(dom::error("XML schema cache properties are read-only"));
    };
    match key {
        "schemas" => doc.schemas = schemas,
        "validateOnParse" => doc.validate_on_parse = value.truth(),
        "async" => doc.asynchronous = value.truth(),
        "preserveWhiteSpace" => {
            doc.preserve = value.truth();
            doc.tree.borrow_mut().preserve = doc.preserve;
        }
        "resolveExternals" if !value.truth() => {}
        _ => {
            return Err(dom::error(format!(
                "MSXML document property {key} is not supported with this value"
            )))
        }
    }
    Ok(())
}

impl Runtime<'_> {
    pub(super) fn xml_file_text(&self, name: &str) -> Result<String, Fault> {
        fn read(file: &mut std::fs::File) -> Result<Vec<u8>, Fault> {
            use std::io::Read;
            let mut bytes = Vec::new();
            file.take(128 * 1024 * 1024 + 1)
                .read_to_end(&mut bytes)
                .map_err(dom::error)?;
            if bytes.len() > 128 * 1024 * 1024 {
                return Err(dom::error("XML input exceeds parser size limit"));
            }
            Ok(bytes)
        }
        let bytes = match self.open_file(name, false).map_err(dom::error)? {
            Value::File(file) => read(&mut std::fs::File::open(&file.path).map_err(dom::error)?)?,
            Value::LogFile(file) => {
                let _log = file.lock_log().map_err(dom::error)?;
                let mut handle = file.file.borrow_mut();
                read(
                    handle
                        .as_mut()
                        .ok_or_else(|| dom::error("XML input file is closed"))?,
                )?
            }
            _ => return Err(dom::error("XML.load expects a readable local file")),
        };
        decode_file(&bytes).map_err(dom::error)
    }
    pub(super) fn xml_ole_call(
        &mut self,
        object: Handle,
        method: &str,
        values: &[Value],
    ) -> Result<Value, Fault> {
        crate::execution::check()?;
        let _guard = dom::operation_guard(&object, method, values);
        let object = document_view(&object).unwrap_or(object);
        if method == "setNamedItem"
            && matches!(values.first(),Some(Value::Xml(other)) if Arc::ptr_eq(&object,other))
        {
            return Err(dom::error("Attribute node expected"));
        }
        if matches!(&*object.borrow(), XmlObject::Implementation) {
            return match (method, values) {
                ("hasFeature", [feature, version]) => Ok(Value::Bool(
                    feature.text().eq_ignore_ascii_case("XML")
                        && (version.text().is_empty() || version.text() == "1.0"),
                )),
                _ => Err(dom::error("Invalid DOM implementation method")),
            };
        }
        if dom::is_method(method) {
            let n = dom::context(&object);
            let result = if let Some(n) = n {
                dom::call(&n, method, values)
            } else {
                let mut o = object.borrow_mut();
                if let XmlObject::Nodes(list) = &mut *o {
                    dom::list_call(list, method, values)
                } else {
                    Err(dom::error("DOM method requires a node"))
                }
            };
            crate::execution::check()?;
            return result;
        }
        if matches!(&*object.borrow(), XmlObject::Schemas(_)) {
            match (method, values) {
                ("add", [namespace, source]) => {
                    let source = match source {
                        Value::String(path) => self.xml_file_text(path)?,
                        Value::Xml(doc) if !Arc::ptr_eq(&object, doc) => match &*doc.borrow() {
                            XmlObject::Document(doc) => {
                                let t = doc.tree.borrow();
                                t.xml(t.doc.root(), true)
                            }
                            _ => {
                                return Err(dom::error(
                                    "XMLSchemaCache.add requires an XML document",
                                ))
                            }
                        },
                        _ => {
                            return Err(dom::error(
                                "XMLSchemaCache.add requires an in-memory XML document",
                            ))
                        }
                    };
                    let namespace = namespace.text();
                    let entry = compile(&source, &namespace).map_err(dom::error)?;
                    crate::execution::check()?;
                    let mut cache = object.borrow_mut();
                    let XmlObject::Schemas(entries) = &mut *cache else {
                        unreachable!()
                    };
                    entries.insert(namespace, entry);
                    return Ok(Value::Null);
                }
                ("get", [namespace]) => {
                    let cache = object.borrow();
                    let XmlObject::Schemas(entries) = &*cache else {
                        unreachable!()
                    };
                    return match entries.get(&namespace.text()) {
                        Some(entry) => from_source(entry.source.clone(), false),
                        None => Ok(Value::Null),
                    };
                }
                ("remove", [namespace]) => {
                    let mut cache = object.borrow_mut();
                    let XmlObject::Schemas(entries) = &mut *cache else {
                        unreachable!()
                    };
                    entries.remove(&namespace.text());
                    return Ok(Value::Null);
                }
                ("namespaceURI", [index]) => {
                    let index = index.number()?;
                    if !index.is_finite() || index < 0.0 || index.fract() != 0.0 {
                        return Err(dom::error("Invalid schema cache index"));
                    }
                    let cache = object.borrow();
                    let XmlObject::Schemas(entries) = &*cache else {
                        unreachable!()
                    };
                    return entries
                        .keys()
                        .nth(index as usize)
                        .cloned()
                        .map(|s| Value::String(s.into()))
                        .ok_or_else(|| dom::error("Schema cache index is out of range"));
                }
                _ => {
                    return Err(dom::error(format!(
                        "XMLSchemaCache.{method}: unsupported arguments"
                    )))
                }
            }
        }
        if !matches!(&*object.borrow(), XmlObject::Document(_)) {
            return Err(dom::error(format!("{method} requires an XML document")));
        }
        match (method, values) {
            ("load", [Value::String(path)]) => {
                let source = self.xml_file_text(path);
                crate::execution::check()?;
                let mut o = object.borrow_mut();
                let XmlObject::Document(doc) = &mut *o else {
                    unreachable!()
                };
                match source {
                    Ok(s) => Ok(Value::Bool(load(doc, s))),
                    Err(e) => {
                        load(doc, String::new());
                        doc.parse_error = ParseError::new(NOT_WELL_FORMED, e.to_string());
                        Ok(Value::Bool(false))
                    }
                }
            }
            ("save", [Value::String(path)]) => {
                let source = {
                    let o = object.borrow();
                    let XmlObject::Document(doc) = &*o else {
                        unreachable!()
                    };
                    let source = doc.tree.borrow().file_xml();
                    source
                };
                let bytes = encode_file(&source).map_err(dom::error)?;
                crate::execution::check()?;
                let Value::LogFile(file) = self.open_file(path, true).map_err(dom::error)? else {
                    return Err(dom::error("XML.save expects an authorized writable file"));
                };
                let _log = file.lock_log().map_err(dom::error)?;
                {
                    use std::io::Write;
                    let mut f = file.file.borrow_mut();
                    let f = f
                        .as_mut()
                        .ok_or_else(|| dom::error("XML output file is closed"))?;
                    f.write_all(&bytes)
                        .and_then(|_| f.flush())
                        .and_then(|_| f.sync_all())
                        .map_err(dom::error)?;
                }
                file.file.borrow_mut().take();
                Ok(Value::Null)
            }
            ("loadXML", [Value::String(source)]) => {
                let mut object = object.borrow_mut();
                let XmlObject::Document(doc) = &mut *object else {
                    unreachable!()
                };
                let loaded = load(doc, source.to_string());
                crate::execution::check()?;
                Ok(Value::Bool(loaded))
            }
            ("validate", []) => {
                let mut object = object.borrow_mut();
                let XmlObject::Document(doc) = &mut *object else {
                    unreachable!()
                };
                // validate() returns a separate error object, without replacing parseError.
                let result = validate(doc).value();
                crate::execution::check()?;
                Ok(result)
            }
            ("setProperty", [Value::String(name), value]) => {
                match name.to_ascii_lowercase().as_str() {
                    "selectionlanguage" if value.text().eq_ignore_ascii_case("XPath") => {}
                    "selectionnamespaces" => {
                        let text = value.text();
                        parse(&format!("<n {text}/>")).map_err(dom::error)?;
                        if let XmlObject::Document(d) = &mut *object.borrow_mut() {
                            d.namespaces = text;
                        }
                    }
                    "validateonparse" => {
                        set_property_inner(&object, "validateOnParse", value.clone())?
                    }
                    "resolveexternals" => {
                        set_property_inner(&object, "resolveExternals", value.clone())?
                    }
                    "prohibitdtd" if value.truth() => {}
                    _ => {
                        return Err(dom::error(format!(
                            "MSXML setProperty {name} is not supported"
                        )))
                    }
                }
                Ok(Value::Null)
            }
            ("getProperty", [Value::String(name)]) => match name.to_ascii_lowercase().as_str() {
                "selectionlanguage" => Ok(Value::String("XPath".into())),
                "selectionnamespaces" => match &*object.borrow() {
                    XmlObject::Document(d) => Ok(Value::String(d.namespaces.clone().into())),
                    _ => Err(dom::error("Document expected")),
                },
                "validateonparse" => member_inner(&object, "validateOnParse"),
                "resolveexternals" => member_inner(&object, "resolveExternals"),
                "prohibitdtd" => Ok(Value::Bool(true)),
                _ => Err(dom::error(format!(
                    "MSXML getProperty {name} is not supported"
                ))),
            },
            _ => Err(dom::error(format!(
                "MSXML document {method}: unsupported arguments"
            ))),
        }
    }
}
