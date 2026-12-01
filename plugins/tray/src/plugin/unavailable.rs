use istmo_core::{HostCtx, NativeHandleId};
use istmo_menu::{IconImage, ItemPatch, MenuNode};

use super::{RegisteredIcon, Tray, TrayEvent, TrayIcon, TrayItem, TraySpec};
use crate::{Feature, Tooltip, TrayBackend, TrayCapabilities, TrayError};

/// Host for platforms without a tray (Android, iOS): every call answers
/// [`TrayError::Unsupported`].
#[derive(Debug, Clone, Copy, Default)]
pub struct UnavailableTray;

const UNSUPPORTED: TrayError = TrayError::Unsupported(Feature::Tray);

impl Tray for UnavailableTray {
    async fn capabilities(&self) -> TrayCapabilities {
        TrayCapabilities::none(TrayBackend::Unavailable)
    }

    async fn register_icon(
        &self,
        _ctx: HostCtx,
        _image: IconImage,
    ) -> Result<RegisteredIcon, TrayError> {
        Err(UNSUPPORTED)
    }

    async fn create(&self, _ctx: HostCtx, _spec: TraySpec) -> Result<TrayItem, TrayError> {
        Err(UNSUPPORTED)
    }

    async fn set_icon(&self, _tray: NativeHandleId, _icon: TrayIcon) -> Result<(), TrayError> {
        Err(UNSUPPORTED)
    }

    async fn set_title(
        &self,
        _tray: NativeHandleId,
        _title: Option<String>,
    ) -> Result<(), TrayError> {
        Err(UNSUPPORTED)
    }

    async fn set_tooltip(
        &self,
        _tray: NativeHandleId,
        _tooltip: Option<Tooltip>,
    ) -> Result<(), TrayError> {
        Err(UNSUPPORTED)
    }

    async fn set_visible(&self, _tray: NativeHandleId, _visible: bool) -> Result<(), TrayError> {
        Err(UNSUPPORTED)
    }

    async fn set_menu(&self, _tray: NativeHandleId, _menu: Vec<MenuNode>) -> Result<(), TrayError> {
        Err(UNSUPPORTED)
    }

    async fn update_items(
        &self,
        _tray: NativeHandleId,
        _patches: Vec<ItemPatch>,
    ) -> Result<(), TrayError> {
        Err(UNSUPPORTED)
    }

    async fn destroy(&self, _tray: NativeHandleId) -> Result<(), TrayError> {
        Err(UNSUPPORTED)
    }

    fn events(&self, _tray: NativeHandleId) -> flume::Receiver<Result<TrayEvent, TrayError>> {
        let (tx, rx) = flume::bounded(1);
        let _queued = tx.try_send(Err(UNSUPPORTED));
        rx
    }
}
