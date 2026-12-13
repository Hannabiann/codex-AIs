# libxml2 2.15.4

Source: https://download.gnome.org/sources/libxml2/2.15/libxml2-2.15.4.tar.xz

Archive SHA-256: `98087fd181d9070724f3fbc65c7377db03038eb92bd882374daff44940138821`.

Vendored for the statically linked XML/XSLT host. Tests, examples, generated documentation and Python bindings are omitted. Build options are selected in `src/xslt/CMakeLists.txt`: no external modules, network loader, catalogs, iconv or ICU. Licenses and source copyright notices are retained.

0.46 changes for the MSXML-compatible schema host:

- `xmlschemas.h` / `xmlschemas.c`: a validation-context type observer reports the selected atomic instance type, including list items. The bridge uses it to check duplicate IDs and unresolved IDREFs, a check absent from this libxml2 version. The abstract-context prefix is unchanged. The callback and its data belong to the individual validation context, with no global callback or shared instance state.
- The observer excludes union members from ID/IDREF closure to reproduce the measured MSXML behavior. Schema validation itself still checks the union's lexical values and facets.
- Empty values of the built-in nonempty list types (`NMTOKENS`, `IDREFS`, `ENTITIES`) are rejected, including restrictions derived from those types.
- `xmlschemastypes.c`: `gMonth` accepts the original XML Schema 1.0 trailing `--` spelling as well as the erratum spelling. Base64 permits XML whitespace, but rejects other stray characters.

`src/xslt/schema.c` owns the integration: compilation, resource callbacks, default attributes, ID metadata and linear-time ID/IDREF checks. Schema dependencies are supplied by the Rust file policy or the in-memory schema cache. The library's unrestricted external loader is never used.

When upgrading libxml2, review these changes against upstream fixes and repeat the schema, DTD and XSLT comparisons. Do not copy the type observer fields into the shared prefix of the internal parser/validator context structures.
