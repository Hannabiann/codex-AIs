# Duktape 2.7.0

Source: <https://duktape.org/duktape-2.7.0.tar.xz>, official release archive.
SHA-256: `90f8d2fa8b5567c6899830ddef2c03f3c27960b11aca222fa17aa7ac613c2890`.
MD5 published on the download page: `b3200b02ab80125b694bae887d7c1ca6`.

This directory contains only the amalgamated `duktape.c`, `duktape.h`,
`duk_config.h`, the original MIT license and author list. Tests, examples,
and command-line tools from the archive are not included.

Local configuration enables `DUK_USE_INTERRUPT_COUNTER` and
`DUK_USE_EXEC_TIMEOUT_CHECK(udata)` calling `cx_script_cancel(udata)`.
This connects the interpreter to cancellation of its owning HTTP operation.
The core interpreter and public header are unmodified.

The host binding lives in `src/xslt/script.c`. It supplies read-only XML
views for XSLT extension functions and no filesystem/network API.
