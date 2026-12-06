//! An image source that serves the files of a map.

/// Serves the files of a map as images, by path as written in the manifest.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemorySource {
    /// The bytes of each file.
    pub files: alloc::collections::BTreeMap<alloc::string::String, alloc::vec::Vec<u8>>,
}

impl crate::flash::ImageSource for MemorySource {
    async fn read(&mut self, path: &str) -> Result<alloc::vec::Vec<u8>, alloc::string::String> {
        self.files
            .get(path)
            .cloned()
            .ok_or_else(|| alloc::string::String::from("no such file"))
    }
}
