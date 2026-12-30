//! CustomFolderIcons (`src/equicordplugins/customFolderIcons/index.tsx`, GPL-3.0-or-later):
//! per-folder custom image source and icon scale percent storage helpers.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FolderIcon {
    pub url: String,
    #[serde(default = "default_size")]
    pub size: u32,
}

fn default_size() -> u32 {
    100
}

impl FolderIcon {
    pub(crate) fn clamped_size(&self) -> u32 {
        self.size.clamp(MIN_SIZE, MAX_SIZE)
    }
}

/// The ends of the original's size slider, in percent of the folder's tile.
pub(crate) const MIN_SIZE: u32 = 25;
pub(crate) const MAX_SIZE: u32 = 200;

/// The picture a `data:image/...;base64,` URL holds, with its type.
pub(crate) fn data_image(url: &str) -> Option<(&str, Vec<u8>)> {
    use base64::Engine as _;
    let (kind, payload) = url.strip_prefix("data:")?.split_once(";base64,")?;
    if !kind.starts_with("image/") {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(payload.trim())
        .ok()?;
    Some((kind, bytes))
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FolderIconsMap(pub BTreeMap<String, FolderIcon>);

impl FolderIconsMap {
    pub(crate) fn from_str(raw: &str) -> Self {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Self::default();
        }
        // An entry that is no icon (the original writes null for a folder whose icon was taken off) is left out;
        // the others stay.
        serde_json::from_str::<BTreeMap<String, serde_json::Value>>(trimmed)
            .map(|entries| {
                Self(
                    entries
                        .into_iter()
                        .filter_map(|(folder, icon)| {
                            Some((folder, serde_json::from_value(icon).ok()?))
                        })
                        .collect(),
                )
            })
            .unwrap_or_default()
    }

    /// The icons an Equicord backup brought (checked by the import): they replace those of the same folders.
    pub(crate) fn import(&mut self, icons: &serde_json::Value) {
        self.0.extend(Self::from_str(&icons.to_string()).0);
    }

    pub(crate) fn to_json_string(&self) -> String {
        serde_json::to_string(&self.0).unwrap_or_else(|_| "{}".to_owned())
    }

    pub(crate) fn get(&self, folder_id: u64) -> Option<&FolderIcon> {
        let key = folder_id.to_string();
        self.0
            .get(&key)
            .filter(|entry| !entry.url.trim().is_empty())
    }

    pub(crate) fn set(&mut self, folder_id: u64, url: String, size: u32) {
        let key = folder_id.to_string();
        let trimmed = url.trim().to_owned();
        if trimmed.is_empty() {
            self.0.remove(&key);
        } else {
            self.0.insert(
                key,
                FolderIcon {
                    url: trimmed,
                    size: size.clamp(MIN_SIZE, MAX_SIZE),
                },
            );
        }
    }

    pub(crate) fn remove(&mut self, folder_id: u64) {
        self.0.remove(&folder_id.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_folder_icons_and_clamps_scale() {
        let mut map = FolderIconsMap::default();
        map.set(42, "C:\\icons\\gem.png".into(), 350);
        let serialized = map.to_json_string();
        let parsed = FolderIconsMap::from_str(&serialized);
        let entry = parsed.get(42).unwrap();
        assert_eq!(entry.url, "C:\\icons\\gem.png");
        assert_eq!(entry.clamped_size(), 200);
        let mut removed = parsed;
        removed.remove(42);
        assert!(removed.get(42).is_none());
    }

    #[test]
    fn a_folder_without_an_icon_does_not_take_the_others_away() {
        let mut map =
            FolderIconsMap::from_str(r#"{"1":{"url":"https://example.com/a.png"},"2":null}"#);
        assert_eq!(map.get(1).unwrap().clamped_size(), 100);
        assert!(map.get(2).is_none());
        map.import(&serde_json::json!({
            "2": { "url": "https://example.com/b.png", "size": 150 },
        }));
        assert_eq!(map.get(2).unwrap().clamped_size(), 150);
        assert!(map.get(1).is_some());
    }

    #[test]
    fn a_picture_kept_in_the_text_is_read() {
        assert_eq!(
            data_image("data:image/png;base64,AQID"),
            Some(("image/png", vec![1, 2, 3]))
        );
        assert_eq!(data_image("data:text/html;base64,AQID"), None);
        assert_eq!(data_image("https://example.com/a.png"), None);
    }
}
