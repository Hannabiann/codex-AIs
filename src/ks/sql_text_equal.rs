//! SQL equality uses Unicode lowercase, not regex/simple case folding.
//! Keep the common ASCII/Cyrillic path allocation-free. Other scripts retain
//! str::to_lowercase, including contextual final sigma and expanding mappings.
#[derive(Clone, Debug)]
pub struct ExactText {
    folded: String,
}
impl ExactText {
    pub fn new(value: &str) -> Self {
        Self {
            folded: value.to_lowercase(),
        }
    }
    pub fn matches(&self, text: &str) -> bool {
        equal_folded(text, &self.folded)
    }
}
fn equal_folded(text: &str, folded: &str) -> bool {
    let mut expected = folded.chars();
    for c in text.chars() {
        let n = c as u32;
        let lower = match n {
            65..=90 => n + 32,
            0..=127 => n,
            0x400..=0x40f => n + 0x50,
            0x410..=0x42f => n + 0x20,
            0x430..=0x45f => n,
            // Use the whole string: the surrounding characters matter for Σ.
            _ => return text.to_lowercase() == folded,
        };
        if expected.next().map(|c| c as u32) != Some(lower) {
            return false;
        }
    }
    expected.next().is_none()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn equality_retains_unicode_lowercase_semantics() {
        let values = [
            "",
            "Москва",
            "МОСКВА",
            "ё",
            "Ё",
            "е",
            "Й",
            "й",
            "ІЇЄҐ",
            "іїєґ",
            "İ",
            "i\u{307}",
            "Σ",
            "ς",
            "σ",
            "ΟΣ",
            "ος",
            "οσ",
            "ΟΣΑ",
            "Σ\u{301}",
            "K",
            "k",
            "ẞ",
            "ß",
            "ss",
            "😀",
            "A\0B",
            "a\0b",
            "e\u{301}",
            "é",
            "\n",
        ];
        for prefix in ["", "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789", "АБВ"] {
            for a in values {
                for b in values {
                    let a = format!("{prefix}{a}");
                    let b = format!("{prefix}{b}");
                    assert_eq!(
                        equal_folded(&a, &b.to_lowercase()),
                        a.to_lowercase() == b.to_lowercase(),
                        "{a:?} {b:?}"
                    );
                }
            }
        }
    }
    #[test]
    fn every_unicode_scalar_and_context_matches_standard_lowercase() {
        for n in 0..=0x10ffff {
            let Some(c) = char::from_u32(n) else { continue };
            let a = c.to_string();
            let folded = a.to_lowercase();
            assert!(equal_folded(&a, &folded), "U+{n:04X}");
            assert_eq!(equal_folded(&a, "x"), folded == "x", "U+{n:04X}");
        }
        for n in 0..=0x7ff {
            let c = char::from_u32(n).unwrap();
            for text in [format!("A{c}Σ"), format!("{c}ΣA"), format!("А{c}Σ\u{301}")] {
                assert!(equal_folded(&text, &text.to_lowercase()), "{text:?}");
            }
        }
    }
}
