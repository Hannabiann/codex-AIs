//! Synthetic DOM cases compared with kodweb/MSXML on builds 8679 and 9057.
use super::*;
fn document(xml: &str) -> Handle {
    let mut d = XmlDocument::default();
    d.validate_on_parse = false;
    assert!(load(&mut d, xml.into()));
    Arc::new(crate::ks::shared_cell::Cell::new(XmlObject::Document(d)))
}
fn handle(value: Value) -> Handle {
    match value {
        Value::Xml(h) => h,
        _ => panic!("XML handle expected"),
    }
}
fn property(object: &Handle, name: &str) -> Handle {
    handle(member(object, name).unwrap())
}
fn invoke(object: &Handle, name: &str, args: &[Value]) -> Value {
    Runtime::new("/xml-move-test")
        .xml_ole_call(object.clone(), name, args)
        .unwrap()
}

#[test]
fn transfer_releases_source_and_pins_destination_without_cycles() {
    let s = document("<s a=\"1\"><x/></s>");
    let t = document("<t/>");
    let source_lifetime = Arc::downgrade(&s);
    let target_lifetime = Arc::downgrade(&t);
    let root = property(&s, "documentElement");
    let attr = handle(invoke(
        &property(&root, "attributes"),
        "item",
        &[Value::numeric(0.)],
    ));
    let children = property(&root, "childNodes");
    let fixed = handle(invoke(&s, "selectNodes", &[Value::String("//x".into())]));
    invoke(
        &property(&t, "documentElement"),
        "appendChild",
        &[Value::Xml(root.clone())],
    );
    drop(s);
    assert!(
        source_lifetime.upgrade().is_none(),
        "moved interfaces must not pin the source"
    );
    drop(t);
    assert!(target_lifetime.upgrade().is_some());
    set_property(&attr, "nodeValue", Value::String("2".into())).unwrap();
    assert_eq!(member(&root, "xml").unwrap().text(), "<s a=\"2\"><x/></s>");
    drop((root, attr, children, fixed));
    assert!(
        target_lifetime.upgrade().is_none(),
        "weak registrations must not create ownership cycles"
    );
}

#[test]
fn opposite_transfers_and_readers_share_stable_interfaces() {
    let left = document("<l><a v=\"0\"/><b v=\"0\"/></l>");
    let right = document("<r><c v=\"0\"/><d v=\"0\"/></r>");
    let l = property(&left, "documentElement");
    let r = property(&right, "documentElement");
    let nodes = [
        property(&l, "firstChild"),
        property(&l, "lastChild"),
        property(&r, "firstChild"),
        property(&r, "lastChild"),
    ];
    let barrier = std::sync::Barrier::new(6);
    std::thread::scope(|scope| {
        for (i, n) in nodes.iter().enumerate() {
            let (l, r, n, barrier) = (&l, &r, n.clone(), &barrier);
            scope.spawn(move || {
                let attr = handle(invoke(
                    &property(&n, "attributes"),
                    "item",
                    &[Value::numeric(0.)],
                ));
                barrier.wait();
                for j in 0..100 {
                    invoke(
                        if (i + j) % 2 == 0 { r } else { l },
                        "appendChild",
                        &[Value::Xml(n.clone())],
                    );
                    set_property(&attr, "nodeValue", Value::String(j.to_string().into())).unwrap();
                    assert_eq!(member(&attr, "text").unwrap().text(), j.to_string());
                }
            });
        }
        for _ in 0..2 {
            let (nodes, barrier) = (&nodes, &barrier);
            scope.spawn(move || {
                barrier.wait();
                for _ in 0..100 {
                    for n in nodes {
                        assert!(!member(n, "nodeName").unwrap().text().is_empty());
                        let owner = property(n, "ownerDocument");
                        assert!(matches!(
                            member(&property(&owner, "documentElement"), "nodeName")
                                .unwrap()
                                .text()
                                .as_str(),
                            "l" | "r"
                        ));
                    }
                }
            });
        }
    });
    assert_eq!(
        member(&property(&l, "childNodes"), "length")
            .unwrap()
            .text(),
        "2"
    );
    assert_eq!(
        member(&property(&r, "childNodes"), "length")
            .unwrap()
            .text(),
        "2"
    );
    for (i, n) in nodes.iter().enumerate() {
        assert_eq!(
            member(&property(n, "parentNode"), "nodeName")
                .unwrap()
                .text(),
            if i % 2 == 0 { "l" } else { "r" }
        );
    }
}

#[test]
fn cancelled_transfer_keeps_both_documents_and_old_references() {
    let s = document("<s><x a=\"1\"/></s>");
    let t = document("<t/>");
    let n = property(&property(&s, "documentElement"), "firstChild");
    let control = Arc::new(crate::execution::Control::default());
    {
        let _scope = crate::execution::Scope::enter(control.clone());
        control.cancel();
        assert!(Runtime::new("/xml-move-test")
            .xml_ole_call(
                property(&t, "documentElement"),
                "appendChild",
                &[Value::Xml(n.clone())]
            )
            .is_err());
    }
    assert_eq!(member(&s, "xml").unwrap().text(), "<s><x a=\"1\"/></s>\r\n");
    assert_eq!(member(&t, "xml").unwrap().text(), "<t/>\r\n");
    assert_eq!(
        member(&property(&n, "parentNode"), "nodeName")
            .unwrap()
            .text(),
        "s"
    );
}
const SOURCE: &str = r###"var p={}; function xmDoc(s){var d=new OLEobject('Msxml2.DOMDocument.6.0');d.async=false;d.validateOnParse=false;d.loadXML(s);return d;} function xmOut(a,b,c,d,e,f,g,h,i){Output().PrintS(a,'|',b,'|',c,'|',d,'|',e,'|',f,'|',g,'|',h,'|',i,'\n');}
// setup
p.s=xmDoc('<s><a id="1"><x>old</x><!--note--><![CDATA[z]]></a><b/></s>');p.t=xmDoc('<t><i/></t>');p.a=p.s.documentElement.firstChild;p.alias=p.a;p.x=p.a.firstChild;p.attr=p.a.attributes.item(0);p.oldOwner=p.a.ownerDocument;p.live=p.a.childNodes;p.attrs=p.a.attributes;p.fixed=p.s.selectNodes('//a|//x|//@id');p.sourceChildren=p.s.documentElement.childNodes;xmOut(p.a.xml,p.fixed.length,p.live.length);
// append
var ret=p.t.documentElement.appendChild(p.a);xmOut(p.s.xml,p.t.xml,p.a===p.alias,ret===p.a,p.a.ownerDocument.documentElement.nodeName,p.x.ownerDocument.documentElement.nodeName,p.attr.ownerDocument.documentElement.nodeName,p.oldOwner.documentElement.nodeName,p.a.parentNode.nodeName);
// old_refs
p.x.text='changed';p.attr.nodeValue='2';xmOut(p.t.xml,p.fixed.length,p.fixed.item(0).nodeName,p.fixed.item(1).nodeName,p.fixed.item(2).nodeName,p.live.length,p.attrs.item(0).text,p.sourceChildren.length);
// relative_xpath
xmOut(p.a.selectSingleNode('x').text,p.a.selectSingleNode('/t/a/x').text,p.a.selectSingleNode('//x').text);
// back
p.s.documentElement.insertBefore(p.a,p.s.documentElement.firstChild);xmOut(p.s.xml,p.t.xml,p.a.ownerDocument.documentElement.nodeName,p.x.ownerDocument.documentElement.nodeName,p.attr.ownerDocument.documentElement.nodeName,p.fixed.item(2).text,p.live.item(0).text);
// replace
var old=p.t.documentElement.replaceChild(p.a,p.t.documentElement.firstChild);p.replaced=old;xmOut(old.xml,old.parentNode,p.s.xml,p.t.xml,p.a.ownerDocument.documentElement.nodeName);
// reload_source
p.s.loadXML('<s2/>');xmOut(p.t.xml,p.a.xml,p.x.text,p.oldOwner.documentElement.nodeName,p.a.ownerDocument.documentElement.nodeName);
// third
p.u=xmDoc('<u/>');p.u.documentElement.appendChild(p.x);xmOut(p.t.xml,p.u.xml,p.x.ownerDocument.documentElement.nodeName,p.live.length,p.fixed.item(2).ownerDocument.documentElement.nodeName);
// edit_third
p.x.text='third';xmOut(p.fixed.item(2).text,p.u.xml);
// reload_target
p.u.loadXML('<u2/>');xmOut(p.x.xml,p.x.parentNode.nodeName,p.x.ownerDocument.documentElement.nodeName,p.fixed.item(2).text);
// reattach
p.t.documentElement.appendChild(p.x);xmOut(p.t.xml,p.x.ownerDocument.documentElement.nodeName,p.fixed.item(2).ownerDocument.documentElement.nodeName);
// namespace
var s=xmDoc('<s xmlns:q="urn:one"><q:a q:id="1"><q:x/></q:a></s>');var t=xmDoc('<t xmlns:q="urn:two"><q:b/></t>');var a=s.documentElement.firstChild;var at=a.attributes.item(0);t.documentElement.appendChild(a);t.setProperty('SelectionNamespaces','xmlns:p="urn:one"');xmOut(t.xml,a.nodeName,at.nodeName,at.text,t.selectNodes('//p:a').length,a.ownerDocument.documentElement.nodeName);
// replace_root
var s=xmDoc('<s><a><x/></a></s>');var t=xmDoc('<t/>');var a=s.documentElement.firstChild;var old=t.replaceChild(a,t.documentElement);xmOut(s.xml,t.xml,old.xml,old.parentNode,a.ownerDocument.documentElement.nodeName);
// insert_null
var s=xmDoc('<s><a/></s>');var t=xmDoc('<t/>');var a=s.documentElement.firstChild;t.documentElement.insertBefore(a,null);xmOut(s.xml,t.xml,a.ownerDocument.documentElement.nodeName);
// bad_reference
var s=xmDoc('<s><a/></s>');var t=xmDoc('<t><b/></t>');var a=s.documentElement.firstChild;try{t.documentElement.insertBefore(a,s.documentElement);}catch(e){xmOut(e.Code,s.xml,t.xml,a.parentNode.nodeName);}
// second_root
var s=xmDoc('<s><a/></s>');var t=xmDoc('<t/>');var a=s.documentElement.firstChild;try{t.appendChild(a);}catch(e){xmOut(e.Code,s.xml,t.xml,a.parentNode.nodeName);}
// attribute
var s=xmDoc('<s a="1"/>');var t=xmDoc('<t/>');var a=s.documentElement.attributes.item(0);try{t.documentElement.appendChild(a);}catch(e){xmOut(e.Code,s.xml,t.xml,a.text);}
// text_cdata_comment
var s=xmDoc('<s>text<![CDATA[<&]]><!--comment--><?pi value?></s>');var t=xmDoc('<t/>');var list=s.documentElement.childNodes;var fixed=s.selectNodes('/s/node()');while(list.length>0)t.documentElement.appendChild(list.item(0));xmOut(s.xml,t.xml,fixed.length,fixed.item(0).ownerDocument.documentElement.nodeName,fixed.item(3).nodeType);
// cycle_after_move
var s=xmDoc('<s><a><x/></a></s>');var t=xmDoc('<t/>');var a=s.documentElement.firstChild;var x=a.firstChild;t.documentElement.appendChild(a);try{x.appendChild(a);}catch(e){xmOut(e.Code,t.xml,a.ownerDocument.documentElement.nodeName);}
// fixed_snapshot
var s=xmDoc('<s><a/><b/><c/></s>');var t=xmDoc('<t/>');var q=s.selectNodes('/s/*');t.documentElement.appendChild(q.item(1));xmOut(q.length,q.item(0).ownerDocument.documentElement.nodeName,q.item(1).ownerDocument.documentElement.nodeName,q.item(2).ownerDocument.documentElement.nodeName);
// source_lifetime
var t=xmDoc('<t/>');var a;{var s=xmDoc('<s><a><x/></a></s>');a=s.documentElement.firstChild;t.documentElement.appendChild(a);s=null;}xmOut(a.xml,a.ownerDocument.documentElement.nodeName);t=null;xmOut(a.ownerDocument.documentElement.nodeName);
// namespace_attribute
var s=xmDoc('<s xmlns:q="urn:q"><q:a/></s>');var t=xmDoc('<t/>');var root=s.documentElement;var at=root.attributes.getNamedItem('xmlns:q');t.documentElement.appendChild(root);xmOut(s.xml,t.xml,at.nodeName,at.text,at.ownerDocument.documentElement.nodeName);
// prefix_collision
var s=xmDoc('<s xmlns:p="urn:one"><p:x p:a="1"/></s>');var t=xmDoc('<t xmlns:q="urn:one"><q:x q:a="2"/></t>');var x=s.documentElement.firstChild;var a=x.attributes.item(0);t.documentElement.appendChild(x);xmOut(t.xml,x.nodeName,a.nodeName,x.cloneNode(true).xml);
// detached_node
var s=xmDoc('<s/>');var t=xmDoc('<t/>');var a=s.createElement('a');var x=s.createTextNode('value');a.appendChild(x);t.documentElement.appendChild(a);xmOut(s.xml,t.xml,a.ownerDocument.documentElement.nodeName,x.ownerDocument.documentElement.nodeName);
// same_owner_reload
var s=xmDoc('<s><a><x/></a></s>');var a=s.documentElement.firstChild;var x=a.firstChild;s.loadXML('<s2/>');s.documentElement.appendChild(a);xmOut(s.xml,a.ownerDocument.documentElement.nodeName,x.parentNode.nodeName);
// failed_replace_text
var s=xmDoc('<s>invalid</s>');var t=xmDoc('<t/>');var x=s.documentElement.firstChild;try{t.replaceChild(x,t.documentElement);}catch(e){xmOut(e.Code,s.xml,t.xml,x.ownerDocument.documentElement.nodeName);}
// empty_namespace
var s=xmDoc('<s><a x="1"/></s>');var t=xmDoc('<t xmlns="urn:t"/>');var a=s.documentElement.firstChild;t.documentElement.appendChild(a);xmOut(t.xml,a.namespaceURI,a.cloneNode(true).xml);
"###;
const EXPECTED: &str = "<a id=\"1\"><x>old</x><!--note--><![CDATA[z]]></a>|3|3||||||\\n<s><b/></s>\r\n|<t><i/><a id=\"1\"><x>old</x><!--note--><![CDATA[z]]></a></t>\r\n|True|False|t|t|t|s|t\\n<t><i/><a id=\"2\"><x>changed</x><!--note--><![CDATA[z]]></a></t>\r\n|3|a|id|x|3|2|1|\\nchanged|changed|changed||||||\\n<s><a id=\"2\"><x>changed</x><!--note--><![CDATA[z]]></a><b/></s>\r\n|<t><i/></t>\r\n|s|s|s|changed|changed||\\n<i/>||<s><b/></s>\r\n|<t><a id=\"2\"><x>changed</x><!--note--><![CDATA[z]]></a></t>\r\n|t||||\\n<t><a id=\"2\"><x>changed</x><!--note--><![CDATA[z]]></a></t>\r\n|<a id=\"2\"><x>changed</x><!--note--><![CDATA[z]]></a>|changed|s2|t||||\\n<t><a id=\"2\"><!--note--><![CDATA[z]]></a></t>\r\n|<u><x>changed</x></u>\r\n|u|2|u||||\\nthird|<u><x>third</x></u>\r\n|||||||\\n<x>third</x>|u|u2|third|||||\\n<t><a id=\"2\"><!--note--><![CDATA[z]]></a><x>third</x></t>\r\n|t|t||||||\\n<t xmlns:q=\"urn:two\"><q:b/><q:a xmlns:q=\"urn:one\" q:id=\"1\"><q:x/></q:a></t>\r\n|q:a|q:id|1|1|t|||\\n<s/>\r\n|<a><x/></a>\r\n|<t/>||a||||\\n<s/>\r\n|<t><a/></t>\r\n|t||||||\\n7075|<s><a/></s>\r\n|<t><b/></t>\r\n|s|||||\\n7075|<s><a/></s>\r\n|<t/>\r\n|s|||||\\n7075|<s a=\"1\"/>\r\n|<t/>\r\n|1|||||\\n<s/>\r\n|<t>text<![CDATA[<&]]><!--comment--><?pi value?></t>\r\n|4|t|7||||\\n7075|<t><a><x/></a></t>\r\n|t||||||\\n3|s|t|s|||||\\n<a><x/></a>|t|||||||\\nt||||||||\\n|<t><s xmlns:q=\"urn:q\"><q:a/></s></t>\r\n|xmlns:q|urn:q|t||||\\n<t xmlns:q=\"urn:one\"><q:x q:a=\"2\"/><p:x xmlns:p=\"urn:one\" p:a=\"1\"/></t>\r\n|p:x|p:a|<p:x xmlns:p=\"urn:one\" p:a=\"1\"/>|||||\\n<s/>\r\n|<t><a>value</a></t>\r\n|t|t|||||\\n<s2><a><x/></a></s2>\r\n|s2|a||||||\\n7075|<s>invalid</s>\r\n|<t/>\r\n|s|||||\\n<t xmlns=\"urn:t\"><a xmlns=\"\" x=\"1\"/></t>\r\n||<a x=\"1\"/>||||||\\n";
#[test]
fn moving_nodes_preserves_old_interfaces_in_source_and_bytecode() {
    for compiled in [false, true] {
        let ast = if compiled {
            crate::ks::compiled::parse(&crate::ks::compiler::compile(SOURCE).unwrap()).unwrap()
        } else {
            crate::ks::parser::parse(SOURCE).unwrap()
        };
        assert_eq!(
            Runtime::new("/xml-move-test").render(&ast).unwrap(),
            EXPECTED,
            "compiled={compiled}"
        );
    }
}
