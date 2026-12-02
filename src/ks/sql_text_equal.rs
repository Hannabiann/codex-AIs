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
