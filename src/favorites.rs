use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const MARKER_PREFIX: &str = "pair-";

pub struct Favorites {
    ids: HashSet<String>,
    directory: Option<PathBuf>,
}

impl Favorites {
    pub fn load() -> (Self, Option<String>) {
        let directory = std::env::var_os("LOCALAPPDATA")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .map(|path| path.join("Nusa IDXAPP").join("favorites"));
        Self::load_from(directory)
    }

    fn load_from(directory: Option<PathBuf>) -> (Self, Option<String>) {
        let mut favorites = Self {
            ids: HashSet::new(),
            directory,
        };
        let Some(directory) = favorites.directory.as_deref() else {
            return (
                favorites,
                Some(
                    "Folder data profil Windows tidak tersedia. Favorit berlaku selama sesi ini."
                        .into(),
                ),
            );
        };
        match fs::read_dir(directory) {
            Ok(entries) => {
                let mut warning = None;
                for entry in entries {
                    match entry.and_then(read_marker) {
                        Ok(Some(id)) => {
                            favorites.ids.insert(id);
                        }
                        Ok(None) => {}
                        Err(error) => {
                            warning.get_or_insert_with(|| {
                                format!("Sebagian favorit belum dapat dibaca. {error}")
                            });
                        }
                    }
                }
                (favorites, warning)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => (favorites, None),
            Err(error) => (
                favorites,
                Some(format!("Favorit belum dapat dibaca. {error}")),
            ),
        }
    }

    pub fn contains(&self, id: &str) -> bool {
        self.ids.contains(id)
            || (id.bytes().any(|character| character.is_ascii_uppercase())
                && self.ids.contains(&id.to_ascii_lowercase()))
    }

    pub fn len(&self) -> usize {
        self.ids.len()
    }

    pub fn toggle(&mut self, pair_id: &str) -> Result<bool, String> {
        let id = normalize_id(pair_id).ok_or("ID pair tidak valid.")?;
        let marked = if self.ids.remove(&id) {
            false
        } else {
            self.ids.insert(id.clone());
            true
        };

        let directory = self.directory.as_deref().ok_or_else(|| {
            "Favorit diperbarui untuk sesi ini. Folder data profil Windows tidak tersedia."
                .to_string()
        })?;
        save_marker(directory, &id, marked).map_err(|error| {
            format!("Favorit diperbarui untuk sesi ini. Penyimpanan Windows gagal. {error}")
        })?;
        Ok(marked)
    }
}

fn normalize_id(value: &str) -> Option<String> {
    (!value.is_empty()
        && value.len() <= 80
        && value
            .bytes()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, b'-' | b'_')))
    .then(|| value.to_ascii_lowercase())
}

fn read_marker(entry: fs::DirEntry) -> io::Result<Option<String>> {
    if !entry.file_type()?.is_file() {
        return Ok(None);
    }
    Ok(entry
        .file_name()
        .to_str()
        .and_then(|name| name.strip_prefix(MARKER_PREFIX))
        .and_then(normalize_id))
}

fn save_marker(directory: &Path, id: &str, marked: bool) -> io::Result<()> {
    let path = directory.join(format!("{MARKER_PREFIX}{id}"));
    if marked {
        fs::create_dir_all(directory)?;
        match fs::File::create_new(&path) {
            Ok(_) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                if fs::symlink_metadata(path)?.is_file() {
                    Ok(())
                } else {
                    Err(error)
                }
            }
            Err(error) => Err(error),
        }
    } else {
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TestDirectory(PathBuf);

    impl TestDirectory {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let directory = std::env::temp_dir()
                .join(format!("nusa-idxapp-favorites-{}-{id}", std::process::id(),));
            fs::create_dir(&directory).unwrap();
            Self(directory)
        }

        fn load(&self) -> Favorites {
            let (favorites, warning) = Favorites::load_from(Some(self.0.clone()));
            assert!(warning.is_none());
            favorites
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            if let Ok(entries) = fs::read_dir(&self.0) {
                for entry in entries.flatten() {
                    let _ = fs::remove_file(entry.path());
                }
            }
            let _ = fs::remove_dir(&self.0);
        }
    }

    #[test]
    fn persists_pair_separately_by_quote_and_removes_on_unmark() {
        let profile = TestDirectory::new();
        let mut favorites = profile.load();
        assert_eq!(favorites.toggle("BTCIDR"), Ok(true));
        assert_eq!(favorites.toggle("btcusdt"), Ok(true));

        let mut reopened = profile.load();
        assert!(reopened.contains("BTCIDR"));
        assert!(reopened.contains("btcusdt"));
        assert_eq!(reopened.len(), 2);
        assert_eq!(reopened.toggle("btcidr"), Ok(false));

        let reopened = profile.load();
        assert!(!reopened.contains("btcidr"));
        assert!(reopened.contains("btcusdt"));
    }

    #[test]
    fn separate_sessions_do_not_overwrite_different_pairs() {
        let profile = TestDirectory::new();
        let mut first = profile.load();
        let mut second = profile.load();
        assert_eq!(first.toggle("btcidr"), Ok(true));
        assert_eq!(second.toggle("ethidr"), Ok(true));
        assert_eq!(first.toggle("btcidr"), Ok(false));

        let fresh = profile.load();
        assert!(!fresh.contains("btcidr"));
        assert!(fresh.contains("ethidr"));
    }

    #[test]
    fn keeps_session_favorites_when_profile_is_unavailable() {
        let (mut favorites, warning) = Favorites::load_from(None);
        assert!(warning.is_some());
        assert!(favorites.toggle("ethidr").is_err());
        assert!(favorites.contains("ethidr"));
        assert!(favorites.toggle("../key").is_err());
        assert_eq!(favorites.len(), 1);
    }
}
