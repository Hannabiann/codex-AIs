# Local changes to oxml 0.0.13

This directory contains oxml 0.0.13 under its original MIT OR Apache-2.0 license.
The version in Cargo.lock resolves to this directory through `[patch.crates-io]`.

`Document::insert_fragment_at` in `src/tree/mutate.rs` implements the MSXML
document-fragment insertion behavior observed through kodweb: a fragment can
introduce several document root elements. It validates node kinds, cycles and
root-level character data before moving any node. Ordinary insertion and XML
parsing continue to enforce the single-root rule.

The compatibility tests live in `src/ks/xml_dom_extra_tests.rs` in Codex-AIs.
