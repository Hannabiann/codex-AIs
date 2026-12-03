# libxslt 1.1.45 / libexslt

Source: https://download.gnome.org/sources/libxslt/1.1/libxslt-1.1.45.tar.xz

Archive SHA-256: `9acfe68419c4d06a45c550321b3212762d92f41465062ca4ea19e632ee5d216e`.

Tests, examples, documentation, command-line programs and Python bindings are omitted. Licenses and source copyright notices are retained.

`libxslt/transform.c`: `xsltApplyStylesheetInternal` keeps an existing `initialContextNode` and starts from that node. The ordinary document default is unchanged. This supports MSXML `element.transformNode` while retaining the owner document for absolute XPath and `key()`.

`xsltApplySequenceConstructor` and `xsltElement` retain an empty text child when an explicit sequence constructor produces no content. MSXML serializes these results as `<e></e>`, while a literal element without content stays `<e />`. Attributes are processed before adding the empty child.

Build options are selected in `src/xslt/CMakeLists.txt`. Debug callbacks support request cancellation; the profiler and loadable modules are disabled. `src/xslt/bridge.c` owns the file policy, callbacks, result serialization and allocation boundary.
