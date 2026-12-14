//! Wire protocol, per-process runtime and routing primitives for
//! [`istmo`](https://docs.rs/istmo).
//!
//! This crate is transport-agnostic: it defines the frame format, the
//! [`Runtime`] that dispatches inbound frames to registered plugins,
//! and the routing tables that pair calls with their responses. Actual
//! I/O (JNI, Swift FFI, in-process shortcuts) lives in sibling crates
//! such as [`istmo-android`](https://docs.rs/istmo-android) and
//! [`istmo-ios`](https://docs.rs/istmo-ios).
//!
//! Most users pull the whole framework in via the top-level
//! [`istmo`](https://docs.rs/istmo) facade and never depend on
//! `istmo-core` directly.
//!
//! # Modules
//!
//! - [`protocol`] — [`Frame`], [`Envelope`], typed IDs and
//!   [`PROTOCOL_VERSION`].
//! - [`runtime`] — the per-process [`Runtime`] plus its wiring types
//!   ([`RuntimeInit`], [`RuntimeConfig`]).
//! - [`dispatch`] — the [`Plugin`] and [`Dispatch`] contracts, the
//!   [`Outcome`] returned by dispatchers, and [`CancelToken`].
//! - [`routing`] — call results and stream messages.
//! - [`sync`] — poison-recovering [`lock`](sync::lock).
//! - [`message`] — the [`Message`] trait every wire type implements.
//! - [`native_handle`] — opaque platform-owned references
//!   ([`NativeHandle`], [`NativeHandleId`]).
//! - [`native_frame`] — frame sinks: buffers moved from a producer to
//!   a consumer without touching the wire ([`FrameSink`],
//!   [`NativeBuffer`]).
//! - [`early_events`] — buffers for values published before their first
//!   subscriber attaches.
//! - [`main_thread`] — abstraction over "run this on the platform's
//!   main thread", with an inline default and a test mock.
//! - [`typed_stream`] — typed wrapper around a raw byte-stream receiver.
//! - [`codec`] — wire encoding and bounded decoding.
//! - [`error`] — [`IstmoError`] and [`CodecError`].

#![doc(html_root_url = "https://docs.rs/istmo-core")]

pub mod assets;
pub mod bytes;
pub mod codec;
pub mod dispatch;
pub mod early_events;
pub mod error;
pub mod main_thread;
pub mod message;
pub mod native_frame;
pub mod native_handle;
pub mod path;
pub mod protocol;
pub mod routing;
pub mod runtime;
pub mod spin;
pub mod sync;
pub mod typed_stream;

/// The wincode the wire derives use, re-exported so `#[message]` types
/// need no direct dependency on it.
pub use wincode;

pub use crate::bytes::Bytes;
pub use crate::dispatch::{
    CallOrigin, CancelToken, Dispatch, DispatchError, DispatchFuture, DispatchMode, HostCtx,
    HostedStreamItem, Outcome, Plugin,
};
pub use crate::error::{CodecError, IstmoError};
pub use crate::main_thread::{InlineMainThread, MainThread, MockMainThread, Task};
pub use crate::message::Message;
pub use crate::native_frame::{
    BufferIdentity, BufferLease, BytePool, EndReason, FrameSender, FrameSink, FrameSinkId,
    IntoBackingError, MemoryKind, NativeBuffer, NativeFrame, NativeProducer, Overflow,
    PlatformBuffer, PushError, Pushed, SinkError, SinkPolicy, SinkStats, SubmitStatus,
};
#[cfg(unix)]
pub use crate::native_frame::{DmaBuf, DmaBufPlane};
pub use crate::native_handle::NativeHandle;
pub use crate::protocol::{
    CallId, EarlyEventKind, Envelope, Frame, InstanceId, NativeHandleId, PROTOCOL_VERSION,
    StreamEndReason, StreamId,
};
pub use crate::routing::{CallResult, StreamMessage};
pub use crate::runtime::{
    BlockingThreads, CallHandle, DEFAULT_OUTBOUND_CAPACITY, DeliveryScope, DirectOutcome,
    DirectPeer, NativeHandleReleaseHook, PRE_START_EARLY_EVENT_CAPACITY, RemoteEnvelopeSink,
    Runtime, RuntimeConfig, RuntimeInit, SpillStats, StreamHandle,
};
pub use crate::typed_stream::{StreamItem, TypedStream};

#[doc(hidden)]
pub mod __private {
    pub use flume;
    pub use pollster::block_on;
    pub use tracing;

    /// Setter for the app-identity strings used by desktop path
    /// resolution — called by `istmo::runtime!`-generated code so
    /// `env!("CARGO_PKG_NAME")` / `option_env!("ISTMO_APP_BUNDLE_ID")`
    /// resolve against the app crate's compile environment. See
    /// [`crate::path::set_app_info`].
    pub use crate::assets::set_app_assets;
    pub use crate::path::set_app_info;
    pub use crate::runtime::encode_hosted_stream;
    pub use crate::runtime::typed_call_cancellable;
    pub use crate::runtime::typed_catch_unwind;
    pub use crate::runtime::{DefaultHostsInstaller, register_default_hosts};
}
