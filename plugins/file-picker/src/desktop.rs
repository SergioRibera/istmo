//! Reference desktop backend for the file-picker plugin.
//!
//! Wraps [`rfd`](https://crates.io/crates/rfd), which on Windows uses
//! `IFileOpenDialog` / `IFileSaveDialog`, on macOS uses `NSOpenPanel` /
//! `NSSavePanel`, and on Linux uses the XDG Desktop Portal
//! (`org.freedesktop.portal.FileChooser`) via `ashpd` + `zbus` — rfd
//! drives the portal's async D-Bus IO with an internal pollster
//! executor, so no external async runtime is required.
//!
//! # Blocking
//!
//! The `FilePicker` methods here are `async fn` for wire compatibility
//! but the body blocks the calling thread until the native modal loop
//! (Windows/macOS) or the portal round-trip (Linux) completes. Do not
//! call from a Tokio worker without `spawn_blocking`.
//!
//! # Handle registry
//!
//! Picked paths are stored in an in-process `HashMap<u64, PathBuf>`
//! keyed by ids from [`Runtime::alloc_native_handle_id`], so they never
//! collide with ids other hosts hand out. The map entry goes away when
//! the client drops the handle (see
//! [`DesktopFilePicker::install_release_hook`]);
//! [`DesktopFilePicker::purge`] clears it wholesale. File descriptors
//! handed out via [`crate::FilePicker::open_read`] /
//! [`crate::FilePicker::open_write`] are owned by the caller through
//! their [`std::fs::File`] wrappers and are unaffected.
//!
//! # Platform limits
//!
//! - **Filters**: `rfd` filters by extension only.
//!   [`FileFilter::extensions`] are used as given and
//!   [`FileFilter::mime_types`] (plus [`SaveConfig::mime_type`] for save
//!   dialogs) are translated through a built-in table of common types,
//!   `type/*` wildcards included. [`FileFilter::uti_types`] are ignored.
//!   A MIME type the table does not know adds nothing; when nothing at
//!   all is left, or a `*/*` is present, the dialog offers every file.
//! - **Multi-select**: [`FilePicker::pick_files`] honours
//!   [`PickConfig::allow_multiple`]; without it the dialog is
//!   single-select and returns at most one file.
//! - **Overwrite confirmation**: every save dialog `rfd` drives
//!   (`IFileSaveDialog`, `NSSavePanel`, the XDG portal and its zenity
//!   fallback) confirms overwrites itself, so
//!   [`SaveConfig::overwrite_prompt`] `= false` cannot turn the prompt
//!   off.
//! - **MIME of picked files**: [`PickedFile::mime_type`] is guessed from
//!   the extension through the same table.
//! - **Folders**: `rfd` drives `IFileOpenDialog` with `FOS_PICKFOLDERS`
//!   (plus `FOS_ALLOWMULTISELECT` for several), `NSOpenPanel` choosing
//!   directories only, and the portal `OpenFile` with `directory: true`
//!   (zenity when no portal answers). Listings follow symlinks and skip
//!   entries that cannot be stat'ed (dangling links, races with
//!   deletion). A [`FolderBookmark`] is the folder's path: it reopens
//!   the folder as long as the path exists and the process may read it,
//!   which a sandboxed macOS app is only allowed for paths it holds a
//!   security-scoped bookmark for (not provided here).
//! - **Changing folders**: the create / rename / move / copy / delete
//!   methods are plain `std::fs` (see `folder_ops`); a desktop-only app
//!   can equally take [`FilePicker::path`] and use `std::fs` itself. A
//!   taken name becomes `name (1).ext` instead of being replaced. A move
//!   across filesystems copies and then deletes the source.
//!
//! # Windows COM
//!
//! `rfd` initialises COM as STA on the calling thread for the duration
//! of each dialog. The dialogs run on the runtime's blocking workers
//! (`#[istmo::blocking]`), which istmo never joins to the MTA (`WinRT`
//! users take the implicit MTA through `CoIncrementMTAUsage`), so that
//! initialisation succeeds.

mod folder_ops;
mod mime;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use istmo_core::sync::lock;
use istmo_core::{NativeHandleId, Runtime};

use crate::{
    FileFilter, FilePicker, FilePickerError, FolderBookmark, FolderPickConfig, PickConfig,
    PickedFile, PickedFolder, RawFileHandle, SaveConfig,
};

use folder_ops::{Folder, Transfer};

/// Reference `FilePicker` backend for desktop targets.
///
/// Backed by an `Arc<Inner>` so a single backend can be cloned into the
/// macro-emitted `FilePickerHost` and simultaneously held by the caller
/// for release-hook installation:
///
/// ```ignore
/// let backend = DesktopFilePicker::new();
/// let init = Runtime::mock()
///     .expects::<FilePickerClient>()
///     .host(FilePickerHost::new(backend.clone()))
///     .finish();
/// backend.install_release_hook(&init.runtime);
/// ```
///
/// The release hook clears the internal `NativeHandleId -> PathBuf` map
/// when the Rust client drops a [`PickedFile`]'s
/// [`NativeHandle`](istmo_core::NativeHandle). File descriptors already
/// handed out through [`FilePicker::open_read`] / [`FilePicker::open_write`]
/// are unaffected — the caller owns them through their `std::fs::File`
/// wrappers.
#[derive(Debug, Default, Clone)]
pub struct DesktopFilePicker {
    inner: Arc<DesktopFilePickerInner>,
}

#[derive(Debug, Default)]
struct DesktopFilePickerInner {
    files: Mutex<HashMap<u64, Held>>,
    /// Runtime the ids come from; set by `install_release_hook`.
    runtime: OnceLock<Weak<Runtime>>,
}

/// What a handle id stands for.
#[derive(Debug, Clone)]
enum Held {
    File(PathBuf),
    Folder(PathBuf),
}

impl Held {
    const fn path(&self) -> &PathBuf {
        match self {
            Self::File(path) | Self::Folder(path) => path,
        }
    }

    /// The same kind of entry at `path`.
    const fn moved_to(&self, path: PathBuf) -> Self {
        match self {
            Self::File(_) => Self::File(path),
            Self::Folder(_) => Self::Folder(path),
        }
    }
}

impl DesktopFilePicker {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Attach the picker to `runtime`: handle ids are allocated from it,
    /// and a hook removes the cached path when the client drops the
    /// corresponding [`NativeHandle`](istmo_core::NativeHandle).
    ///
    /// Must be called before the first pick — until then picks fail
    /// with [`FilePickerError::Backend`]. Installing again registers a
    /// second hook that no-ops on already-gone entries; the first
    /// runtime stays the id source.
    pub fn install_release_hook(&self, runtime: &Arc<Runtime>) {
        let _ = self.inner.runtime.set(Arc::downgrade(runtime));
        let weak = Arc::downgrade(&self.inner);
        runtime.install_native_handle_release_hook(Arc::new(move |id| {
            // Hooks see every release in the runtime; only Rust-allocated
            // ids can be ours.
            if !id.is_rust_allocated() {
                return;
            }
            if let Some(inner) = weak.upgrade() {
                lock(&inner.files).remove(&id.get());
            }
        }));
    }

    /// Drop the entire in-process URI/path map. Manual escape hatch
    /// when the release hook is not wired up.
    pub fn purge(&self) {
        lock(&self.inner.files).clear();
    }

    fn alloc(&self, held: Held) -> Result<NativeHandleId, FilePickerError> {
        let runtime = self
            .inner
            .runtime
            .get()
            .and_then(Weak::upgrade)
            .ok_or_else(|| {
                FilePickerError::Backend(
                    "DesktopFilePicker is not attached to a runtime; call install_release_hook"
                        .into(),
                )
            })?;
        let id = runtime.alloc_native_handle_id();
        lock(&self.inner.files).insert(id.get(), held);
        Ok(id)
    }

    fn register_file(&self, path: &Path) -> Result<PickedFile, FilePickerError> {
        let handle = self.alloc(Held::File(path.to_path_buf()))?;
        Ok(picked_from_path(path, handle))
    }

    fn register_folder(&self, path: PathBuf) -> Result<PickedFolder, FilePickerError> {
        let display_name = display_name(&path);
        let handle = self.alloc(Held::Folder(path))?;
        Ok(PickedFolder {
            display_name,
            handle,
        })
    }

    fn lookup(&self, id: NativeHandleId) -> Result<Held, FilePickerError> {
        lock(&self.inner.files)
            .get(&id.get())
            .cloned()
            .ok_or_else(|| FilePickerError::NotFound(format!("handle {}", id.get())))
    }

    /// Point a live handle at the place its entry moved to; a handle
    /// released meanwhile stays released.
    fn rebind(&self, id: NativeHandleId, path: PathBuf) {
        if let Some(held) = lock(&self.inner.files).get_mut(&id.get()) {
            *held = held.moved_to(path);
        }
    }

    fn lookup_file(&self, id: NativeHandleId) -> Result<PathBuf, FilePickerError> {
        match self.lookup(id)? {
            Held::File(path) => Ok(path),
            Held::Folder(_) => Err(FilePickerError::UnsupportedOperation(format!(
                "handle {} is a folder, not a file",
                id.get()
            ))),
        }
    }

    fn lookup_folder(&self, id: NativeHandleId) -> Result<PathBuf, FilePickerError> {
        match self.lookup(id)? {
            Held::Folder(path) => Ok(path),
            Held::File(_) => Err(FilePickerError::UnsupportedOperation(format!(
                "handle {} is a file, not a folder",
                id.get()
            ))),
        }
    }
}

fn display_name(path: &Path) -> String {
    path.file_name().map_or_else(
        // A root (`/`, `C:\`) has no file name; show the path itself.
        || path.to_string_lossy().into_owned(),
        |n| n.to_string_lossy().into_owned(),
    )
}

fn picked_from_path(path: &Path, handle: NativeHandleId) -> PickedFile {
    let display_name = display_name(path);
    let size = std::fs::metadata(path).ok().map(|m| m.len());
    let mime_type = path
        .extension()
        .and_then(|ext| ext.to_str())
        .and_then(mime::for_extension)
        .map(str::to_owned);
    PickedFile {
        display_name,
        mime_type,
        size,
        handle,
    }
}

fn map_io<T>(res: std::io::Result<T>, ctx: &str) -> Result<T, FilePickerError> {
    res.map_err(|e| FilePickerError::Io(format!("{ctx}: {e}")))
}

fn raw_from_file(f: std::fs::File) -> i64 {
    #[cfg(unix)]
    {
        use std::os::fd::IntoRawFd;
        i64::from(f.into_raw_fd())
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::IntoRawHandle;
        f.into_raw_handle() as isize as i64
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = f;
        panic!("target does not support fd bridging")
    }
}

// ------------------------------------------------------------------ Sync rfd (all desktop targets)

/// Extensions a dialog offers for `filter` plus `extra_mime`, or `None`
/// for "any file". See the module docs for how MIME types map.
fn filter_extensions(filter: &FileFilter, extra_mime: Option<&str>) -> Option<Vec<String>> {
    let mut exts: Vec<String> = Vec::new();
    let mut push = |ext: &str| {
        let ext = ext.trim_start_matches('.');
        if !ext.is_empty() && !exts.iter().any(|e| e.eq_ignore_ascii_case(ext)) {
            exts.push(ext.to_owned());
        }
    };
    filter.extensions.iter().for_each(|ext| push(ext));
    for mime in filter
        .mime_types
        .iter()
        .map(String::as_str)
        .chain(extra_mime)
    {
        match mime::MimeExtensions::of(mime) {
            mime::MimeExtensions::Any => return None,
            known @ mime::MimeExtensions::Known(_) => known.extensions().for_each(&mut push),
        }
    }
    (!exts.is_empty()).then_some(exts)
}

fn apply_filter(d: rfd::FileDialog, extensions: Option<&[String]>) -> rfd::FileDialog {
    match extensions {
        Some(exts) => d.add_filter("Supported files", exts),
        None => d,
    }
}

/// `name` with the canonical extension of `mime` appended when it has
/// no extension yet.
fn name_with_extension(name: &str, mime: Option<&str>) -> String {
    if Path::new(name).extension().is_some() {
        return name.to_owned();
    }
    mime.and_then(|mime| mime::MimeExtensions::of(mime).extensions().next())
        .map_or_else(|| name.to_owned(), |ext| format!("{name}.{ext}"))
}

fn build_pick_dialog(config: &PickConfig) -> rfd::FileDialog {
    let mut d = rfd::FileDialog::new();
    if let Some(t) = &config.dialog_title {
        d = d.set_title(t);
    }
    if let Some(dir) = &config.start_directory_hint {
        d = d.set_directory(dir);
    }
    apply_filter(d, filter_extensions(&config.filter, None).as_deref())
}

fn build_save_dialog(config: &SaveConfig) -> rfd::FileDialog {
    let mut d = rfd::FileDialog::new();
    if let Some(t) = &config.dialog_title {
        d = d.set_title(t);
    }
    if let Some(dir) = &config.start_directory_hint {
        d = d.set_directory(dir);
    }
    let mime = config.mime_type.as_deref();
    if let Some(name) = &config.suggested_name {
        d = d.set_file_name(name_with_extension(name, mime));
    }
    apply_filter(d, filter_extensions(&config.filter, mime).as_deref())
}

fn run_pick_single(config: &PickConfig) -> Option<PathBuf> {
    build_pick_dialog(config).pick_file()
}

fn run_pick_multi(config: &PickConfig) -> Vec<PathBuf> {
    if config.allow_multiple {
        build_pick_dialog(config).pick_files().unwrap_or_default()
    } else {
        run_pick_single(config).into_iter().collect()
    }
}

fn run_save(config: &SaveConfig) -> Option<PathBuf> {
    build_save_dialog(config).save_file()
}

fn build_folder_dialog(config: &FolderPickConfig) -> rfd::FileDialog {
    let mut d = rfd::FileDialog::new();
    if let Some(t) = &config.dialog_title {
        d = d.set_title(t);
    }
    if let Some(dir) = &config.start_directory_hint {
        d = d.set_directory(dir);
    }
    d
}

fn run_pick_folders(config: &FolderPickConfig) -> Vec<PathBuf> {
    let dialog = build_folder_dialog(config);
    if config.allow_multiple {
        dialog.pick_folders().unwrap_or_default()
    } else {
        dialog.pick_folder().into_iter().collect()
    }
}

// ------------------------------------------------------------------ folder contents

/// Kind of a directory entry, after following symlinks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EntryKind {
    File,
    Folder,
}

/// Paths of the `kind` entries directly inside `dir`, sorted by name.
fn list_dir(dir: &Path, kind: EntryKind) -> Result<Vec<PathBuf>, FilePickerError> {
    let entries = std::fs::read_dir(dir)
        .map_err(|e| io_error(&e, format_args!("read_dir {}", dir.display())))?;
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| io_error(&e, format_args!("read_dir {}", dir.display())))?;
        let path = entry.path();
        // `fs::metadata` follows symlinks; one that cannot be stat'ed
        // (dangling, or deleted since the listing) is neither kind.
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        let entry_kind = if meta.is_dir() {
            EntryKind::Folder
        } else {
            EntryKind::File
        };
        if entry_kind == kind {
            out.push(path);
        }
    }
    out.sort_unstable_by(|a, b| a.file_name().cmp(&b.file_name()));
    Ok(out)
}

fn io_error(e: &std::io::Error, ctx: std::fmt::Arguments<'_>) -> FilePickerError {
    match e.kind() {
        std::io::ErrorKind::NotFound => FilePickerError::NotFound(format!("{ctx}: {e}")),
        std::io::ErrorKind::PermissionDenied => {
            FilePickerError::PermissionDenied(format!("{ctx}: {e}"))
        }
        _ => FilePickerError::Io(format!("{ctx}: {e}")),
    }
}

// ------------------------------------------------------------------ bookmarks

/// A desktop [`FolderBookmark`]: a version byte, then the path in the
/// platform's native encoding (unix bytes, Windows UTF-16LE), so paths
/// that are not UTF-8 survive.
#[derive(Debug, PartialEq, Eq)]
struct PathBookmark(PathBuf);

impl PathBookmark {
    const VERSION: u8 = 1;
}

impl From<PathBookmark> for FolderBookmark {
    fn from(PathBookmark(path): PathBookmark) -> Self {
        let mut bytes = vec![PathBookmark::VERSION];
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            bytes.extend_from_slice(path.as_os_str().as_bytes());
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            bytes.extend(path.as_os_str().encode_wide().flat_map(u16::to_le_bytes));
        }
        Self { bytes }
    }
}

impl TryFrom<&FolderBookmark> for PathBookmark {
    type Error = FilePickerError;

    fn try_from(bookmark: &FolderBookmark) -> Result<Self, Self::Error> {
        let invalid = || FilePickerError::NotFound("not a desktop folder bookmark".into());
        let (&version, encoded) = bookmark.bytes.split_first().ok_or_else(invalid)?;
        if version != Self::VERSION || encoded.is_empty() {
            return Err(invalid());
        }
        #[cfg(unix)]
        let path = {
            use std::os::unix::ffi::OsStrExt;
            PathBuf::from(std::ffi::OsStr::from_bytes(encoded))
        };
        #[cfg(windows)]
        let path = {
            use std::os::windows::ffi::OsStringExt;
            let (units, rest) = encoded.as_chunks::<2>();
            if !rest.is_empty() {
                return Err(invalid());
            }
            let wide: Vec<u16> = units.iter().copied().map(u16::from_le_bytes).collect();
            PathBuf::from(std::ffi::OsString::from_wide(&wide))
        };
        Ok(Self(path))
    }
}

// ------------------------------------------------------------------ FilePicker impl

impl FilePicker for DesktopFilePicker {
    async fn pick_file(&self, config: PickConfig) -> Result<Option<PickedFile>, FilePickerError> {
        run_pick_single(&config)
            .map(|path| self.register_file(&path))
            .transpose()
    }

    async fn pick_files(&self, config: PickConfig) -> Result<Vec<PickedFile>, FilePickerError> {
        run_pick_multi(&config)
            .into_iter()
            .map(|path| self.register_file(&path))
            .collect()
    }

    async fn save_file(&self, config: SaveConfig) -> Result<Option<PickedFile>, FilePickerError> {
        let Some(path) = run_save(&config) else {
            return Ok(None);
        };
        // Create the file up front so downstream open_write always
        // succeeds against a real inode.
        map_io(
            std::fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(&path)
                .map(|_| ()),
            "create save target",
        )?;
        self.register_file(&path).map(Some)
    }

    async fn open_read(&self, file: NativeHandleId) -> Result<RawFileHandle, FilePickerError> {
        let path = self.lookup_file(file)?;
        let f = map_io(std::fs::File::open(&path), "open_read")?;
        Ok(RawFileHandle {
            raw: raw_from_file(f),
        })
    }

    async fn open_write(&self, file: NativeHandleId) -> Result<RawFileHandle, FilePickerError> {
        let path = self.lookup_file(file)?;
        let f = map_io(
            std::fs::OpenOptions::new()
                .write(true)
                .truncate(true)
                .open(&path),
            "open_write",
        )?;
        Ok(RawFileHandle {
            raw: raw_from_file(f),
        })
    }

    async fn path(&self, file: NativeHandleId) -> Result<Option<String>, FilePickerError> {
        let held = self.lookup(file)?;
        Ok(Some(held.path().to_string_lossy().into_owned()))
    }

    async fn pick_folder(
        &self,
        config: FolderPickConfig,
    ) -> Result<Option<PickedFolder>, FilePickerError> {
        build_folder_dialog(&config)
            .pick_folder()
            .map(|path| self.register_folder(path))
            .transpose()
    }

    async fn pick_folders(
        &self,
        config: FolderPickConfig,
    ) -> Result<Vec<PickedFolder>, FilePickerError> {
        run_pick_folders(&config)
            .into_iter()
            .map(|path| self.register_folder(path))
            .collect()
    }

    async fn list_files(&self, folder: NativeHandleId) -> Result<Vec<PickedFile>, FilePickerError> {
        let dir = self.lookup_folder(folder)?;
        list_dir(&dir, EntryKind::File)?
            .into_iter()
            .map(|path| self.register_file(&path))
            .collect()
    }

    async fn list_folders(
        &self,
        folder: NativeHandleId,
    ) -> Result<Vec<PickedFolder>, FilePickerError> {
        let dir = self.lookup_folder(folder)?;
        list_dir(&dir, EntryKind::Folder)?
            .into_iter()
            .map(|path| self.register_folder(path))
            .collect()
    }

    async fn bookmark_folder(
        &self,
        folder: NativeHandleId,
    ) -> Result<FolderBookmark, FilePickerError> {
        let dir = self.lookup_folder(folder)?;
        Ok(PathBookmark(dir).into())
    }

    async fn restore_folder(
        &self,
        bookmark: FolderBookmark,
    ) -> Result<PickedFolder, FilePickerError> {
        let PathBookmark(dir) = PathBookmark::try_from(&bookmark)?;
        let meta = std::fs::metadata(&dir)
            .map_err(|e| io_error(&e, format_args!("restore {}", dir.display())))?;
        if !meta.is_dir() {
            return Err(FilePickerError::NotFound(format!(
                "{} is no longer a folder",
                dir.display()
            )));
        }
        self.register_folder(dir)
    }

    async fn forget_folder(&self, _bookmark: FolderBookmark) -> Result<(), FilePickerError> {
        // A path holds no system resource.
        Ok(())
    }

    async fn create_file(
        &self,
        folder: NativeHandleId,
        name: String,
        _mime_type: Option<String>,
    ) -> Result<PickedFile, FilePickerError> {
        let dir = self.lookup_folder(folder)?;
        let path = Folder(&dir).create_file(&name)?;
        self.register_file(&path)
    }

    async fn create_folder(
        &self,
        parent: NativeHandleId,
        name: String,
    ) -> Result<PickedFolder, FilePickerError> {
        let dir = self.lookup_folder(parent)?;
        let path = Folder(&dir).create_folder(&name)?;
        self.register_folder(path)
    }

    async fn rename(&self, item: NativeHandleId, name: String) -> Result<String, FilePickerError> {
        let held = self.lookup(item)?;
        let path = folder_ops::rename(held.path(), &name)?;
        let display = display_name(&path);
        self.rebind(item, path);
        Ok(display)
    }

    async fn move_to(
        &self,
        item: NativeHandleId,
        folder: NativeHandleId,
    ) -> Result<String, FilePickerError> {
        let held = self.lookup(item)?;
        let dir = self.lookup_folder(folder)?;
        let path = Folder(&dir).receive(held.path(), &display_name(held.path()), Transfer::Move)?;
        let display = display_name(&path);
        self.rebind(item, path);
        Ok(display)
    }

    async fn copy_file(
        &self,
        file: NativeHandleId,
        folder: NativeHandleId,
    ) -> Result<PickedFile, FilePickerError> {
        let source = self.lookup_file(file)?;
        let dir = self.lookup_folder(folder)?;
        let path = Folder(&dir).receive(&source, &display_name(&source), Transfer::Copy)?;
        self.register_file(&path)
    }

    async fn copy_folder(
        &self,
        source: NativeHandleId,
        folder: NativeHandleId,
    ) -> Result<PickedFolder, FilePickerError> {
        let source = self.lookup_folder(source)?;
        let dir = self.lookup_folder(folder)?;
        let path = Folder(&dir).receive(&source, &display_name(&source), Transfer::Copy)?;
        self.register_folder(path)
    }

    async fn delete(&self, item: NativeHandleId) -> Result<(), FilePickerError> {
        folder_ops::delete(self.lookup(item)?.path())
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{EntryKind, PathBookmark, filter_extensions, list_dir, name_with_extension};
    use crate::{FileFilter, FilePickerError, FolderBookmark};

    fn filter(extensions: &[&str], mime_types: &[&str]) -> FileFilter {
        FileFilter {
            mime_types: mime_types.iter().map(|m| (*m).to_owned()).collect(),
            extensions: extensions.iter().map(|e| (*e).to_owned()).collect(),
            uti_types: vec!["public.image".to_owned()],
        }
    }

    #[test]
    fn empty_filter_offers_any_file() {
        assert_eq!(filter_extensions(&FileFilter::default(), None), None);
        // UTIs alone mean nothing to the desktop dialogs.
        assert_eq!(filter_extensions(&filter(&[], &[]), None), None);
    }

    #[test]
    fn extensions_and_mime_types_merge() {
        let exts = filter_extensions(
            &filter(&[".CSV", "txt"], &["application/pdf", "text/csv"]),
            None,
        );
        assert_eq!(
            exts.as_deref(),
            Some(&["CSV", "txt", "pdf"].map(str::to_owned)[..])
        );
    }

    #[test]
    fn mime_wildcard_expands() {
        let exts = filter_extensions(&filter(&[], &["image/*"]), None).unwrap_or_default();
        assert!(exts.iter().any(|e| e == "png") && exts.iter().any(|e| e == "jpg"));
    }

    #[test]
    fn any_mime_or_only_unknown_mimes_offer_any_file() {
        assert_eq!(filter_extensions(&filter(&["png"], &["*/*"]), None), None);
        assert_eq!(
            filter_extensions(&filter(&[], &["application/x-nope"]), None),
            None
        );
    }

    #[test]
    fn save_mime_type_joins_the_filter() {
        let exts = filter_extensions(&FileFilter::default(), Some("text/csv"));
        assert_eq!(exts.as_deref(), Some(&["csv".to_owned()][..]));
    }

    #[test]
    fn suggested_name_gets_the_mime_extension() {
        assert_eq!(
            name_with_extension("export", Some("text/csv")),
            "export.csv"
        );
        assert_eq!(
            name_with_extension("export.txt", Some("text/csv")),
            "export.txt"
        );
        assert_eq!(name_with_extension("export", None), "export");
        assert_eq!(
            name_with_extension("export", Some("application/x-nope")),
            "export"
        );
    }

    #[test]
    fn bookmark_round_trips_the_path() {
        let path = PathBuf::from("/some/dir with spaces/ñ");
        let bookmark = FolderBookmark::from(PathBookmark(path.clone()));
        assert_eq!(
            PathBookmark::try_from(&bookmark).expect("decodes"),
            PathBookmark(path)
        );
    }

    #[test]
    fn foreign_bookmarks_are_rejected() {
        for bytes in [vec![], vec![PathBookmark::VERSION], vec![0xff, b'/']] {
            assert!(matches!(
                PathBookmark::try_from(&FolderBookmark { bytes }),
                Err(FilePickerError::NotFound(_))
            ));
        }
    }

    #[test]
    fn listing_splits_files_and_folders_sorted() {
        let root = std::env::temp_dir().join(format!(
            "istmo-file-picker-list-{}-{}",
            std::process::id(),
            line!()
        ));
        std::fs::create_dir_all(root.join("b-dir")).expect("mkdir");
        std::fs::create_dir_all(root.join("a-dir")).expect("mkdir");
        std::fs::write(root.join("z.txt"), b"z").expect("write");
        std::fs::write(root.join("c.txt"), b"c").expect("write");

        let names = |kind| {
            list_dir(&root, kind)
                .expect("list")
                .iter()
                .map(|p| p.file_name().expect("name").to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(EntryKind::File), ["c.txt", "z.txt"]);
        assert_eq!(names(EntryKind::Folder), ["a-dir", "b-dir"]);

        assert!(matches!(
            list_dir(&root.join("missing"), EntryKind::File),
            Err(FilePickerError::NotFound(_))
        ));
        std::fs::remove_dir_all(&root).expect("cleanup");
    }
}
