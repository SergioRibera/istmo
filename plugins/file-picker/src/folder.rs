//! Convenience methods on [`OwnedPickedFolder`]: list its children and
//! bookmark it with the typed [`FilePickerError`] instead of the wire
//! level [`IstmoError`](istmo_core::IstmoError).

use crate::{
    FilePickerClient, FilePickerError, FolderBookmark, OwnedPickedFile, OwnedPickedFolder, map_err,
};

impl OwnedPickedFolder {
    /// The files directly inside this folder, sorted by name. See
    /// [`FilePicker::list_files`](crate::FilePicker::list_files).
    pub async fn list_files(
        &self,
        picker: &FilePickerClient,
    ) -> Result<Vec<OwnedPickedFile>, FilePickerError> {
        map_err(picker.list_files_owned(self.handle.id()).await)
    }

    /// The folders directly inside this folder, sorted by name. See
    /// [`FilePicker::list_folders`](crate::FilePicker::list_folders).
    pub async fn list_folders(
        &self,
        picker: &FilePickerClient,
    ) -> Result<Vec<Self>, FilePickerError> {
        map_err(picker.list_folders_owned(self.handle.id()).await)
    }

    /// A storable token that reopens this folder after a restart. See
    /// [`FilePicker::bookmark_folder`](crate::FilePicker::bookmark_folder).
    pub async fn bookmark(
        &self,
        picker: &FilePickerClient,
    ) -> Result<FolderBookmark, FilePickerError> {
        map_err(picker.bookmark_folder(self.handle.id()).await)
    }
}

impl FolderBookmark {
    /// Reopen the folder this bookmark names. See
    /// [`FilePicker::restore_folder`](crate::FilePicker::restore_folder).
    pub async fn restore(
        &self,
        picker: &FilePickerClient,
    ) -> Result<OwnedPickedFolder, FilePickerError> {
        map_err(picker.restore_folder_owned(self.clone()).await)
    }
}
