//! The desktop backend's folder changes through the full client: a
//! folder restored from a path bookmark (no dialog needed), changed
//! with the `OwnedPickedFolder` / `OwnedPickedFile` methods.
#![cfg(all(unix, any(target_os = "macos", target_os = "linux")))]

use std::io::{Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use istmo_core::Runtime;
use istmo_file_picker::{
    DesktopFilePicker, FilePickerClient, FilePickerError, FilePickerHost, FolderBookmark,
    OwnedPickedFolder,
};

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "istmo-file-picker-desktop-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir scratch");
    dir
}

fn open(dir: &Path) -> (Arc<Runtime>, FilePickerClient, OwnedPickedFolder) {
    let backend = DesktopFilePicker::new();
    let init = Runtime::mock()
        .expects::<FilePickerClient>()
        .host(FilePickerHost::new(backend.clone()))
        .finish();
    backend.install_release_hook(&init.runtime);
    let picker = FilePickerClient::from_runtime(&init.runtime).expect("client declared");
    // Desktop bookmark format: version byte 1, then the path bytes.
    let mut bytes = vec![1];
    bytes.extend_from_slice(dir.as_os_str().as_bytes());
    let folder = pollster::block_on(FolderBookmark { bytes }.restore(&picker)).expect("restore");
    (init.runtime, picker, folder)
}

#[test]
fn desktop_folder_changes() {
    let dir = scratch("changes");
    let (_rt, picker, folder) = open(&dir);
    assert_eq!(
        pollster::block_on(folder.path(&picker)).expect("path"),
        Some(dir.clone())
    );

    let file =
        Arc::new(pollster::block_on(folder.create_file(&picker, "a.txt", None)).expect("create"));
    let mut writer = pollster::block_on(file.open_writer(&picker)).expect("writer");
    writer.write_all(b"desktop").expect("write");
    drop(writer);

    // A taken name is never replaced.
    let again = pollster::block_on(folder.create_file(&picker, "a.txt", None)).expect("again");
    assert_eq!(again.display_name, "a (1).txt");
    assert_eq!(std::fs::read(dir.join("a.txt")).expect("read"), b"desktop");

    let sub = pollster::block_on(folder.create_folder(&picker, "sub")).expect("mkdir");
    assert_eq!(
        pollster::block_on(file.rename(&picker, "a (1).txt")).expect("rename"),
        "a (1) (1).txt"
    );
    assert_eq!(
        pollster::block_on(file.move_to(&picker, &sub)).expect("move"),
        "a (1) (1).txt"
    );
    let mut text = String::new();
    pollster::block_on(file.open_reader(&picker))
        .expect("reader follows the move")
        .read_to_string(&mut text)
        .expect("read");
    assert_eq!(text, "desktop");

    let copy = pollster::block_on(sub.copy_to(&picker, &folder)).expect("copy folder");
    assert_eq!(copy.display_name, "sub (1)");
    assert!(dir.join("sub (1)/a (1) (1).txt").is_file());
    let listed: Vec<_> = pollster::block_on(folder.list_folders(&picker))
        .expect("list")
        .into_iter()
        .map(|f| f.display_name)
        .collect();
    assert_eq!(listed, ["sub", "sub (1)"]);

    assert!(matches!(
        pollster::block_on(folder.copy_to(&picker, &sub)),
        Err(FilePickerError::UnsupportedOperation(_))
    ));
    assert!(matches!(
        pollster::block_on(folder.create_folder(&picker, "..")),
        Err(FilePickerError::InvalidName(_))
    ));

    pollster::block_on(sub.delete(&picker)).expect("delete");
    assert!(!dir.join("sub").exists());
    assert!(matches!(
        pollster::block_on(file.open_reader(&picker)),
        Err(FilePickerError::Io(_) | FilePickerError::NotFound(_))
    ));
    std::fs::remove_dir_all(&dir).expect("cleanup");
}
