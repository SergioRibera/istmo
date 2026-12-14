//! Integration test: hand-rolled `FilePicker` backend backed by a real
//! tempfile, exercising the full wire round-trip + fd bridging + std
//! trait wrappers end-to-end, plus folder picking, listing and
//! bookmarks over a temp directory.

#![allow(clippy::similar_names, clippy::items_after_statements)]

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use istmo_core::{NativeHandleId, Runtime};
use istmo_file_picker::{
    FilePicker, FilePickerClient, FilePickerError, FilePickerHost, FolderBookmark,
    FolderPickConfig, PickConfig, PickedFile, PickedFileReader, PickedFileWriter, PickedFolder,
    RawFileHandle, SaveConfig,
};

#[derive(Debug, Clone, PartialEq, Eq)]
enum Held {
    File(PathBuf),
    Folder(PathBuf),
}

#[derive(Debug)]
struct TempFileBackend {
    files: Mutex<HashMap<u64, Held>>,
    next_id: Mutex<u64>,
    path: PathBuf,
    seed_contents: &'static [u8],
    /// What `pick_folder` returns.
    folder: PathBuf,
}

impl TempFileBackend {
    fn new(path: PathBuf, seed_contents: &'static [u8]) -> Self {
        Self::with_folder(path, seed_contents, PathBuf::new())
    }

    fn with_folder(path: PathBuf, seed_contents: &'static [u8], folder: PathBuf) -> Self {
        Self {
            files: Mutex::new(HashMap::new()),
            next_id: Mutex::new(1),
            path,
            seed_contents,
            folder,
        }
    }

    fn alloc(&self, held: Held) -> NativeHandleId {
        let id = {
            let mut n = self.next_id.lock().expect("id counter");
            let id = *n;
            *n += 1;
            id
        };
        self.files.lock().expect("files map").insert(id, held);
        NativeHandleId::new(id)
    }

    fn lookup(&self, id: NativeHandleId) -> Result<Held, FilePickerError> {
        self.files
            .lock()
            .expect("files map")
            .get(&id.get())
            .cloned()
            .ok_or_else(|| FilePickerError::NotFound(format!("handle {}", id.get())))
    }

    fn lookup_file(&self, id: NativeHandleId) -> Result<PathBuf, FilePickerError> {
        match self.lookup(id)? {
            Held::File(path) => Ok(path),
            Held::Folder(_) => Err(FilePickerError::UnsupportedOperation("a folder".into())),
        }
    }

    fn lookup_folder(&self, id: NativeHandleId) -> Result<PathBuf, FilePickerError> {
        match self.lookup(id)? {
            Held::Folder(path) => Ok(path),
            Held::File(_) => Err(FilePickerError::UnsupportedOperation("a file".into())),
        }
    }

    fn folder(&self, path: PathBuf) -> PickedFolder {
        let display_name = name_of(&path);
        PickedFolder {
            display_name,
            handle: self.alloc(Held::Folder(path)),
        }
    }
}

fn children(dir: &std::path::Path, dirs: bool) -> Result<Vec<PathBuf>, FilePickerError> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| FilePickerError::Io(e.to_string()))?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_dir() == dirs)
        .collect();
    out.sort();
    Ok(out)
}

fn name_of(path: &std::path::Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

impl FilePicker for TempFileBackend {
    async fn pick_file(&self, _config: PickConfig) -> Result<Option<PickedFile>, FilePickerError> {
        std::fs::write(&self.path, self.seed_contents)
            .map_err(|e| FilePickerError::Io(e.to_string()))?;
        let size = std::fs::metadata(&self.path)
            .map_err(|e| FilePickerError::Io(e.to_string()))?
            .len();
        let display_name = self
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let handle = self.alloc(Held::File(self.path.clone()));
        Ok(Some(PickedFile {
            display_name,
            mime_type: Some("text/plain".into()),
            size: Some(size),
            handle,
        }))
    }

    async fn pick_files(&self, config: PickConfig) -> Result<Vec<PickedFile>, FilePickerError> {
        Ok(self.pick_file(config).await?.into_iter().collect())
    }

    async fn save_file(&self, _config: SaveConfig) -> Result<Option<PickedFile>, FilePickerError> {
        std::fs::write(&self.path, b"").map_err(|e| FilePickerError::Io(e.to_string()))?;
        let display_name = self
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let handle = self.alloc(Held::File(self.path.clone()));
        Ok(Some(PickedFile {
            display_name,
            mime_type: None,
            size: Some(0),
            handle,
        }))
    }

    async fn open_read(&self, file: NativeHandleId) -> Result<RawFileHandle, FilePickerError> {
        let path = self.lookup_file(file)?;
        let f = std::fs::File::open(&path).map_err(|e| FilePickerError::Io(e.to_string()))?;
        Ok(RawFileHandle {
            raw: raw_from_file(f),
        })
    }

    async fn open_write(&self, file: NativeHandleId) -> Result<RawFileHandle, FilePickerError> {
        let path = self.lookup_file(file)?;
        let f = std::fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(&path)
            .map_err(|e| FilePickerError::Io(e.to_string()))?;
        Ok(RawFileHandle {
            raw: raw_from_file(f),
        })
    }

    async fn path(&self, file: NativeHandleId) -> Result<Option<String>, FilePickerError> {
        let (Held::File(path) | Held::Folder(path)) = self.lookup(file)?;
        Ok(Some(path.to_string_lossy().into_owned()))
    }

    async fn pick_folder(
        &self,
        _config: FolderPickConfig,
    ) -> Result<Option<PickedFolder>, FilePickerError> {
        Ok(Some(self.folder(self.folder.clone())))
    }

    async fn pick_folders(
        &self,
        config: FolderPickConfig,
    ) -> Result<Vec<PickedFolder>, FilePickerError> {
        Ok(self.pick_folder(config).await?.into_iter().collect())
    }

    async fn list_files(&self, folder: NativeHandleId) -> Result<Vec<PickedFile>, FilePickerError> {
        let dir = self.lookup_folder(folder)?;
        Ok(children(&dir, false)?
            .into_iter()
            .map(|path| PickedFile {
                display_name: name_of(&path),
                mime_type: None,
                size: std::fs::metadata(&path).ok().map(|m| m.len()),
                handle: self.alloc(Held::File(path)),
            })
            .collect())
    }

    async fn list_folders(
        &self,
        folder: NativeHandleId,
    ) -> Result<Vec<PickedFolder>, FilePickerError> {
        let dir = self.lookup_folder(folder)?;
        Ok(children(&dir, true)?
            .into_iter()
            .map(|path| self.folder(path))
            .collect())
    }

    async fn bookmark_folder(
        &self,
        folder: NativeHandleId,
    ) -> Result<FolderBookmark, FilePickerError> {
        let dir = self.lookup_folder(folder)?;
        Ok(FolderBookmark {
            bytes: dir.to_string_lossy().into_owned().into_bytes(),
        })
    }

    async fn restore_folder(
        &self,
        bookmark: FolderBookmark,
    ) -> Result<PickedFolder, FilePickerError> {
        let dir = PathBuf::from(
            String::from_utf8(bookmark.bytes)
                .map_err(|e| FilePickerError::NotFound(e.to_string()))?,
        );
        if !dir.is_dir() {
            return Err(FilePickerError::NotFound(dir.display().to_string()));
        }
        Ok(self.folder(dir))
    }

    async fn forget_folder(&self, _bookmark: FolderBookmark) -> Result<(), FilePickerError> {
        Ok(())
    }

    async fn create_file(
        &self,
        folder: NativeHandleId,
        name: String,
        mime_type: Option<String>,
    ) -> Result<PickedFile, FilePickerError> {
        let path = self.lookup_folder(folder)?.join(checked(&name)?);
        std::fs::File::create_new(&path).map_err(|e| FilePickerError::Io(e.to_string()))?;
        Ok(PickedFile {
            display_name: name,
            mime_type,
            size: Some(0),
            handle: self.alloc(Held::File(path)),
        })
    }

    async fn create_folder(
        &self,
        parent: NativeHandleId,
        name: String,
    ) -> Result<PickedFolder, FilePickerError> {
        let path = self.lookup_folder(parent)?.join(checked(&name)?);
        std::fs::create_dir(&path).map_err(|e| FilePickerError::Io(e.to_string()))?;
        Ok(self.folder(path))
    }

    async fn rename(&self, item: NativeHandleId, name: String) -> Result<String, FilePickerError> {
        let held = self.lookup(item)?;
        let (Held::File(from) | Held::Folder(from)) = &held;
        let to = from.with_file_name(checked(&name)?);
        self.relocate(item, &held, to)?;
        Ok(name)
    }

    async fn move_to(
        &self,
        item: NativeHandleId,
        folder: NativeHandleId,
    ) -> Result<String, FilePickerError> {
        let held = self.lookup(item)?;
        let (Held::File(from) | Held::Folder(from)) = &held;
        let name = name_of(from);
        let to = self.lookup_folder(folder)?.join(&name);
        self.relocate(item, &held, to)?;
        Ok(name)
    }

    async fn copy_file(
        &self,
        file: NativeHandleId,
        folder: NativeHandleId,
    ) -> Result<PickedFile, FilePickerError> {
        let from = self.lookup_file(file)?;
        let to = self.lookup_folder(folder)?.join(name_of(&from));
        let size = std::fs::copy(&from, &to).map_err(|e| FilePickerError::Io(e.to_string()))?;
        Ok(PickedFile {
            display_name: name_of(&to),
            mime_type: None,
            size: Some(size),
            handle: self.alloc(Held::File(to)),
        })
    }

    async fn copy_folder(
        &self,
        _source: NativeHandleId,
        _folder: NativeHandleId,
    ) -> Result<PickedFolder, FilePickerError> {
        Err(FilePickerError::UnsupportedOperation(
            "provider cannot copy folders".into(),
        ))
    }

    async fn delete(&self, item: NativeHandleId) -> Result<(), FilePickerError> {
        let res = match self.lookup(item)? {
            Held::File(path) => std::fs::remove_file(path),
            Held::Folder(path) => std::fs::remove_dir_all(path),
        };
        res.map_err(|e| FilePickerError::NotFound(e.to_string()))
    }
}

/// `name` when it is one path component.
fn checked(name: &str) -> Result<&str, FilePickerError> {
    if name.is_empty() || name.contains('/') {
        return Err(FilePickerError::InvalidName(name.to_owned()));
    }
    Ok(name)
}

impl TempFileBackend {
    /// Move the entry behind `item` to `to` and point the handle there.
    fn relocate(
        &self,
        item: NativeHandleId,
        held: &Held,
        to: PathBuf,
    ) -> Result<(), FilePickerError> {
        let (Held::File(from) | Held::Folder(from)) = held;
        std::fs::rename(from, &to).map_err(|e| FilePickerError::Io(e.to_string()))?;
        let moved = match held {
            Held::File(_) => Held::File(to),
            Held::Folder(_) => Held::Folder(to),
        };
        self.files
            .lock()
            .expect("files map")
            .insert(item.get(), moved);
        Ok(())
    }
}

#[cfg(unix)]
fn raw_from_file(f: std::fs::File) -> i64 {
    use std::os::fd::IntoRawFd;
    i64::from(f.into_raw_fd())
}

#[cfg(windows)]
fn raw_from_file(f: std::fs::File) -> i64 {
    use std::os::windows::io::IntoRawHandle;
    f.into_raw_handle() as isize as i64
}

#[cfg(not(any(unix, windows)))]
fn raw_from_file(_f: std::fs::File) -> i64 {
    panic!("target does not support fd bridging");
}

fn tmp(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "istmo-file-picker-test-{}-{}-{}.tmp",
        std::process::id(),
        name,
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default(),
    ))
}

fn build_runtime(backend: TempFileBackend) -> (Arc<Runtime>, FilePickerClient) {
    let init = Runtime::mock()
        .expects::<FilePickerClient>()
        .host(FilePickerHost::new(backend))
        .finish();
    let client = FilePickerClient::from_runtime(&init.runtime).expect("client declared");
    (init.runtime, client)
}

#[test]
fn pick_and_read_round_trip() {
    let path = tmp("read");
    let (_rt, picker) = build_runtime(TempFileBackend::new(
        path.clone(),
        b"hello from mock backend",
    ));

    let picked = pollster::block_on(picker.pick_file_owned(PickConfig::default()))
        .expect("pick_file")
        .expect("user did not cancel");
    assert_eq!(picked.mime_type.as_deref(), Some("text/plain"));
    assert_eq!(picked.size, Some(b"hello from mock backend".len() as u64));

    let picked = Arc::new(picked);
    let mut reader = pollster::block_on(picked.open_reader(&picker)).expect("reader");
    let mut buf = String::new();
    reader.read_to_string(&mut buf).expect("read");
    assert_eq!(buf, "hello from mock backend");

    let _ = std::fs::remove_file(&path);
}

#[test]
fn save_and_write_round_trip() {
    let path = tmp("write");
    let (_rt, picker) = build_runtime(TempFileBackend::new(path.clone(), b""));

    let saved = pollster::block_on(picker.save_file_owned(SaveConfig::default()))
        .expect("save_file")
        .expect("user did not cancel");
    let saved = Arc::new(saved);
    let mut writer = pollster::block_on(saved.open_writer(&picker)).expect("writer");
    writer.write_all(b"payload from writer").expect("write");
    writer.flush().expect("flush");
    drop(writer);

    let on_disk = std::fs::read_to_string(&path).expect("readback");
    assert_eq!(on_disk, "payload from writer");

    let _ = std::fs::remove_file(&path);
}

#[test]
fn path_lookup_returns_stored_path() {
    let path = tmp("path");
    let (_rt, picker) = build_runtime(TempFileBackend::new(path.clone(), b"content"));

    let picked = pollster::block_on(picker.pick_file_owned(PickConfig::default()))
        .expect("pick_file")
        .expect("user did not cancel");
    let via_client = pollster::block_on(picker.path(picked.handle.id()))
        .expect("path returns Ok")
        .expect("wire ok");
    assert_eq!(via_client, path.to_string_lossy());

    drop(picked);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn seek_from_start_after_read() {
    let path = tmp("seek");
    let (_rt, picker) = build_runtime(TempFileBackend::new(path.clone(), b"first-second-third"));

    let picked = Arc::new(
        pollster::block_on(picker.pick_file_owned(PickConfig::default()))
            .expect("pick_file")
            .expect("user did not cancel"),
    );
    let mut reader = pollster::block_on(picked.open_reader(&picker)).expect("reader");

    let mut prefix = [0_u8; 5];
    reader.read_exact(&mut prefix).expect("read prefix");
    assert_eq!(&prefix, b"first");

    use std::io::Seek;
    reader.seek(std::io::SeekFrom::Start(0)).expect("rewind");
    let mut whole = String::new();
    reader.read_to_string(&mut whole).expect("read all");
    assert_eq!(whole, "first-second-third");

    let _ = std::fs::remove_file(&path);
}

#[test]
fn release_hook_fires_on_native_handle_drop() {
    use std::sync::atomic::{AtomicU64, Ordering};

    let path = tmp("release");
    let (rt, picker) = build_runtime(TempFileBackend::new(path.clone(), b"released"));

    let released = Arc::new(AtomicU64::new(0));
    let released_hook = Arc::clone(&released);
    rt.install_native_handle_release_hook(Arc::new(move |id| {
        released_hook.store(id.get(), Ordering::Relaxed);
    }));

    let picked = pollster::block_on(picker.pick_file_owned(PickConfig::default()))
        .expect("pick_file")
        .expect("user did not cancel");
    let handle_id = picked.handle.id().get();
    assert_eq!(released.load(Ordering::Relaxed), 0);

    drop(picked);
    assert_eq!(released.load(Ordering::Relaxed), handle_id);

    let _ = std::fs::remove_file(&path);
}

#[test]
fn writer_type_is_debug_and_readers_expose_asfd() {
    // Compile-time smoke tests over the trait objects the docs advertise.
    fn assert_read_seek<R: Read + std::io::Seek>() {}
    fn assert_write_seek<W: Write + std::io::Seek>() {}

    assert_read_seek::<PickedFileReader>();
    assert_write_seek::<PickedFileWriter>();

    #[cfg(unix)]
    fn assert_asfd<T: std::os::fd::AsFd>() {}
    #[cfg(unix)]
    {
        assert_asfd::<PickedFileReader>();
        assert_asfd::<PickedFileWriter>();
    }

    #[cfg(windows)]
    fn assert_as_handle<T: std::os::windows::io::AsHandle>() {}
    #[cfg(windows)]
    {
        assert_as_handle::<PickedFileReader>();
        assert_as_handle::<PickedFileWriter>();
    }
}

fn temp_folder(name: &str) -> PathBuf {
    let dir = tmp(name);
    std::fs::create_dir_all(dir.join("sub")).expect("mkdir sub");
    std::fs::write(dir.join("b.txt"), b"second").expect("write b");
    std::fs::write(dir.join("a.txt"), b"first").expect("write a");
    std::fs::write(dir.join("sub").join("inner.txt"), b"inner").expect("write inner");
    dir
}

#[test]
fn pick_folder_lists_and_reads_children() {
    let dir = temp_folder("folder");
    let (_rt, picker) = build_runtime(TempFileBackend::with_folder(
        tmp("unused"),
        b"",
        dir.clone(),
    ));

    let folder = pollster::block_on(picker.pick_folder_owned(FolderPickConfig::default()))
        .expect("pick_folder")
        .expect("user did not cancel");
    assert_eq!(folder.display_name, name_of(&dir));

    let files = pollster::block_on(folder.list_files(&picker)).expect("list_files");
    let names: Vec<_> = files.iter().map(|f| f.display_name.as_str()).collect();
    assert_eq!(names, ["a.txt", "b.txt"]);

    // A listed file reads like a picked one, even after the folder drops.
    drop(folder);
    let first = Arc::new(files.into_iter().next().expect("a.txt"));
    let mut text = String::new();
    pollster::block_on(first.open_reader(&picker))
        .expect("reader")
        .read_to_string(&mut text)
        .expect("read");
    assert_eq!(text, "first");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sub_folders_list_their_own_children() {
    let dir = temp_folder("subfolder");
    let (_rt, picker) = build_runtime(TempFileBackend::with_folder(
        tmp("unused"),
        b"",
        dir.clone(),
    ));

    let folders = pollster::block_on(picker.pick_folders_owned(FolderPickConfig {
        allow_multiple: true,
        ..FolderPickConfig::default()
    }))
    .expect("pick_folders");
    let [folder] = folders.as_slice() else {
        panic!("one folder, got {}", folders.len());
    };
    let subs = pollster::block_on(folder.list_folders(&picker)).expect("list_folders");
    let [sub] = subs.as_slice() else {
        panic!("one sub-folder, got {}", subs.len());
    };
    assert_eq!(sub.display_name, "sub");
    let inner = pollster::block_on(sub.list_files(&picker)).expect("inner files");
    assert_eq!(inner.len(), 1);
    assert_eq!(inner[0].display_name, "inner.txt");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn folder_handles_are_not_files() {
    let dir = temp_folder("kinds");
    let (_rt, picker) = build_runtime(TempFileBackend::with_folder(
        tmp("unused"),
        b"",
        dir.clone(),
    ));

    let folder = pollster::block_on(picker.pick_folder_owned(FolderPickConfig::default()))
        .expect("pick_folder")
        .expect("user did not cancel");
    assert!(matches!(
        pollster::block_on(picker.open_read(folder.handle.id())),
        Err(istmo_core::IstmoError::PluginError { .. })
    ));
    let file = pollster::block_on(folder.list_files(&picker))
        .expect("list")
        .into_iter()
        .next()
        .expect("a file");
    assert!(matches!(
        pollster::block_on(picker.list_files(file.handle.id())),
        Err(istmo_core::IstmoError::PluginError { .. })
    ));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bookmark_restores_the_folder() {
    let dir = temp_folder("bookmark");
    let (_rt, picker) = build_runtime(TempFileBackend::with_folder(
        tmp("unused"),
        b"",
        dir.clone(),
    ));

    let folder = pollster::block_on(picker.pick_folder_owned(FolderPickConfig::default()))
        .expect("pick_folder")
        .expect("user did not cancel");
    let bookmark = pollster::block_on(folder.bookmark(&picker)).expect("bookmark");
    drop(folder);

    let restored = pollster::block_on(bookmark.restore(&picker)).expect("restore");
    assert_eq!(restored.display_name, name_of(&dir));
    assert_eq!(
        pollster::block_on(picker.path(restored.handle.id())).expect("path"),
        Some(dir.to_string_lossy().into_owned())
    );
    pollster::block_on(picker.forget_folder(bookmark.clone())).expect("forget");

    std::fs::remove_dir_all(&dir).expect("cleanup");
    assert!(matches!(
        pollster::block_on(bookmark.restore(&picker)),
        Err(FilePickerError::NotFound(_))
    ));
}

#[test]
fn folder_changes_round_trip() {
    let dir = temp_folder("changes");
    let (_rt, picker) = build_runtime(TempFileBackend::with_folder(
        tmp("unused"),
        b"",
        dir.clone(),
    ));
    let folder = pollster::block_on(picker.pick_folder_owned(FolderPickConfig::default()))
        .expect("pick_folder")
        .expect("user did not cancel");
    assert_eq!(
        pollster::block_on(folder.path(&picker)).expect("path"),
        Some(dir.clone())
    );

    // A created file takes the same reader / writer path as a picked one.
    let created = Arc::new(
        pollster::block_on(folder.create_file(&picker, "new.txt", Some("text/plain")))
            .expect("create_file"),
    );
    assert_eq!(created.display_name, "new.txt");
    let mut writer = pollster::block_on(created.open_writer(&picker)).expect("writer");
    writer.write_all(b"created").expect("write");
    drop(writer);
    assert_eq!(
        std::fs::read(dir.join("new.txt")).expect("read"),
        b"created"
    );

    let sub = pollster::block_on(folder.create_folder(&picker, "made")).expect("create_folder");
    assert!(dir.join("made").is_dir());

    let copy = pollster::block_on(created.copy_to(&picker, &sub)).expect("copy");
    assert_eq!(
        std::fs::read(dir.join("made/new.txt")).expect("copy"),
        b"created"
    );

    // The handle follows a rename and a move.
    let renamed = pollster::block_on(created.rename(&picker, "renamed.txt")).expect("rename");
    assert_eq!(renamed, "renamed.txt");
    pollster::block_on(copy.delete(&picker)).expect("delete copy");
    pollster::block_on(created.move_to(&picker, &sub)).expect("move");
    assert_eq!(
        pollster::block_on(created.path(&picker)).expect("path"),
        Some(dir.join("made/renamed.txt"))
    );
    let mut text = String::new();
    pollster::block_on(created.open_reader(&picker))
        .expect("reader after move")
        .read_to_string(&mut text)
        .expect("read");
    assert_eq!(text, "created");

    // Typed errors come back through the convenience methods.
    assert!(matches!(
        pollster::block_on(folder.create_file(&picker, "a/b", None)),
        Err(FilePickerError::InvalidName(name)) if name == "a/b"
    ));
    assert!(matches!(
        pollster::block_on(sub.copy_to(&picker, &folder)),
        Err(FilePickerError::UnsupportedOperation(_))
    ));

    pollster::block_on(sub.delete(&picker)).expect("delete folder");
    assert!(!dir.join("made").exists());
    std::fs::remove_dir_all(&dir).expect("cleanup");
}
