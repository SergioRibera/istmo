//! Convenience methods on [`OwnedPickedFolder`] and [`OwnedPickedFile`]:
//! list, change and bookmark them with the typed [`FilePickerError`]
//! instead of the wire level [`IstmoError`](istmo_core::IstmoError).

use std::path::PathBuf;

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

    /// The folder's filesystem path, when the platform has one (desktop,
    /// iOS; never Android). On iOS it stays usable only while this
    /// handle, or one listed from it, is alive. See
    /// [`FilePicker::path`](crate::FilePicker::path).
    pub async fn path(
        &self,
        picker: &FilePickerClient,
    ) -> Result<Option<PathBuf>, FilePickerError> {
        Ok(map_err(picker.path(self.handle.id()).await)?.map(PathBuf::from))
    }

    /// Create an empty file in this folder. See
    /// [`FilePicker::create_file`](crate::FilePicker::create_file).
    pub async fn create_file(
        &self,
        picker: &FilePickerClient,
        name: &str,
        mime_type: Option<&str>,
    ) -> Result<OwnedPickedFile, FilePickerError> {
        map_err(
            picker
                .create_file_owned(
                    self.handle.id(),
                    name.to_owned(),
                    mime_type.map(str::to_owned),
                )
                .await,
        )
    }

    /// Create an empty folder in this folder. See
    /// [`FilePicker::create_folder`](crate::FilePicker::create_folder).
    pub async fn create_folder(
        &self,
        picker: &FilePickerClient,
        name: &str,
    ) -> Result<Self, FilePickerError> {
        map_err(
            picker
                .create_folder_owned(self.handle.id(), name.to_owned())
                .await,
        )
    }

    /// Rename this folder; returns the name it got. See
    /// [`FilePicker::rename`](crate::FilePicker::rename).
    pub async fn rename(
        &self,
        picker: &FilePickerClient,
        name: &str,
    ) -> Result<String, FilePickerError> {
        map_err(picker.rename(self.handle.id(), name.to_owned()).await)
    }

    /// Move this folder into `target`; returns the name it got there.
    /// See [`FilePicker::move_to`](crate::FilePicker::move_to).
    pub async fn move_to(
        &self,
        picker: &FilePickerClient,
        target: &Self,
    ) -> Result<String, FilePickerError> {
        map_err(picker.move_to(self.handle.id(), target.handle.id()).await)
    }

    /// Copy this folder and its contents into `target`. See
    /// [`FilePicker::copy_folder`](crate::FilePicker::copy_folder).
    pub async fn copy_to(
        &self,
        picker: &FilePickerClient,
        target: &Self,
    ) -> Result<Self, FilePickerError> {
        map_err(
            picker
                .copy_folder_owned(self.handle.id(), target.handle.id())
                .await,
        )
    }

    /// Delete this folder and everything inside it. See
    /// [`FilePicker::delete`](crate::FilePicker::delete).
    pub async fn delete(&self, picker: &FilePickerClient) -> Result<(), FilePickerError> {
        map_err(picker.delete(self.handle.id()).await)
    }
}

impl OwnedPickedFile {
    /// The file's filesystem path, when the platform has one. See
    /// [`FilePicker::path`](crate::FilePicker::path).
    pub async fn path(
        &self,
        picker: &FilePickerClient,
    ) -> Result<Option<PathBuf>, FilePickerError> {
        Ok(map_err(picker.path(self.handle.id()).await)?.map(PathBuf::from))
    }

    /// Rename this file; returns the name it got. See
    /// [`FilePicker::rename`](crate::FilePicker::rename).
    pub async fn rename(
        &self,
        picker: &FilePickerClient,
        name: &str,
    ) -> Result<String, FilePickerError> {
        map_err(picker.rename(self.handle.id(), name.to_owned()).await)
    }

    /// Move this file into `target`; returns the name it got there. See
    /// [`FilePicker::move_to`](crate::FilePicker::move_to).
    pub async fn move_to(
        &self,
        picker: &FilePickerClient,
        target: &OwnedPickedFolder,
    ) -> Result<String, FilePickerError> {
        map_err(picker.move_to(self.handle.id(), target.handle.id()).await)
    }

    /// Copy this file into `target`. See
    /// [`FilePicker::copy_file`](crate::FilePicker::copy_file).
    pub async fn copy_to(
        &self,
        picker: &FilePickerClient,
        target: &OwnedPickedFolder,
    ) -> Result<Self, FilePickerError> {
        map_err(
            picker
                .copy_file_owned(self.handle.id(), target.handle.id())
                .await,
        )
    }

    /// Delete this file. See [`FilePicker::delete`](crate::FilePicker::delete).
    pub async fn delete(&self, picker: &FilePickerClient) -> Result<(), FilePickerError> {
        map_err(picker.delete(self.handle.id()).await)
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
