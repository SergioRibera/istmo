//! Cross-platform file-picker plugin for
//! [`istmo`](https://docs.rs/istmo).
//!
//! Rust code sees a single async [`FilePicker`] trait; the native side
//! backs it with the Storage Access Framework on Android,
//! `UIDocumentPickerViewController` on iOS, `NSOpenPanel` / `NSSavePanel`
//! on macOS, `IFileOpenDialog` / `IFileSaveDialog` on Windows, and the
//! XDG Desktop Portal (`org.freedesktop.portal.FileChooser`) on Linux.
//!
//! # Handle-based ownership
//!
//! Native URIs, security-scoped URLs and Win32 paths never cross the
//! wire as strings. Every picked location is returned as a
//! `NativeHandle<FileRef>` (see [`istmo_core::NativeHandle`]) — the
//! native side keeps the underlying resource alive (retaining SAF
//! permissions, holding iOS security scope, etc.) until the handle
//! drops.
//!
//! # File descriptor bridging
//!
//! [`FilePicker::open_read`] and [`FilePicker::open_write`] return a
//! [`RawFileHandle`] carrying a POSIX fd (unix) or `HANDLE` (windows)
//! produced by the native side. The [`PickedFileReader`] and
//! [`PickedFileWriter`] wrappers adopt the raw handle into a
//! [`std::fs::File`] and implement [`std::io::Read`] / [`std::io::Write`]
//! / [`std::io::Seek`] so any consumer of the standard I/O traits works
//! transparently — including consumers that only accept `AsFd` /
//! `AsHandle`.
//!
//! # Folders
//!
//! [`FilePicker::pick_folder`] / [`FilePicker::pick_folders`] return
//! [`PickedFolder`]s whose handles are `NativeHandle<FolderRef>`s. A
//! folder's direct children come back from [`FilePicker::list_files`]
//! (as ordinary [`PickedFile`]s, readable through [`PickedFileReader`])
//! and [`FilePicker::list_folders`]. Native pickers:
//!
//! * Android → `ACTION_OPEN_DOCUMENT_TREE` (one folder per pick), children
//!   through `DocumentsContract`
//! * iOS → `UIDocumentPickerViewController` for `UTType.folder`, the
//!   security scope of the picked folder covers its children
//! * Desktop → `IFileOpenDialog` with `FOS_PICKFOLDERS`, `NSOpenPanel`
//!   choosing directories, the XDG portal `OpenFile` with
//!   `directory: true`
//!
//! [`FilePicker::bookmark_folder`] turns a folder into a
//! [`FolderBookmark`] the app can store and hand to
//! [`FilePicker::restore_folder`] after a restart (Android keeps the
//! tree grant persisted, iOS uses bookmark data);
//! [`FilePicker::forget_folder`] gives that access back.
//!
//! # Changing a folder
//!
//! [`FilePicker::create_file`], [`FilePicker::create_folder`],
//! [`FilePicker::rename`], [`FilePicker::move_to`],
//! [`FilePicker::copy_file`], [`FilePicker::copy_folder`] and
//! [`FilePicker::delete`] exist on every backend, so app code that
//! changes a picked folder is the same everywhere:
//!
//! * Android → `DocumentsContract` (`createDocument`, `renameDocument`,
//!   `moveDocument`, `copyDocument`, `deleteDocument`), after checking
//!   the document's `FLAG_SUPPORTS_*` / `FLAG_DIR_SUPPORTS_CREATE`; a
//!   tree is `content://`, so `std::fs` cannot reach it at all
//! * iOS → `FileManager` inside `NSFileCoordinator` writes, which Apple
//!   requires for documents outside the app container (iCloud Drive and
//!   File Provider locations learn about changes through coordination)
//! * Desktop → plain `std::fs`; an app that only targets desktop can
//!   just as well use [`FilePicker::path`] and `std::fs` itself
//!
//! None of them replaces an existing entry: a taken name becomes a free
//! one (`name (1).ext`), so the returned name is the one to show.
//!
//! # Path availability
//!
//! [`FilePicker::path`] returns `Ok(Some(path))` for files and folders on
//! desktop and on iOS/macOS while security scope is active, and
//! `Ok(None)` on Android (SAF `content://` URIs are not filesystem paths
//! since API 29). On iOS the path is only usable while the handle it
//! came from (or a handle listed from the same folder) is alive: the
//! handle holds the security scope. Callers that need a real path must
//! either fall back to [`PickedFileReader`] + copy-to-cache or accept
//! the missing path.
//!
//! # Deployment
//!
//! File descriptors are only meaningful inside the process that opened
//! them, so this plugin is pinned to `default_deployment = "local"` in
//! `istmo.toml`. Do not override to `remote`.
//!
//! # Auto-registration
//!
//! The generated `IstmoPluginRegistry` registers the mobile backends:
//! Android hands the backend the host `ComponentActivity`
//! (`IstmoGameActivity` is one) to launch the picker contracts, iOS
//! presents from the top view controller. Desktop apps register
//! [`DesktopFilePicker`] themselves.

#![doc(html_root_url = "https://docs.rs/istmo-file-picker")]

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
pub mod desktop;

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
pub use desktop::DesktopFilePicker;

mod fd_bridge;
mod folder;

pub use fd_bridge::{PickedFileReader, PickedFileWriter};

use istmo_core::NativeHandleId;
use istmo_macros::{message, owned, plugin};

/// Wire identifier for the file-picker plugin.
pub const FILE_PICKER_PLUGIN_ID: &str = "istmo.file_picker";

/// Uninhabited marker type for `NativeHandle<FileRef>` (see
/// [`istmo_core::NativeHandle`]).
///
/// Distinct from other handle markers so the type system rejects passing
/// a `NativeHandle<Credential>` where a `NativeHandle<FileRef>` is
/// expected.
#[derive(Debug, Clone, Copy)]
pub struct FileRef(std::convert::Infallible);

/// Uninhabited marker type for `NativeHandle<FolderRef>`: a picked
/// folder, or a sub-folder listed from one.
///
/// Distinct from [`FileRef`] so a folder cannot be passed where a file
/// is expected.
#[derive(Debug, Clone, Copy)]
pub struct FolderRef(std::convert::Infallible);

/// Filter describing what kinds of files the picker should offer.
///
/// Every backend understands a different subset — provide the widest set
/// you can and the native layer will pick whichever it supports:
///
/// * Android SAF → `mime_types`
/// * iOS `UIDocumentPickerViewController` → `uti_types`, plus
///   `mime_types` and `extensions` converted to UTIs
/// * Desktop ([`DesktopFilePicker`] on Windows, macOS and Linux) →
///   `extensions`, plus `mime_types` translated to extensions through a
///   table of common types; `uti_types` are ignored
///
/// An empty [`FileFilter`] means "any file".
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct FileFilter {
    /// MIME types such as `"image/*"` or `"application/pdf"`. Used by
    /// Android SAF and iOS; the desktop backend maps the ones it knows
    /// to extensions.
    pub mime_types: Vec<String>,
    /// Bare extensions without a leading dot, e.g. `"png"`, `"pdf"`.
    /// Used by the desktop backend and iOS.
    pub extensions: Vec<String>,
    /// Apple Uniform Type Identifiers such as `"public.image"`. Used by
    /// iOS.
    pub uti_types: Vec<String>,
}

/// Configuration for [`FilePicker::pick_file`] and
/// [`FilePicker::pick_files`].
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct PickConfig {
    /// Optional title shown in the picker chrome. Ignored by backends
    /// whose native picker does not expose a title (Android SAF).
    pub dialog_title: Option<String>,
    /// File-type filter. Empty = any file.
    pub filter: FileFilter,
    /// Best-effort starting location, either a `file://` URL or an
    /// absolute path. Backends may ignore this if they do not honour a
    /// starting-directory hint (Android SAF ignores it entirely).
    pub start_directory_hint: Option<String>,
    /// Only honoured by [`FilePicker::pick_files`] — allows selecting
    /// more than one file in a single invocation. Every backend
    /// (Android, iOS, desktop) honours it.
    pub allow_multiple: bool,
}

/// Configuration for [`FilePicker::save_file`].
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct SaveConfig {
    pub dialog_title: Option<String>,
    /// Filename pre-filled in the save dialog.
    pub suggested_name: Option<String>,
    /// MIME type of the destination. Android SAF creates the document
    /// with it; the desktop backend adds its extensions to the dialog's
    /// filter and appends the canonical one to an extension-less
    /// [`SaveConfig::suggested_name`].
    pub mime_type: Option<String>,
    /// File-type filter. Empty = any file.
    pub filter: FileFilter,
    pub start_directory_hint: Option<String>,
    /// If `true`, the native dialog is asked to prompt before
    /// overwriting an existing file. Every current backend confirms
    /// overwrites on its own and cannot turn that off, so `false` is a
    /// request no backend can honour today: SAF and the iOS document
    /// picker never overwrite silently, and the desktop dialogs
    /// (`IFileSaveDialog`, `NSSavePanel`, the XDG portal) always ask.
    pub overwrite_prompt: bool,
}

/// Configuration for [`FilePicker::pick_folder`] and
/// [`FilePicker::pick_folders`].
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct FolderPickConfig {
    /// Optional title shown in the picker chrome. Ignored by backends
    /// whose native picker does not expose a title (Android SAF, iOS).
    pub dialog_title: Option<String>,
    /// Best-effort starting location, either a `file://` URL or an
    /// absolute path. Android SAF ignores it.
    pub start_directory_hint: Option<String>,
    /// Only honoured by [`FilePicker::pick_folders`] — allows selecting
    /// more than one folder. Android's `ACTION_OPEN_DOCUMENT_TREE` picks
    /// exactly one folder, so there the `Vec` holds at most one.
    pub allow_multiple: bool,
}

/// A folder picked by the user, or a sub-folder listed from one.
///
/// Like [`PickedFile`], the wire form carries a raw [`NativeHandleId`];
/// the `_owned` client methods return an [`OwnedPickedFolder`] whose
/// handle drops deterministically. Handles of listed children keep the
/// access they need on their own: dropping the folder does not
/// invalidate them.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PickedFolder {
    /// Human-visible folder name as reported by the native backend.
    pub display_name: String,
    /// Opaque handle to the folder. Native side releases it when
    /// `Frame::ReleaseNativeHandle` arrives.
    #[handle(FolderRef)]
    pub handle: NativeHandleId,
}

/// Opaque, storable token for a folder, from
/// [`FilePicker::bookmark_folder`].
///
/// The bytes are backend-specific (Android: the document URI of the
/// folder; iOS: bookmark data; desktop: the path) and only meaningful
/// to the same backend on the same device.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FolderBookmark {
    /// Backend-specific bookmark payload.
    pub bytes: Vec<u8>,
}

/// A file picked (or newly created) by the user.
///
/// The wire form carries only a raw [`NativeHandleId`]; use
/// [`PickedFile::into_owned`] or annotate the client method with
/// `#[owned]` to receive an [`OwnedPickedFile`] whose handle drops
/// deterministically.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PickedFile {
    /// Human-visible filename as reported by the native backend.
    pub display_name: String,
    /// MIME type when the backend can determine one. The desktop
    /// backend guesses it from the extension and leaves it `None` for
    /// extensions it does not know.
    pub mime_type: Option<String>,
    /// File size in bytes when the backend can determine one without a
    /// full read. Streaming backends may leave this `None`.
    pub size: Option<u64>,
    /// Opaque handle to the underlying resource. Native side releases it
    /// when `Frame::ReleaseNativeHandle` arrives.
    #[handle(FileRef)]
    pub handle: NativeHandleId,
}

/// Cross-platform wrapper for a native file descriptor produced by
/// [`FilePicker::open_read`] / [`FilePicker::open_write`].
///
/// On unix, [`raw`] is a POSIX file descriptor. On windows, [`raw`] is a
/// `HANDLE` cast to `i64`. Ownership is transferred — the receiver is
/// responsible for closing it (usually by wrapping it in a
/// [`std::fs::File`] via [`PickedFileReader`] / [`PickedFileWriter`],
/// which close on drop).
///
/// [`raw`]: RawFileHandle::raw
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RawFileHandle {
    /// The raw fd (unix) or `HANDLE`-as-`i64` (windows).
    pub raw: i64,
}

/// Domain-level errors surfaced by every [`FilePicker`] method.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FilePickerError {
    /// User dismissed the picker without selecting anything. Returned
    /// only from methods whose signature is not already `Option<T>` —
    /// pick/save methods surface cancellation as `Ok(None)`.
    UserCancelled,
    /// Native side refused access to the requested resource — usually
    /// because SAF permissions were not persisted, or macOS App Sandbox
    /// blocked a non-user-selected path.
    PermissionDenied(String),
    /// Handle referred to a resource that no longer exists.
    NotFound(String),
    /// Backend does not implement the requested operation on this
    /// platform — for example [`FilePicker::path`] on Android when the
    /// underlying URI has no real filesystem path.
    UnsupportedOperation(String),
    /// A lower-level I/O failure while opening or metadata-fetching.
    Io(String),
    /// Any other backend failure. Message is the raw platform error.
    Backend(String),
    /// A name given to [`FilePicker::create_file`],
    /// [`FilePicker::create_folder`] or [`FilePicker::rename`] is not a
    /// single path component: empty, `.`, `..`, or containing `/` (or
    /// `\` on Windows) or NUL.
    InvalidName(String),
}

impl std::fmt::Display for FilePickerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UserCancelled => f.write_str("file picker cancelled by user"),
            Self::PermissionDenied(msg) => write!(f, "file picker permission denied: {msg}"),
            Self::NotFound(msg) => write!(f, "file not found: {msg}"),
            Self::UnsupportedOperation(msg) => write!(f, "unsupported file operation: {msg}"),
            Self::Io(msg) => write!(f, "file picker I/O error: {msg}"),
            Self::Backend(msg) => write!(f, "file picker backend error: {msg}"),
            Self::InvalidName(name) => write!(f, "invalid file name: {name:?}"),
        }
    }
}

impl std::error::Error for FilePickerError {}

/// The plugin trait.
///
/// Native backends implement this to serve picker requests; Rust code
/// calls it via the macro-generated [`FilePickerClient`].
///
/// The `_owned` variants generated by [`istmo_macros::owned`]
/// (`pick_file_owned`, `pick_files_owned`, `save_file_owned`,
/// `list_files_owned`, `create_file_owned`, `copy_file_owned`) return
/// the ergonomic [`OwnedPickedFile`] whose [`handle`](OwnedPickedFile)
/// drops deterministically; the folder methods (`pick_folder_owned`,
/// `pick_folders_owned`, `list_folders_owned`, `restore_folder_owned`,
/// `create_folder_owned`, `copy_folder_owned`) return
/// [`OwnedPickedFolder`] the same way. Prefer them (or the methods on
/// the owned types) unless you have a specific reason to re-ship the
/// raw [`NativeHandleId`].
#[plugin(name = "istmo.file_picker", crate = "::istmo_core")]
pub trait FilePicker {
    /// Present a single-file picker. `Ok(None)` when the user cancels.
    #[owned]
    // Native dialogs are modal and synchronous (rfd).
    #[istmo_macros::blocking]
    async fn pick_file(&self, config: PickConfig) -> Result<Option<PickedFile>, FilePickerError>;

    /// Present a file picker that returns a list. Empty `Vec` when the
    /// user cancels.
    ///
    /// Multi-select only when [`PickConfig::allow_multiple`] is set;
    /// otherwise the picker is single-select and the `Vec` holds at most
    /// one file.
    #[owned]
    #[istmo_macros::blocking]
    async fn pick_files(&self, config: PickConfig) -> Result<Vec<PickedFile>, FilePickerError>;

    /// Present a save-file picker. `Ok(None)` when the user cancels.
    ///
    /// On Android SAF the returned handle points at an empty file the
    /// backend created via `ACTION_CREATE_DOCUMENT`; write to it via
    /// [`FilePicker::open_write`].
    #[owned]
    #[istmo_macros::blocking]
    async fn save_file(&self, config: SaveConfig) -> Result<Option<PickedFile>, FilePickerError>;

    /// Open the picked resource for reading, returning a native fd /
    /// `HANDLE`. Prefer wrapping the result with [`PickedFileReader`].
    // File-system I/O: a network or FUSE mount can stall it.
    #[istmo_macros::blocking]
    async fn open_read(&self, file: NativeHandleId) -> Result<RawFileHandle, FilePickerError>;

    /// Open the picked resource for writing, returning a native fd /
    /// `HANDLE`. Prefer wrapping the result with [`PickedFileWriter`].
    #[istmo_macros::blocking]
    async fn open_write(&self, file: NativeHandleId) -> Result<RawFileHandle, FilePickerError>;

    /// Real filesystem path when the backend can produce one, otherwise
    /// `Ok(None)`.
    ///
    /// Works for file and folder handles alike.
    ///
    /// * Desktop → always `Some`.
    /// * iOS / sandboxed macOS → `Some` while security scope is active
    ///   (i.e. while the [`NativeHandle`](istmo_core::NativeHandle) is
    ///   alive). Writes there should go through the plugin's folder
    ///   methods, which coordinate them (see the crate docs).
    /// * Android → always `None`; SAF `content://` URIs are not paths.
    async fn path(&self, file: NativeHandleId) -> Result<Option<String>, FilePickerError>;

    /// Present a single-folder picker. `Ok(None)` when the user cancels.
    #[owned]
    #[istmo_macros::blocking]
    async fn pick_folder(
        &self,
        config: FolderPickConfig,
    ) -> Result<Option<PickedFolder>, FilePickerError>;

    /// Present a folder picker that returns a list. Empty `Vec` when the
    /// user cancels.
    ///
    /// Multi-select only when [`FolderPickConfig::allow_multiple`] is set
    /// and the platform allows it (not Android); otherwise the `Vec`
    /// holds at most one folder.
    #[owned]
    #[istmo_macros::blocking]
    async fn pick_folders(
        &self,
        config: FolderPickConfig,
    ) -> Result<Vec<PickedFolder>, FilePickerError>;

    /// The files directly inside `folder`, sorted by name. Each comes
    /// with its own handle, usable with [`FilePicker::open_read`],
    /// [`FilePicker::open_write`] and [`FilePicker::path`].
    #[owned]
    // Directory listing: a network or FUSE mount, or a cloud provider,
    // can stall it.
    #[istmo_macros::blocking]
    async fn list_files(&self, folder: NativeHandleId) -> Result<Vec<PickedFile>, FilePickerError>;

    /// The folders directly inside `folder`, sorted by name.
    #[owned]
    #[istmo_macros::blocking]
    async fn list_folders(
        &self,
        folder: NativeHandleId,
    ) -> Result<Vec<PickedFolder>, FilePickerError>;

    /// A storable token that reopens `folder` after a restart through
    /// [`FilePicker::restore_folder`].
    ///
    /// On Android this keeps the SAF tree grant persisted after every
    /// handle of the folder drops, until [`FilePicker::forget_folder`];
    /// a provider that does not allow persisted grants fails with
    /// [`FilePickerError::PermissionDenied`].
    #[istmo_macros::blocking]
    async fn bookmark_folder(
        &self,
        folder: NativeHandleId,
    ) -> Result<FolderBookmark, FilePickerError>;

    /// Reopen a folder from a [`FolderBookmark`]. Fails with
    /// [`FilePickerError::NotFound`] when the folder is gone and
    /// [`FilePickerError::PermissionDenied`] when its access was revoked.
    #[owned]
    #[istmo_macros::blocking]
    async fn restore_folder(
        &self,
        bookmark: FolderBookmark,
    ) -> Result<PickedFolder, FilePickerError>;

    /// Give back the access a bookmark holds. On Android the persisted
    /// tree grant is released once no handle of that folder (or of
    /// anything listed from it) is alive; elsewhere bookmarks hold no
    /// system resource and this does nothing.
    async fn forget_folder(&self, bookmark: FolderBookmark) -> Result<(), FilePickerError>;

    /// Create an empty file named `name` directly inside `folder` and
    /// return it, ready for [`FilePicker::open_write`].
    ///
    /// Never replaces an existing entry: when `name` is taken the
    /// backend picks a free one (`notes (1).txt`, the way Android
    /// providers do), so the returned [`PickedFile::display_name`] is
    /// the name actually used. `mime_type` is what Android providers
    /// create the document as (`application/octet-stream` when `None`;
    /// some providers append its extension to `name`); other backends
    /// ignore it.
    #[owned]
    #[istmo_macros::blocking]
    async fn create_file(
        &self,
        folder: NativeHandleId,
        name: String,
        mime_type: Option<String>,
    ) -> Result<PickedFile, FilePickerError>;

    /// Create an empty folder named `name` directly inside `parent`.
    /// Like [`FilePicker::create_file`], a taken name is replaced by a
    /// free one.
    #[owned]
    #[istmo_macros::blocking]
    async fn create_folder(
        &self,
        parent: NativeHandleId,
        name: String,
    ) -> Result<PickedFolder, FilePickerError>;

    /// Rename a file or folder in place and return its new display
    /// name. The handle keeps naming the item afterwards.
    ///
    /// A taken `name` is replaced by a free one, as in
    /// [`FilePicker::create_file`]. Handles listed from inside a renamed
    /// folder may stop resolving (list the folder again). On Android
    /// renaming the picked folder itself can change its document id
    /// and with it invalidate the tree grant on providers whose ids are
    /// paths (local storage): pick it again then.
    #[istmo_macros::blocking]
    async fn rename(&self, item: NativeHandleId, name: String) -> Result<String, FilePickerError>;

    /// Move a file or folder into `folder` and return its display name
    /// there (a free one when its name is taken). The handle keeps
    /// naming the item at its new place.
    ///
    /// Android moves only within one provider, and only items whose
    /// parent it knows: ones listed from or created in a folder, not a
    /// picked folder itself or a file picked on its own
    /// ([`FilePickerError::UnsupportedOperation`]).
    #[istmo_macros::blocking]
    async fn move_to(
        &self,
        item: NativeHandleId,
        folder: NativeHandleId,
    ) -> Result<String, FilePickerError>;

    /// Copy a file into `folder` and return the copy (under a free name
    /// when its name is taken). Android copies only within one
    /// provider.
    #[owned]
    #[istmo_macros::blocking]
    async fn copy_file(
        &self,
        file: NativeHandleId,
        folder: NativeHandleId,
    ) -> Result<PickedFile, FilePickerError>;

    /// Copy a folder and everything inside it into `folder` and return
    /// the copy. Same rules as [`FilePicker::copy_file`].
    #[owned]
    #[istmo_macros::blocking]
    async fn copy_folder(
        &self,
        source: NativeHandleId,
        folder: NativeHandleId,
    ) -> Result<PickedFolder, FilePickerError>;

    /// Delete a file, or a folder with everything inside it. The handle
    /// stays valid as a value but no longer resolves to anything.
    #[istmo_macros::blocking]
    async fn delete(&self, item: NativeHandleId) -> Result<(), FilePickerError>;
}

/// Decode the typed [`FilePickerError`] a backend returned through the
/// generated client.
fn map_err<T>(res: Result<T, istmo_core::IstmoError>) -> Result<T, FilePickerError> {
    match res {
        Ok(value) => Ok(value),
        Err(istmo_core::IstmoError::PluginError { bytes }) => {
            let (err, _) = istmo_core::codec::decode::<FilePickerError>(&bytes)
                .map_err(|e| FilePickerError::Io(format!("decode plugin error payload: {e}")))?;
            Err(err)
        }
        Err(other) => Err(FilePickerError::Backend(other.to_string())),
    }
}
