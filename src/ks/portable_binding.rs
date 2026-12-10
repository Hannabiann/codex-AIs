//! Bind retained platform backends to verified library bodies, never call names.
use super::parser::Stmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Binding { Excel, BrasXml, FilterRegistry, WaitJob }

pub(crate) fn identify(name: &str, params: &[String], body: &[Stmt]) -> Option<Binding> {
    let binding = match name {
        "jc_expandXPathExcelCells" => Binding::Excel,
        "CXporter__writeXml" => Binding::BrasXml,
        "CRegGenerator_formRegistry" => Binding::FilterRegistry,
        "mp_at_CJobsQueue_waitForJobEnd" => Binding::WaitJob,
        _ => return None,
    };
    let digest = digest(params, body)?;
    KNOWN.iter().any(|(kind, hash)| *kind == binding && *hash == digest).then_some(binding)
}

// Only digests are retained here; vendor programs remain in the mounted volumes.
const KNOWN: &[(Binding, [u8; 32])] = &[
    (Binding::FilterRegistry, [223, 244, 91, 33, 167, 242, 165, 219, 179, 17, 255, 215, 96, 32, 87, 45, 115, 137, 238, 132, 194, 174, 98, 166, 4, 252, 150, 64, 106, 234, 171, 173]),
    (Binding::FilterRegistry, [81, 216, 101, 209, 83, 115, 144, 211, 203, 228, 16, 201, 50, 109, 255, 188, 73, 112, 227, 21, 202, 123, 123, 215, 241, 30, 120, 230, 165, 72, 69, 113]),
    (Binding::Excel, [42, 198, 205, 68, 71, 83, 184, 246, 102, 4, 254, 191, 161, 203, 5, 153, 193, 123, 236, 215, 48, 83, 114, 230, 114, 157, 206, 81, 22, 201, 64, 86]),
    (Binding::Excel, [116, 183, 72, 98, 192, 84, 253, 55, 90, 235, 17, 148, 252, 79, 74, 126, 7, 81, 202, 175, 107, 32, 167, 176, 211, 139, 103, 12, 168, 31, 34, 242]),
    (Binding::BrasXml, [27, 117, 119, 20, 226, 219, 122, 169, 156, 103, 57, 211, 60, 154, 237, 131, 48, 144, 153, 150, 215, 55, 23, 217, 115, 93, 124, 0, 94, 183, 3, 75]),
    (Binding::BrasXml, [219, 59, 77, 70, 93, 22, 110, 196, 114, 49, 143, 186, 7, 38, 83, 103, 9, 82, 209, 104, 62, 237, 62, 138, 243, 151, 221, 30, 197, 160, 193, 247]),
    (Binding::WaitJob, [254, 38, 210, 158, 192, 75, 70, 23, 43, 38, 93, 245, 126, 254, 137, 246, 186, 13, 230, 98, 183, 169, 16, 72, 80, 26, 17, 29, 219, 176, 242, 237]),
    (Binding::WaitJob, [220, 151, 76, 156, 28, 189, 227, 98, 46, 31, 49, 81, 24, 159, 123, 138, 27, 58, 194, 70, 0, 10, 243, 243, 158, 5, 36, 95, 18, 237, 40, 172]),
];

pub(crate) fn digest(params: &[String], body: &[Stmt]) -> Option<[u8; 32]> {
    let mut bytes = Vec::new();
    for param in params { put(&mut bytes, param.as_bytes()); }
    let mut body = body;
    loop {
        match body {
            [stmt] => match stmt.unlocated() {
                Stmt::Synchronized(inner) => {
                    bytes.push(1);
                    body = match inner.unlocated() {
                        Stmt::Block(inner) => inner,
                        _ => std::slice::from_ref(inner.as_ref()),
                    };
                }
                Stmt::Block(inner) => body = inner,
                _ => break,
            },
            _ => break,
        }
    }
    if let [Stmt::Compiled(program, start)] = body {
        bytes.push(2);
        let start_at = program.instructions.get(*start)?.at;
        // Named function bodies occupy distinct ranges. Relative branches and
        // exception offsets survive moving a function within its library.
        let end = program.instructions.iter()
            .filter(|i| matches!(i.op, 0x28 | 0x37))
            .filter_map(|i| { let at = i.number as u32 as usize; (at > start_at).then_some(at) })
            .min().and_then(|at| program.positions.get(&at).copied())
            .unwrap_or(program.instructions.len());
        for i in program.instructions.get(*start..end)? {
            bytes.extend_from_slice(&i.op.to_le_bytes());
            put(&mut bytes, i.text.as_bytes());
            // A nested named declaration contains an absolute address. Do not
            // accept it as a portable backend without a separate contract.
            if matches!(i.op, 0x28 | 0x37) { return None; }
            bytes.extend_from_slice(&i.number.to_le_bytes());
            bytes.extend_from_slice(&i.real.to_bits().to_le_bytes());
            bytes.extend_from_slice(&i.integer.to_le_bytes());
            bytes.extend_from_slice(&(i.offsets.len() as u64).to_le_bytes());
            for n in &i.offsets { bytes.extend_from_slice(&n.to_le_bytes()); }
        }
    } else {
        bytes.push(3);
        let Stmt::Located(first, _) = body.first()? else { return None; };
        let Stmt::Located(last, _) = body.last()? else { return None; };
        if !std::sync::Arc::ptr_eq(&first.source, &last.source) { return None; }
        put(&mut bytes, first.source.text.get(first.start..last.end)?.as_bytes());
    }
    Some(super::source_compat::fingerprint::sha256(&bytes))
}

fn put(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
    out.extend_from_slice(bytes);
}
