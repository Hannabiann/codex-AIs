//! Synthetic XML cases compared with native MSXML through kodweb.
use super::*;
#[test]
fn named_map_rejects_itself_without_recursive_locking() {
    let source="var d=new OLEobject('Msxml2.DOMDocument.6.0');d.loadXML('<r/>');var m=d.documentElement.attributes;try{m.setNamedItem(m);}catch(e){Output().PrintS(e.Code);}Output().PrintS(d.xml);";
    let ast = crate::ks::parser::parse(source).unwrap();
    assert_eq!(
        Runtime::new("/xml-extra-test").render(&ast).unwrap(),
        "7075<r/>\r\n"
    );
}
#[test]
fn document_clone_preserves_dom_that_cannot_be_reparsed_as_xml() {
    let source="var d=new OLEobject('Msxml2.DOMDocument.6.0');d.loadXML('<r/>');d.documentElement.appendChild(d.createElement('q:x'));var c=d.cloneNode(true);Output().PrintS(c.xml);c.documentElement.setAttribute('a','1');Output().PrintS(d.xml);";
    let ast = crate::ks::parser::parse(source).unwrap();
    assert_eq!(
        Runtime::new("/xml-extra-test").render(&ast).unwrap(),
        "<r><q:x/></r>\r\n<r><q:x/></r>\r\n"
    );
}
const CASES: &[(&str,&str,&str)] = &[
("attribute_remove",r###"var d=xmDoc('<r a="old"/>');var r=d.documentElement;var a=r.attributes.item(0);var q=d.selectNodes('//@a');r.removeAttribute('a');xmOut(d.xml,a.nodeName,a.text,a.xml,a.parentNode,q.length,q.item(0).text);a.nodeValue='new';xmOut(d.xml,a.xml);"###,"<r/>\r\n|a|old|a=\"old\"||1|old||\\n<r/>\r\n|a=\"new\"|||||||\\n"),
("attribute_set",r###"var d=xmDoc('<r a="old"/>');var r=d.documentElement;var a=r.attributes.item(0);r.setAttribute('a','new');xmOut(d.xml,a.text,a.xml);r.removeAttribute('a');r.setAttribute('a','third');xmOut(d.xml,a.text,a.xml);"###,"<r a=\"new\"/>\r\n|new|a=\"new\"||||||\\n<r a=\"third\"/>\r\n|new|a=\"new\"||||||\\n"),
("create_attribute",r###"var d=xmDoc('<r/>');var a=d.createAttribute('id');a.value='12';xmOut(a.name,a.text,a.value,a.xml,a.nodeType,a.specified,a.parentNode,a.ownerDocument.nodeName);var old=d.documentElement.setAttributeNode(a);xmOut(old,d.xml,a.xml);"###,"id|12|12|id=\"12\"|2|True||#document|\\n|<r id=\"12\"/>\r\n|id=\"12\"||||||\\n"),
("replace_attribute",r###"var d=xmDoc('<r a="old"/>');var r=d.documentElement;var old=r.getAttributeNode('a');var a=d.createAttribute('a');a.nodeValue='new';var removed=r.setAttributeNode(a);xmOut(removed.xml,old.xml,d.xml,removed.parentNode);old.nodeValue='detached';xmOut(d.xml,removed.xml);"###,"a=\"old\"|a=\"old\"|<r a=\"new\"/>\r\n||||||\\n<r a=\"new\"/>\r\n|a=\"detached\"|||||||\\n"),
("remove_attribute_node",r###"var d=xmDoc('<r a="1" b="2"/>');var r=d.documentElement;var a=r.getAttributeNode('a');var removed=r.removeAttributeNode(a);xmOut(removed.xml,a.xml,d.xml);var again=r.removeAttributeNode(a);xmOut(again,d.xml);"###,"a=\"1\"|a=\"1\"|<r b=\"2\"/>\r\n||||||\\nE7075/Invoke method failure: . Bad argument ()"),
("named_map",r###"var d=xmDoc('<r a="1"/>');var r=d.documentElement;var map=r.attributes;var a=d.createAttribute('a');a.nodeValue='2';var removed=map.setNamedItem(a);xmOut(removed.xml,d.xml,map.length);var b=map.removeNamedItem('a');xmOut(b.xml,a.xml,d.xml,map.length,map.removeNamedItem('absent'));"###,"a=\"2\"|<r a=\"2\"/>\r\n|1||||||\\na=\"2\"|a=\"2\"|<r/>\r\n|0|||||\\n"),
("cross_attribute",r###"var s=xmDoc('<s a="1"/>');var t=xmDoc('<t a="2"/>');var a=s.documentElement.getAttributeNode('a');var old=t.documentElement.setAttributeNode(a);xmOut(s.xml,t.xml,a.ownerDocument.documentElement.nodeName,old.xml);a.nodeValue='3';xmOut(s.xml,t.xml);"###,"E7075/Invoke method failure: . msxml6.dll application. Перед присвоением атрибутов другому узлу их необходимо удалить.\r\n"),
("create_node",r###"var d=xmDoc('<r/>');var n=d.createNode(1,'q:item','urn:q');var a=d.createNode(2,'q:code','urn:q');a.nodeValue='7';n.setAttributeNode(a);d.documentElement.appendChild(n);xmOut(d.xml,n.nodeName,n.baseName,n.namespaceURI,n.prefix,a.xml,a.ownerDocument.nodeName);"###,"<r><q:item xmlns:q=\"urn:q\" q:code=\"7\"/></r>\r\n|q:item|item|urn:q|q|q:code=\"7\"|#document||\\n"),
("create_node_types",r###"var d=xmDoc('<r/>');var t=d.createNode(3,'','');t.nodeValue='text';var c=d.createNode(4,'','');c.nodeValue='<&';var m=d.createNode(8,'','');m.nodeValue='note';d.documentElement.appendChild(t);d.documentElement.appendChild(c);d.documentElement.appendChild(m);xmOut(d.xml,t.nodeType,c.nodeType,m.nodeType);"###,"<r>text<![CDATA[<&]]><!--note--></r>\r\n|3|4|8|||||\\n"),
("create_pi",r###"var d=xmDoc('<r/>');var pi=d.createProcessingInstruction('test','hello');d.insertBefore(pi,d.documentElement);xmOut(d.xml,pi.target,pi.data,pi.nodeValue);pi.data='changed';xmOut(d.xml,pi.text);"###,"<?test hello?>\r\n<r/>\r\n|test|hello|hello|||||\\n<?test changed?>\r\n<r/>\r\n|changed|||||||\\n"),
("character_data",r###"var d=xmDoc('<r>abcd</r>');var t=d.documentElement.firstChild;xmOut(t.data,t.length,t.substringData(1,2));t.appendData('EF');t.insertData(2,'!');t.deleteData(1,2);t.replaceData(1,2,'--');xmOut(d.xml,t.data,t.length);"###,"abcd|4|bc||||||\\n<r>a--EF</r>\r\n|a--EF|5||||||\\n"),
("character_errors",r###"var d=xmDoc('<r>abc</r>');var t=d.documentElement.firstChild;try{t.insertData(9,'x');}catch(e){xmOut(e.Code,t.data);}try{t.substringData(-1,1);}catch(e){xmOut(e.Code,t.data);}xmOut(t.substringData(1,99));"###,"7075|abc|||||||\\n7075|abc|||||||\\nbc||||||||\\n"),
("split_text",r###"var d=xmDoc('<r>abcd</r>');var t=d.documentElement.firstChild;var q=d.selectNodes('/r/text()');var b=t.splitText(2);xmOut(t.xml,b.xml,d.xml,d.documentElement.childNodes.length,q.length,q.item(0).text,b.parentNode.nodeName);"###,"ab|cd|<r>abcd</r>\r\n|2|1|ab|r||\\n"),
("normalize",r###"var d=xmDoc('<r/>');var r=d.documentElement;var a=d.createTextNode('a');var b=d.createTextNode('b');r.appendChild(a);r.appendChild(b);var l=r.childNodes;var q=d.selectNodes('/r/text()');r.normalize();xmOut(d.xml,l.length,q.length,a.text,b.text,b.parentNode,q.item(1).text);"###,"<r>ab</r>\r\n|1|2|a|b||b||\\n"),
("get_tags",r###"var d=xmDoc('<r><x a="1"><x/></x><y/></r>');var l=d.getElementsByTagName('x');var all=d.documentElement.getElementsByTagName('*');xmOut(l.length,all.length,l.item(0).xml);d.documentElement.appendChild(d.createElement('x'));xmOut(l.length,all.length);d.loadXML('<n><x/></n>');xmOut(l.length,all.length);"###,"2|3|<x a=\"1\"><x/></x>||||||\\n2|3|||||||\\n2|3|||||||\\n"),
("get_tags_ns",r###"var d=xmDoc('<r xmlns:p="u"><p:x/><x/></r>');xmOut(d.getElementsByTagName('x').length,d.getElementsByTagName('p:x').length,d.getElementsByTagName('*').length);"###,"1|1|3||||||\\n"),
("fragment",r###"var d=xmDoc('<r/>');var f=d.createDocumentFragment();var a=d.createElement('a');var b=d.createElement('b');f.appendChild(a);f.appendChild(b);var l=f.childNodes;xmOut(f.nodeName,f.nodeType,f.xml,l.length,f.parentNode);var ret=d.documentElement.appendChild(f);xmOut(d.xml,f.xml,l.length,a.parentNode.nodeName,ret.nodeType,ret.xml);"###,"#document-fragment|11|<a/><b/>|2|||||\\n<r><a/><b/></r>\r\n||0|r|11||||\\n"),
("fragment_cross",r###"var s=xmDoc('<s/>');var t=xmDoc('<t/>');var f=s.createDocumentFragment();var a=s.createElement('a');f.appendChild(a);var ret=t.documentElement.appendChild(f);xmOut(s.xml,t.xml,f.ownerDocument.documentElement.nodeName,a.ownerDocument.documentElement.nodeName,ret.nodeType,f.childNodes.length);"###,"<s/>\r\n|<t><a/></t>\r\n|t|t|11|0|||\\n"),
("namespace_map",r###"var d=xmDoc('<r xmlns:p="urn:p" p:a="1"/>');var m=d.documentElement.attributes;xmOut(m.getQualifiedItem('a','urn:p').xml,m.getQualifiedItem('a','').xml);"###,"E7010/"),
("properties",r###"var d=xmDoc('<r a="1">text</r>');var r=d.documentElement;xmOut(r.specified,r.parsed,r.definition,r.dataType,r.nodeTypedValue);xmOut(d.url,d.doctype,d.implementation.hasFeature('XML','1.0'));"###,"True|True|||text||||\\n||True||||||\\n"),
("clone_document",r###"var d=xmDoc('<r a="1"><x/></r>');var c=d.cloneNode(true);xmOut(c.nodeType,c.xml,c.documentElement.nodeName);c.documentElement.setAttribute('a','2');xmOut(d.xml,c.xml);"###,"9|<r a=\"1\"><x/></r>\r\n|r||||||\\n<r a=\"1\"><x/></r>\r\n|<r a=\"2\"><x/></r>\r\n|||||||\\n"),
("root_set",r###"var d=xmDoc('<r/>');var n=d.createElement('n');var old=d.documentElement;d.documentElement=n;xmOut(d.xml,old.xml,old.parentNode,n.parentNode.nodeName);"###,"<n/>\r\n|<r/>||#document|||||\\n"),
("dom4",r###"var d=new OLEobject('Msxml2.DOMDocument.4.0');d.validateOnParse=false;xmOut(d.loadXML('<r/>'),d.xml);"###,"True|<r/>\r\n|||||||\\n"),
("dom3",r###"var d=new OLEobject('Msxml2.DOMDocument.3.0');d.validateOnParse=false;xmOut(d.loadXML('<r/>'),d.xml);"###,"True|<r/>\r\n|||||||\\n"),
("legacy",r###"var d=new OLEobject('Microsoft.XMLDOM');d.validateOnParse=false;xmOut(d.loadXML('<r/>'),d.xml);"###,"True|<r/>\r\n|||||||\\n"),
("cross_detached_attribute",r###"var s=xmDoc('<s a="1"/>');var t=xmDoc('<t a="2"/>');var a=s.documentElement.getAttributeNode('a');s.documentElement.removeAttributeNode(a);var old=t.documentElement.setAttributeNode(a);xmOut(s.xml,t.xml,a.ownerDocument.documentElement.nodeName,old.xml);a.nodeValue='3';xmOut(s.xml,t.xml);"###,"<s/>\r\n|<t a=\"1\"/>\r\n|t|a=\"2\"|||||\\n<s/>\r\n|<t a=\"3\"/>\r\n|||||||\\n"),
("fragment_failure",r###"var d=xmDoc('<r/>');var f=d.createDocumentFragment();f.appendChild(d.createElement('a'));f.appendChild(d.createElement('b'));try{d.replaceChild(f,d.documentElement);}catch(e){xmOut(e.Code,d.xml,f.xml,f.childNodes.length);}xmOut(d.xml,f.xml,f.childNodes.length);"###,"<a/>\r\n<b/>\r\n||0||||||\\n"),
("attribute_ns_replace",r###"var d=xmDoc('<r xmlns:p="urn:p" p:a="1"/>');var r=d.documentElement;var old=r.getAttributeNode('p:a');var fresh=d.createNode(2,'q:a','urn:p');fresh.nodeValue='2';var removed=r.setAttributeNode(fresh);xmOut(d.xml,removed.xml,old.xml,r.attributes.length);"###,"<r xmlns:p=\"urn:p\" xmlns:q=\"urn:p\" q:a=\"2\"/>\r\n|p:a=\"1\"|p:a=\"1\"|2|||||\\n"),
("qualified_create_element",r###"var d=xmDoc('<r/>');var x=d.createElement('q:x');d.documentElement.appendChild(x);xmOut(d.xml,x.nodeName,x.prefix,x.namespaceURI);"###,"<r><q:x/></r>\r\n|q:x|q||||||\\n"),
("fragment_append_roots",r###"var d=xmDoc('<r/>');var f=d.createDocumentFragment();f.appendChild(d.createElement('a'));f.appendChild(d.createElement('b'));d.appendChild(f);xmOut(d.xml,f.xml,d.documentElement.nodeName);"###,"E7075/Invoke method failure: . msxml6.dll application. В документах XML допускается только один элемент верхнего уровня.\r\n"),
("qualified_set_attribute",r###"var d=xmDoc('<r xmlns:q="urn:q" q:a="1"/>');var r=d.documentElement;var a=r.getAttributeNode('q:a');r.setAttribute('q:a','2');r.setAttribute('q:b','3');xmOut(d.xml,a.xml,a.namespaceURI,r.getAttributeNode('q:b').namespaceURI);r.setAttribute('xmlns:p','urn:p');xmOut(d.xml,r.attributes.getNamedItem('xmlns:p').text);"###,"<r xmlns:q=\"urn:q\" q:a=\"2\" q:b=\"3\"/>\r\n|q:a=\"2\"|urn:q||||||\\n<r xmlns:q=\"urn:q\" q:a=\"2\" q:b=\"3\" xmlns:p=\"urn:p\"/>\r\n|urn:p|||||||\\n"),
];
#[test]
fn additional_dom_operations_match_native_in_source_and_bytecode() {
    for compiled in [false, true] {
        for (name, body, expected) in CASES {
            let source = format!(
                r###"function xmDoc(s){{var d=new OLEobject('Msxml2.DOMDocument.6.0');d.async=false;d.validateOnParse=false;d.loadXML(s);return d;}}function xmOut(a,b,c,d,e,f,g,h,i){{Output().PrintS(a,'|',b,'|',c,'|',d,'|',e,'|',f,'|',g,'|',h,'|',i,'\n');}}try{{{body}}}catch(e){{Output().PrintS('E',e.Code,'/',e.errText);}}"###
            );
            let ast = if compiled {
                crate::ks::compiled::parse(&crate::ks::compiler::compile(&source).unwrap()).unwrap()
            } else {
                crate::ks::parser::parse(&source).unwrap()
            };
            let actual = Runtime::new("/xml-extra-test").render(&ast).unwrap();
            let normalize = |s: &str| {
                s.split_once("E7075/")
                    .map(|(a, _)| format!("{a}E7075/"))
                    .unwrap_or_else(|| s.into())
            };
            assert_eq!(
                normalize(&actual),
                normalize(expected),
                "{name}, compiled={compiled}"
            );
        }
    }
}
