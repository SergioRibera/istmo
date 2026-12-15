# istmo-file-picker

Native file pickers from Rust, for the
[istmo](https://github.com/SergioRibera/istmo) framework.

| Platform | Backend |
| --- | --- |
| Android | Storage Access Framework (`native/android/FilePickerBackendImpl.kt`) |
| iOS | `UIDocumentPickerViewController` (`native/ios/FilePickerBackendImpl.swift`) |
| Desktop | `DesktopFilePicker` over `rfd`: `IFileOpenDialog`, `NSOpenPanel`, XDG portal |

Folders too: `ACTION_OPEN_DOCUMENT_TREE` on Android (one folder per
pick), `UIDocumentPickerViewController` for `UTType.folder` on iOS,
`FOS_PICKFOLDERS` / `NSOpenPanel` directories / portal
`directory: true` on desktop.

The plugin declares no `[min_versions]`.

## Install

```toml
[dependencies]
istmo-file-picker = "0.1.1-alpha.11"
```

## Usage

```rust,ignore
use std::io::Read;
use std::sync::Arc;
use istmo_file_picker::{FilePickerClient, PickConfig};

let picker = FilePickerClient::from_runtime(&runtime)?;
if let Some(file) = picker.pick_file_owned(PickConfig::default()).await? {
    let file = Arc::new(file);
    let mut text = String::new();
    file.open_reader(&picker).await?.read_to_string(&mut text)?;
}
```

Folders list their direct children and can be bookmarked to reopen
after a restart:

```rust,ignore
use istmo_file_picker::FolderPickConfig;

if let Some(folder) = picker.pick_folder_owned(FolderPickConfig::default()).await? {
    let files = folder.list_files(&picker).await?; // Vec<OwnedPickedFile>
    let subfolders = folder.list_folders(&picker).await?;
    let bookmark = folder.bookmark(&picker).await?; // store `bookmark.bytes`
}
```

Picked folders can be changed the same way on every platform:
`create_file`, `create_folder`, `rename`, `move_to`, `copy_to` and
`delete`. Android needs them (a tree is `content://`, so `std::fs`
cannot reach it; they go through `DocumentsContract`), iOS needs them
coordinated (`NSFileCoordinator`, which Apple requires for documents
outside the app container), and on desktop they are plain `std::fs`,
where `path()` works too. A taken name becomes `name (1).ext` instead
of being replaced:

```rust,ignore
let file = std::sync::Arc::new(folder.create_file(&picker, "notes.txt", Some("text/plain")).await?);
file.open_writer(&picker).await?.write_all(b"hello")?;
let name = file.rename(&picker, "old-notes.txt").await?; // the name it got
```

These methods are a portable convenience, not a requirement. Where the
folder is a plain path (desktop, and iOS for locations that need no
coordination), `std::fs` works on it directly:

```rust,ignore
if let Some(dir) = folder.path() {
    std::fs::write(dir.join("notes.txt"), b"hello")?;
}
```

On iOS a path from `path()` is only usable while its handle (or one
listed from the same folder) is alive: the handle holds the security
scope.

Picked locations travel as `NativeHandle<FileRef>`s: the native side
keeps SAF grants / security scope alive until the handle drops. Reads
and writes go through file descriptors adopted into `std::fs::File`
(`PickedFileReader` / `PickedFileWriter`), so the plugin must run in
the app process (`default_deployment = "local"`).

Desktop apps register `FilePickerHost::new(picker.clone())` and then
call `picker.install_release_hook(&runtime)` before the first pick.

On iOS `IstmoPluginRegistry.registerAll()` registers the backend. To
register it by hand, wrap it in the generated dispatcher:

```swift
IstmoRuntime.shared.registerHandler(
    FilePickerDispatcher.PLUGIN_ID,
    FilePickerDispatcher(backend: FilePickerBackendImpl(), codecs: FilePickerCodecsImpl())
)
```

On Android the backend needs the host `ComponentActivity` and is built
in `onCreate` by the generated `IstmoPluginRegistry`. A picker still
open when that activity is destroyed fails with
`FilePickerError::Backend`; handles picked earlier keep working.

Android grants are persisted while a handle lives and released when the
last handle of that document drops (or at the next app start, for
handles a killed process left behind). Picking a held document again
with write access upgrades its grant. Only access modes the backend
added itself are released — a grant the app already persisted for that
document is left alone. Android keeps one grant per document and app,
so a grant the app persists for the same document *while* a handle is
live is shared and goes away with it. A folder's tree grant covers
every child listed from it and is released with the last of their
handles, unless the folder was bookmarked: then the app owns the grant
until `forget_folder`.

Full guide: <https://sergioribera.rs/istmo/plugins/file-picker/>
