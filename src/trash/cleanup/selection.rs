use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

const CHUNK_BYTES: usize = 64 * 1024;

// Names stay snapshotted until confirmation, without a heap allocation per target.
#[derive(Default)]
pub(super) struct Selection {
    chunks: Vec<Vec<u8>>,
    len: usize,
}

impl Selection {
    pub fn push(&mut self, name: &OsStr) {
        let name = name.as_bytes();
        debug_assert!(!name.is_empty() && !name.contains(&0) && !name.contains(&b'/'));
        if self
            .chunks
            .last()
            .is_none_or(|chunk| chunk.capacity() - chunk.len() < name.len() + 1)
        {
            self.chunks
                .push(Vec::with_capacity(CHUNK_BYTES.max(name.len() + 1)));
        }
        let chunk = self
            .chunks
            .last_mut()
            .expect("selection chunk was allocated");
        chunk.extend_from_slice(name);
        chunk.push(0);
        self.len += 1;
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn names(&self) -> impl Iterator<Item = &OsStr> {
        self.chunks
            .iter()
            .flat_map(|chunk| chunk.split(|byte| *byte == 0))
            .filter(|name| !name.is_empty())
            .map(OsStr::from_bytes)
    }

    pub fn paths<'a>(&'a self, root: &'a Path) -> impl Iterator<Item = PathBuf> + 'a {
        self.names().map(move |name| root.join(name))
    }
}

#[cfg(test)]
mod tests {
    use super::{CHUNK_BYTES, Selection};
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    #[test]
    fn selection_preserves_order_and_non_utf8_names_across_chunks() {
        let mut selection = Selection::default();
        let root = Path::new("/trash");
        let mut expected = Vec::new();
        for index in 0..1000 {
            let mut name = format!("({index}){}", "x".repeat(220)).into_bytes();
            name.push(0xff);
            let name = OsStr::from_bytes(&name);
            selection.push(name);
            expected.push(root.join(name));
        }
        assert_eq!(selection.len(), expected.len());
        assert!(selection.chunks.len() > 1);
        assert!(
            selection
                .chunks
                .iter()
                .all(|chunk| chunk.capacity() == CHUNK_BYTES)
        );
        assert_eq!(selection.paths(root).collect::<Vec<_>>(), expected);
    }

    #[test]
    fn empty_selection_has_no_paths_or_allocated_chunks() {
        let selection = Selection::default();
        assert!(selection.is_empty());
        assert!(selection.chunks.is_empty());
        assert_eq!(selection.paths(Path::new("/trash")).count(), 0);
    }
}
