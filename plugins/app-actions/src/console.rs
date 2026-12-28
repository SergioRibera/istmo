//! A Windows program without a console of its own prints nothing in the
//! terminal that starts it.

use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};

/// Uses the console of the parent process, if it has one. Output that goes
/// to a pipe or a file works without it, and stays as it is.
pub(crate) fn attach() {
    // SAFETY: the call takes no pointers and only changes this process. It
    // fails, and changes nothing, when there is a console already or the
    // parent has none.
    unsafe {
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
}
