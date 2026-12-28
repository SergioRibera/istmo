//! Files that go in and out of an action.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

static CREATED: AtomicU64 = AtomicU64::new(0);

/// A file an action receives or returns, open for reading.
pub struct ActionFile {
    name: String,
    media_type: String,
    file: File,
}

impl ActionFile {
    /// `file` has to be open for reading and nothing else.
    #[must_use]
    pub fn new(name: impl Into<String>, media_type: impl Into<String>, file: File) -> Self {
        Self {
            name: name.into(),
            media_type: media_type.into(),
            file,
        }
    }

    /// Opens the file at `path` for reading. The client sees its last
    /// component as the name.
    ///
    /// # Errors
    ///
    /// When it cannot be opened, or is not a regular file.
    pub fn open(path: &Path, media_type: impl Into<String>) -> io::Result<Self> {
        // Opening a pipe could wait for ever.
        if !fs::metadata(path)?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a regular file",
            ));
        }
        let name = path
            .file_name()
            .map_or_else(|| "file".to_owned(), |name| name.to_string_lossy().into());
        Ok(Self::new(name, media_type, File::open(path)?))
    }

    /// A file with `content` that is on no folder.
    ///
    /// # Errors
    ///
    /// When there is no room for it.
    pub fn from_bytes(
        name: impl Into<String>,
        media_type: impl Into<String>,
        content: &[u8],
    ) -> io::Result<Self> {
        let path = istmo_core::path::temp_dir().join(format!(
            "istmo-action-{}-{}-{}",
            std::process::id(),
            CREATED.fetch_add(1, Ordering::Relaxed),
            std::time::UNIX_EPOCH
                .elapsed()
                .map_or(0, |since| since.subsec_nanos())
        ));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let written = options
            .open(&path)
            .and_then(|mut file| file.write_all(content))
            // Again, because who gets it refuses one open for writing.
            .and_then(|()| File::open(&path));
        let removed = fs::remove_file(&path);
        let file = written?;
        removed?;
        Ok(Self::new(name, media_type, file))
    }

    /// The name the other side gave it. Never a path.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The media type the other side gave it, which nobody checked.
    #[must_use]
    pub fn media_type(&self) -> &str {
        &self.media_type
    }

    /// The whole content, from the start whatever was read before.
    ///
    /// # Errors
    ///
    /// When it cannot be read or is longer than `most` bytes.
    pub fn read(&mut self, most: u64) -> io::Result<Vec<u8>> {
        self.file.seek(SeekFrom::Start(0))?;
        let mut content = Vec::new();
        (&self.file)
            .take(most.saturating_add(1))
            .read_to_end(&mut content)?;
        if content.len() as u64 > most {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                format!("the file is longer than {most} bytes"),
            ));
        }
        Ok(content)
    }

    /// The open file.
    #[must_use]
    pub fn into_file(self) -> File {
        self.file
    }

    pub(crate) fn try_clone(&self) -> io::Result<Self> {
        Ok(Self::new(
            self.name.clone(),
            self.media_type.clone(),
            self.file.try_clone()?,
        ))
    }
}

impl fmt::Debug for ActionFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ActionFile")
            .field("name", &self.name)
            .field("media_type", &self.media_type)
            .finish_non_exhaustive()
    }
}
