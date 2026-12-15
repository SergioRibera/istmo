//! Android: `IstmoVpnProtector.protect(fd)` called through JNI on the
//! caller's thread.
//!
//! `IstmoVpnService` calls `IstmoVpnProtector.nativeBind()` once the
//! native library is loaded; the entry point keeps the JVM, the class and
//! the method id. Resolving the class there, on a thread the app's class
//! loader runs, avoids `FindClass` on native threads, which only sees
//! system classes.

use std::os::fd::RawFd;
use std::sync::OnceLock;

use jni::objects::{GlobalRef, JClass, JStaticMethodID, JValue};
use jni::signature::{Primitive, ReturnType};
use jni::{JNIEnv, JavaVM};

use super::ProtectError;

/// The bound protector, set once per process.
static BOUND: OnceLock<Bound> = OnceLock::new();

/// What a protect call needs: all process-wide, `Send + Sync`.
pub(super) struct Bound {
    jvm: JavaVM,
    class: GlobalRef,
    protect: JStaticMethodID,
}

/// The protector, once `IstmoVpnService` has bound it.
pub(super) fn bound() -> Option<&'static Bound> {
    BOUND.get()
}

impl Bound {
    fn resolve(env: &mut JNIEnv<'_>, class: &JClass<'_>) -> jni::errors::Result<Self> {
        let protect = env.get_static_method_id(class, "protect", "(I)I")?;
        Ok(Self {
            jvm: env.get_java_vm()?,
            class: env.new_global_ref(class)?,
            protect,
        })
    }

    /// `IstmoVpnProtector.protect(fd)` on this thread, attaching it to the
    /// JVM on its first call (detached when the thread exits).
    pub(super) fn protect(&self, fd: RawFd) -> Result<(), ProtectError> {
        let mut env = self
            .jvm
            .attach_current_thread_permanently()
            .map_err(|error| ProtectError::Jni(error.to_string()))?;
        // SAFETY: `self.protect` was resolved on `self.class`, which the
        // `GlobalRef` keeps loaded, with signature `(I)I`; the one argument
        // is an `int` and the return type is `int`.
        let returned = unsafe {
            env.call_static_method_unchecked(
                &self.class,
                self.protect,
                ReturnType::Primitive(Primitive::Int),
                &[JValue::Int(fd).as_jni()],
            )
        };
        match returned.and_then(jni::objects::JValueGen::i) {
            Ok(code) => ProtectError::from_code(code),
            Err(error) => {
                // A thrown exception must not stay pending on a thread that
                // keeps running native code.
                if env.exception_check().unwrap_or(false) {
                    let _ = env.exception_clear();
                }
                Err(ProtectError::Jni(error.to_string()))
            }
        }
    }
}

/// `IstmoVpnProtector.nativeBind()`: keep what [`Bound::protect`] needs.
/// Later calls do nothing. A failure throws `IllegalStateException`.
/// `no_mangle` exports it from the app's library whatever its visibility.
#[unsafe(no_mangle)]
pub(super) extern "system" fn Java_dev_istmo_plugins_vpn_tunnel_IstmoVpnProtector_nativeBind<
    'local,
>(
    mut env: JNIEnv<'local>,
    class: JClass<'local>,
) {
    if BOUND.get().is_some() {
        return;
    }
    match Bound::resolve(&mut env, &class) {
        Ok(bound) => {
            // Two first binds racing resolve the same class; either wins.
            let _ = BOUND.set(bound);
        }
        Err(error) => {
            if env.exception_check().unwrap_or(false) {
                let _ = env.exception_clear();
            }
            let _ = env.throw_new(
                "java/lang/IllegalStateException",
                format!("binding the VPN socket protector failed: {error}"),
            );
        }
    }
}
