//! Compact per-library snapshots. Only explicitly listed display fields are persisted.
use super::{Envelope, Saved, Store, write};
use crate::{
    media::{Book, Item, Kind, Library},
    plugins::Credentials,
};
use ring::digest::{Context, SHA256};
use serde::{Deserialize, Serialize};
use std::{fs, io::Read, path::PathBuf};

#[derive(Clone, Deserialize, Serialize)]
pub struct Title {
    pub id: String,
    pub title: String,
    pub kind: Kind,
    pub year: Option<u32>,
    pub author: String,
    pub series: Option<String>,
    pub season: Option<u32>,
    pub episode: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumb: Option<String>,
    #[serde(skip)]
    pub folded: String,
}

impl From<Item> for Title {
    fn from(item: Item) -> Self {
        Self {
            folded: item.title.to_lowercase(),
            id: item.id,
            title: item.title,
            kind: item.kind,
            year: item.year,
            author: item.book.author,
            series: item.series_title,
            season: item.season_number,
            episode: item.index,
            thumb: item.thumb,
        }
    }
}

impl Title {
    pub fn item(&self, library: &str) -> Item {
        Item {
            id: self.id.clone(),
            title: self.title.clone(),
            kind: self.kind,
            year: self.year,
            library_id: Some(library.to_owned()),
            series_title: self.series.clone(),
            index: self.episode,
            season_number: self.season,
            thumb: self.thumb.clone(),
            book: Book {
                author: self.author.clone(),
                ..Book::default()
            },
            ..Item::default()
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct File(PathBuf);

impl Store {
    pub(super) fn search_dir(&self) -> Option<PathBuf> {
        Some(self.dir.as_ref()?.join(format!("{}-search", self.key)))
    }

    pub fn search_file(&self, session: &Credentials, library: &Library) -> Option<File> {
        let path = self.search_dir()?;
        let mut key = Context::new(&SHA256);
        key.update(b"perfuse-library-index-v1\0");
        key.update(session.kind.plugin().id.as_bytes());
        key.update(&[0]);
        key.update(session.server.as_bytes());
        key.update(&[0, library.kind as u8]);
        key.update(library.id.as_bytes());
        if let Ok(token) = session.token.fixed() {
            key.update(&[0]);
            key.update(token.as_bytes());
        } else {
            key.update(&[1]);
            key.update(&session.token.snapshot()?.login.to_le_bytes());
        }
        let hash: String = key
            .finish()
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        Some(File(path.join(format!("{hash}.json"))))
    }
}

const MAX_BYTES: u64 = 64 * 1024 * 1024;
const VERSION: u32 = 2;

impl File {
    pub fn load(&self) -> Option<Saved<Vec<Title>>> {
        let mut bytes = Vec::new();
        fs::File::open(&self.0)
            .ok()?
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() as u64 > MAX_BYTES {
            return None;
        }
        let mut saved: Envelope<Vec<Title>> = serde_json::from_slice(&bytes).ok()?;
        let saved_at = match saved.version {
            // Keep old titles searchable while the index refreshes their thumbnail references.
            1 => 0,
            VERSION => saved.saved_at,
            _ => return None,
        };
        for title in &mut saved.value {
            title.folded = title.title.to_lowercase();
        }
        Some(Saved {
            value: saved.value,
            saved_at,
        })
    }

    pub fn save(&self, titles: &[Title], saved_at: u64) {
        if let Ok(bytes) = serde_json::to_vec(&Envelope {
            version: VERSION,
            saved_at,
            value: titles,
        }) && bytes.len() as u64 <= MAX_BYTES
        {
            write(&self.0, &bytes);
        }
    }

    pub fn remove(&self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{media::LibraryKind, plugins::ServerKind};

    #[test]
    fn remembered_index_is_session_scoped_and_contains_only_display_metadata() {
        let root =
            std::env::temp_dir().join(format!("perfuse-index-fixture-{}", std::process::id()));
        let store = Store::in_dir(Some(root.clone()), "plex", "http://fixture:32400");
        let session = Credentials {
            kind: ServerKind::Plex,
            server: "http://fixture:32400".into(),
            token: "secret-for-index-fixture".into(),
            client_id: "test".into(),
        };
        let library = Library {
            id: "5".into(),
            title: "Movies".into(),
            kind: LibraryKind::Movies,
        };
        let file = store.search_file(&session, &library).unwrap();
        let other = store
            .search_file(
                &Credentials {
                    token: "another-token".into(),
                    ..session.clone()
                },
                &library,
            )
            .unwrap();
        let row = Title::from(Item {
            id: "1".into(),
            title: "Quiet".into(),
            summary: "private synopsis".into(),
            thumb: Some("/library/metadata/1/thumb/12".into()),
            ..Item::default()
        });
        file.save(&[row], 12);
        let restored = file.load().unwrap();
        assert_eq!(restored.value[0].folded, "quiet");
        assert_eq!(
            restored.value[0].item("5").thumb.as_deref(),
            Some("/library/metadata/1/thumb/12")
        );
        assert_eq!(restored.saved_at, 12);
        assert!(other.load().is_none());
        let bytes = fs::read_to_string(&file.0).unwrap();
        assert!(!bytes.contains("private") && !bytes.contains("secret-for-index-fixture"));
        assert!(
            !file
                .0
                .to_string_lossy()
                .contains("secret-for-index-fixture")
        );
        let mut legacy: serde_json::Value = serde_json::from_str(&bytes).unwrap();
        legacy["version"] = 1.into();
        legacy["value"][0].as_object_mut().unwrap().remove("thumb");
        fs::write(&file.0, serde_json::to_vec(&legacy).unwrap()).unwrap();
        let legacy = file.load().unwrap();
        assert_eq!(legacy.saved_at, 0);
        assert_eq!(legacy.value[0].title, "Quiet");
        assert!(legacy.value[0].thumb.is_none());
        store.forget();
        assert!(file.load().is_none());
        let _ = fs::remove_dir(root);
    }
}
