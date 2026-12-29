//! String descriptors, USB 2.0, 9.6.7.
use board::Figures;
use serde_json::Value;

const ENGLISH: u16 = 0x0409;

/// Manufacturer, product and serial number as the entry has them. An empty one does not exist.
pub(crate) struct Texts([String; 3]);

impl Texts {
    pub fn new(figures: &Figures) -> Self {
        let text = |key: &str| figures.value(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        Self(["manufacturer", "product", "serial_number"].map(text))
    }
    /// Their numbers for the device descriptor, 0 for those that do not exist.
    pub fn numbers(&self) -> [u8; 3] {
        [0, 1, 2].map(|which| if self.0[which].is_empty() { 0 } else { which as u8 + 1 })
    }
    /// Number 0 names the language.
    pub fn descriptor(&self, number: u8) -> Option<Vec<u8>> {
        let data: Vec<u8> = if number == 0 {
            ENGLISH.to_le_bytes().to_vec()
        } else {
            let text = self.0.get(usize::from(number) - 1).filter(|text| !text.is_empty())?;
            text.encode_utf16().take(126).flat_map(u16::to_le_bytes).collect()
        };
        Some([&[data.len() as u8 + 2, 3], &data[..]].concat())
    }
}
