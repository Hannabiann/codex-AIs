# Лицензии зависимостей

Инвентаризация пакетов зафиксированного `Cargo.lock`, включая зависимости сборки и пакеты других платформ/неактивных возможностей, а также встроенных libxml2/libxslt и Duktape. Наличие в списке не означает включения кода пакета в каждый бинарник. Исходники Rust-зависимостей получает Cargo; исходники XML/XSLT-библиотек и Duktape находятся в `vendor/`. Тексты уведомлений приложены без изменения. Лицензия проекта не заменяет лицензии зависимостей.

| Пакет | Версия | Лицензия | Уведомления |
|---|---|---|---|
| addr2line | 0.27.1 | Apache-2.0 OR MIT | [Тексты](docs/licenses/addr2line-0.27.1/) |
| adler2 | 2.0.1 | 0BSD OR MIT OR Apache-2.0 | [Тексты](docs/licenses/adler2-2.0.1/) |
| aho-corasick | 1.1.5 | Unlicense OR MIT | [Тексты](docs/licenses/aho-corasick-1.1.5/) |
| ar_archive_writer | 0.5.5 | Apache-2.0 WITH LLVM-exception | [Тексты](docs/licenses/ar_archive_writer-0.5.5/) |
| backtrace | 0.3.77 | MIT OR Apache-2.0 | [Тексты](docs/licenses/backtrace-0.3.77/) |
| base64 | 0.22.1 | MIT OR Apache-2.0 | [Тексты](docs/licenses/base64-0.22.1/) |
| bitflags | 2.13.2 | MIT OR Apache-2.0 | [Тексты](docs/licenses/bitflags-2.13.2/) |
| block-buffer | 0.10.4 | MIT OR Apache-2.0 | [Тексты](docs/licenses/block-buffer-0.10.4/) |
| bumpalo | 3.20.4 | MIT OR Apache-2.0 | [Тексты](docs/licenses/bumpalo-3.20.4/) |
| bytes | 1.12.1 | MIT | [Тексты](docs/licenses/bytes-1.12.1/) |
| cc | 1.11.2 | MIT OR Apache-2.0 | [Тексты](docs/licenses/cc-1.11.2/) |
| cfg-if | 1.0.5 | MIT OR Apache-2.0 | [Тексты](docs/licenses/cfg-if-1.0.5/) |
| cfg_aliases | 0.2.2 | MIT | [Тексты](docs/licenses/cfg_aliases-0.2.2/) |
| cmake | 0.1.58 | MIT OR Apache-2.0 | [Тексты](docs/licenses/cmake-0.1.58/) |
| charset | 0.1.5 | Apache-2.0 OR MIT | [Тексты](docs/licenses/charset-0.1.5/) |
| constant_time_eq | 0.6.2 | CC0-1.0 OR MIT-0 OR Apache-2.0 | [Тексты](docs/licenses/constant_time_eq-0.6.2/) |
| cpufeatures | 0.2.17 | MIT OR Apache-2.0 | [Тексты](docs/licenses/cpufeatures-0.2.17/) |
| crc32fast | 1.5.4 | MIT OR Apache-2.0 | [Тексты](docs/licenses/crc32fast-1.5.4/) |
| crypto-common | 0.1.7 | MIT OR Apache-2.0 | [Тексты](docs/licenses/crypto-common-0.1.7/) |
| data-encoding | 2.11.1 | MIT | [Тексты](docs/licenses/data-encoding-2.11.1/) |
| digest | 0.10.7 | MIT OR Apache-2.0 | [Тексты](docs/licenses/digest-0.10.7/) |
| Duktape | 2.7.0 | MIT | [Лицензия](vendor/duktape/LICENSE.txt) · [авторы](vendor/duktape/AUTHORS.rst) · [исходники и конфигурация](vendor/duktape/CODEX-CHANGES.md) |
| encoding_rs | 0.8.35 | (Apache-2.0 OR MIT) AND BSD-3-Clause | [Тексты](docs/licenses/encoding_rs-0.8.35/) |
| equivalent | 1.0.3 | Apache-2.0 OR MIT | [Тексты](docs/licenses/equivalent-1.0.3/) |
| find-msvc-tools | 0.1.15 | MIT OR Apache-2.0 | [Тексты](docs/licenses/find-msvc-tools-0.1.15/) |
| flate2 | 1.1.11 | MIT OR Apache-2.0 | [Тексты](docs/licenses/flate2-1.1.11/) |
| generic-array | 0.14.7 | MIT | [Тексты](docs/licenses/generic-array-0.14.7/) |
| getrandom | 0.2.17 | MIT OR Apache-2.0 | [Тексты](docs/licenses/getrandom-0.2.17/) |
| getrandom | 0.4.3 | MIT OR Apache-2.0 | [Тексты](docs/licenses/getrandom-0.4.3/) |
| gif | 0.14.2 | MIT OR Apache-2.0 | [Тексты](docs/licenses/gif-0.14.2/) |
| gimli | 0.34.0 | MIT OR Apache-2.0 | [Тексты](docs/licenses/gimli-0.34.0/) |
| gost94 | 0.10.4 | MIT OR Apache-2.0 | [Тексты](docs/licenses/gost94-0.10.4/) |
| hashbrown | 0.17.2 | MIT OR Apache-2.0 | [Тексты](docs/licenses/hashbrown-0.17.2/) |
| indexmap | 2.14.2 | Apache-2.0 OR MIT | [Тексты](docs/licenses/indexmap-2.14.2/) |
| js-sys | 0.3.107 | MIT OR Apache-2.0 | [Тексты](docs/licenses/js-sys-0.3.107/) |
| libc | 0.2.191 | MIT OR Apache-2.0 | [Тексты](docs/licenses/libc-0.2.191/) |
| libxml2 | 2.15.4 | MIT и уведомления в исходниках | [Уведомления](docs/licenses/libxml2-2.15.4/) · [состав копии](vendor/libxml2/CODEX-CHANGES.md) |
| libxslt / libexslt | 1.1.45 | MIT | [Уведомления](docs/licenses/libxslt-1.1.45/) · [изменения](vendor/libxslt/CODEX-CHANGES.md) |
| mailparse | 0.18.0 | 0BSD | [Тексты](docs/licenses/mailparse-0.18.0/) |
| md-5 | 0.10.6 | MIT OR Apache-2.0 | [Тексты](docs/licenses/md-5-0.10.6/) |
| memchr | 2.8.3 | Unlicense OR MIT | [Тексты](docs/licenses/memchr-2.8.3/) |
| miniz_oxide | 0.9.1 | MIT OR Zlib OR Apache-2.0 | [Тексты](docs/licenses/miniz_oxide-0.9.1/) |
| mio | 1.2.4 | MIT | [Тексты](docs/licenses/mio-1.2.4/) |
| nix | 0.32.0 | MIT | [Тексты](docs/licenses/nix-0.32.0/) |
| ntapi | 0.4.3 | Apache-2.0 OR MIT | [Тексты](docs/licenses/ntapi-0.4.3/) |
| objc2-core-foundation | 0.3.2 | Zlib OR Apache-2.0 OR MIT | [Тексты](docs/licenses/objc2-core-foundation-0.3.2/) |
| objc2-io-kit | 0.3.2 | Zlib OR Apache-2.0 OR MIT | [Тексты](docs/licenses/objc2-io-kit-0.3.2/) |
| object | 0.39.1 | Apache-2.0 OR MIT | [Тексты](docs/licenses/object-0.39.1/) |
| object | 0.40.0 | Apache-2.0 OR MIT | [Тексты](docs/licenses/object-0.40.0/) |
| once_cell | 1.21.4 | MIT OR Apache-2.0 | [Тексты](docs/licenses/once_cell-1.21.4/) |
| oxml (локальное расширение DOM) | 0.0.13 | MIT OR Apache-2.0 | [Тексты](docs/licenses/oxml-0.0.13/) |
| pin-project-lite | 0.2.17 | Apache-2.0 OR MIT | [Тексты](docs/licenses/pin-project-lite-0.2.17/) |
| proc-macro2 | 1.0.107 | MIT OR Apache-2.0 | [Тексты](docs/licenses/proc-macro2-1.0.107/) |
| psm | 0.1.32 | MIT OR Apache-2.0 | [Тексты](docs/licenses/psm-0.1.32/) |
| quote | 1.0.47 | MIT OR Apache-2.0 | [Тексты](docs/licenses/quote-1.0.47/) |
| quoted_printable | 0.5.2 | 0BSD | [Тексты](docs/licenses/quoted_printable-0.5.2/) |
| r-efi | 6.0.0 | MIT OR Apache-2.0 OR LGPL-2.1-or-later | [Тексты](docs/licenses/r-efi-6.0.0/) |
| regex | 1.10.6 | MIT OR Apache-2.0 | [Тексты](docs/licenses/regex-1.10.6/) |
| regex-automata | 0.4.18 | MIT OR Apache-2.0 | [Тексты](docs/licenses/regex-automata-0.4.18/) |
| regex-syntax | 0.8.11 | MIT OR Apache-2.0 | [Тексты](docs/licenses/regex-syntax-0.8.11/) |
| ring | 0.17.14 | Apache-2.0 AND ISC | [Тексты](docs/licenses/ring-0.17.14/) |
| rustc-demangle | 0.1.28 | MIT/Apache-2.0 | [Тексты](docs/licenses/rustc-demangle-0.1.28/) |
| rustls | 0.23.46 | Apache-2.0 OR ISC OR MIT | [Тексты](docs/licenses/rustls-0.23.46/) |
| rustls-pki-types | 1.16.0 | MIT OR Apache-2.0 | [Тексты](docs/licenses/rustls-pki-types-1.16.0/) |
| rustls-webpki | 0.103.17 | ISC | [Тексты](docs/licenses/rustls-webpki-0.103.17/) |
| rustversion | 1.0.23 | MIT OR Apache-2.0 | [Тексты](docs/licenses/rustversion-1.0.23/) |
| sha1 | 0.10.6 | MIT OR Apache-2.0 | [Тексты](docs/licenses/sha1-0.10.6/) |
| sha2 | 0.10.9 | MIT OR Apache-2.0 | [Тексты](docs/licenses/sha2-0.10.9/) |
| shlex | 2.0.1 | MIT OR Apache-2.0 | [Тексты](docs/licenses/shlex-2.0.1/) |
| simd-adler32 | 0.3.10 | MIT | [Тексты](docs/licenses/simd-adler32-0.3.10/) |
| socket2 | 0.5.10 | MIT OR Apache-2.0 | [Тексты](docs/licenses/socket2-0.5.10/) |
| stacker | 0.1.25 | MIT OR Apache-2.0 | [Тексты](docs/licenses/stacker-0.1.25/) |
| streebog | 0.10.2 | MIT OR Apache-2.0 | [Тексты](docs/licenses/streebog-0.10.2/) |
| subtle | 2.6.1 | BSD-3-Clause | [Тексты](docs/licenses/subtle-2.6.1/) |
| syn | 2.0.119 | MIT OR Apache-2.0 | [Тексты](docs/licenses/syn-2.0.119/) |
| syn | 3.0.10 | MIT OR Apache-2.0 | [Тексты](docs/licenses/syn-3.0.10/) |
| sysinfo | 0.37.2 | MIT | [Тексты](docs/licenses/sysinfo-0.37.2/) |
| tokio | 1.43.0 | MIT | [Тексты](docs/licenses/tokio-1.43.0/) |
| tokio-macros | 2.5.0 | MIT | [Тексты](docs/licenses/tokio-macros-2.5.0/) |
| typed-path | 0.13.0 | MIT OR Apache-2.0 | [Тексты](docs/licenses/typed-path-0.13.0/) |
| typenum | 1.20.1 | MIT OR Apache-2.0 | [Тексты](docs/licenses/typenum-1.20.1/) |
| unicode-ident | 1.0.27 | (MIT OR Apache-2.0) AND Unicode-3.0 | [Тексты](docs/licenses/unicode-ident-1.0.27/) |
| untrusted | 0.9.0 | ISC | [Тексты](docs/licenses/untrusted-0.9.0/) |
| version_check | 0.9.5 | MIT/Apache-2.0 | [Тексты](docs/licenses/version_check-0.9.5/) |
| wasi | 0.11.1+wasi-snapshot-preview1 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | [Тексты](docs/licenses/wasi-0.11.1+wasi-snapshot-preview1/) |
| wasm-bindgen | 0.2.130 | MIT OR Apache-2.0 | [Тексты](docs/licenses/wasm-bindgen-0.2.130/) |
| wasm-bindgen-macro | 0.2.130 | MIT OR Apache-2.0 | [Тексты](docs/licenses/wasm-bindgen-macro-0.2.130/) |
| wasm-bindgen-macro-support | 0.2.130 | MIT OR Apache-2.0 | [Тексты](docs/licenses/wasm-bindgen-macro-support-0.2.130/) |
| wasm-bindgen-shared | 0.2.130 | MIT OR Apache-2.0 | [Тексты](docs/licenses/wasm-bindgen-shared-0.2.130/) |
| webpki-roots | 1.0.12 | CDLA-Permissive-2.0 | [Тексты](docs/licenses/webpki-roots-1.0.12/) |
| weezl | 0.1.12 | MIT OR Apache-2.0 | [Тексты](docs/licenses/weezl-0.1.12/) |
| winapi | 0.3.9 | MIT/Apache-2.0 | [Тексты](docs/licenses/winapi-0.3.9/) |
| winapi-i686-pc-windows-gnu | 0.4.0 | MIT/Apache-2.0 | [Тексты](docs/licenses/winapi-i686-pc-windows-gnu-0.4.0/) |
| winapi-x86_64-pc-windows-gnu | 0.4.0 | MIT/Apache-2.0 | [Тексты](docs/licenses/winapi-x86_64-pc-windows-gnu-0.4.0/) |
| windows | 0.61.3 | MIT OR Apache-2.0 | [Тексты](docs/licenses/windows-0.61.3/) |
| windows-collections | 0.2.0 | MIT OR Apache-2.0 | [Тексты](docs/licenses/windows-collections-0.2.0/) |
| windows-core | 0.61.2 | MIT OR Apache-2.0 | [Тексты](docs/licenses/windows-core-0.61.2/) |
| windows-future | 0.2.1 | MIT OR Apache-2.0 | [Тексты](docs/licenses/windows-future-0.2.1/) |
| windows-implement | 0.60.2 | MIT OR Apache-2.0 | [Тексты](docs/licenses/windows-implement-0.60.2/) |
| windows-interface | 0.59.3 | MIT OR Apache-2.0 | [Тексты](docs/licenses/windows-interface-0.59.3/) |
| windows-link | 0.1.3 | MIT OR Apache-2.0 | [Тексты](docs/licenses/windows-link-0.1.3/) |
| windows-link | 0.2.1 | MIT OR Apache-2.0 | [Тексты](docs/licenses/windows-link-0.2.1/) |
| windows-numerics | 0.2.0 | MIT OR Apache-2.0 | [Тексты](docs/licenses/windows-numerics-0.2.0/) |
| windows-result | 0.3.4 | MIT OR Apache-2.0 | [Тексты](docs/licenses/windows-result-0.3.4/) |
| windows-strings | 0.4.2 | MIT OR Apache-2.0 | [Тексты](docs/licenses/windows-strings-0.4.2/) |
| windows-sys | 0.52.0 | MIT OR Apache-2.0 | [Тексты](docs/licenses/windows-sys-0.52.0/) |
| windows-sys | 0.61.2 | MIT OR Apache-2.0 | [Тексты](docs/licenses/windows-sys-0.61.2/) |
| windows-targets | 0.52.6 | MIT OR Apache-2.0 | [Тексты](docs/licenses/windows-targets-0.52.6/) |
| windows-threading | 0.1.0 | MIT OR Apache-2.0 | [Тексты](docs/licenses/windows-threading-0.1.0/) |
| windows_aarch64_gnullvm | 0.52.6 | MIT OR Apache-2.0 | [Тексты](docs/licenses/windows_aarch64_gnullvm-0.52.6/) |
| windows_aarch64_msvc | 0.52.6 | MIT OR Apache-2.0 | [Тексты](docs/licenses/windows_aarch64_msvc-0.52.6/) |
| windows_i686_gnu | 0.52.6 | MIT OR Apache-2.0 | [Тексты](docs/licenses/windows_i686_gnu-0.52.6/) |
| windows_i686_gnullvm | 0.52.6 | MIT OR Apache-2.0 | [Тексты](docs/licenses/windows_i686_gnullvm-0.52.6/) |
| windows_i686_msvc | 0.52.6 | MIT OR Apache-2.0 | [Тексты](docs/licenses/windows_i686_msvc-0.52.6/) |
| windows_x86_64_gnu | 0.52.6 | MIT OR Apache-2.0 | [Тексты](docs/licenses/windows_x86_64_gnu-0.52.6/) |
| windows_x86_64_gnullvm | 0.52.6 | MIT OR Apache-2.0 | [Тексты](docs/licenses/windows_x86_64_gnullvm-0.52.6/) |
| windows_x86_64_msvc | 0.52.6 | MIT OR Apache-2.0 | [Тексты](docs/licenses/windows_x86_64_msvc-0.52.6/) |
| xmlschema | 0.0.14 | MIT OR Apache-2.0 | [Тексты](docs/licenses/xmlschema-0.0.14/) |
| zeroize | 1.9.2 | Apache-2.0 OR MIT | [Тексты](docs/licenses/zeroize-1.9.2/) |
| zeroize_derive | 1.5.0 | Apache-2.0 OR MIT | [Тексты](docs/licenses/zeroize_derive-1.5.0/) |
| zip | 9.8.2 | MIT | [Тексты](docs/licenses/zip-9.8.2/) |
