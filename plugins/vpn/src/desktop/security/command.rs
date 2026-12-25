//! Running one of the system's tools for its answer, within a time limit.

use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, sync_channel};
use std::time::{Duration, Instant};

/// Largest output read from a tool.
const MAX_OUTPUT: usize = 4 << 20;
const POLL: Duration = Duration::from_millis(20);

/// What a tool wrote.
pub(super) struct Output {
    pub(super) stdout: String,
    /// Some of macOS's tools answer here.
    #[cfg_attr(not(target_os = "macos"), expect(dead_code, reason = "macOS only"))]
    pub(super) stderr: String,
}

/// Runs `command` and returns its output when it succeeds within `limit`.
///
/// Its output is read on threads of their own while this one waits: a
/// tool writing more than the pipe holds blocks until someone reads. The
/// output is awaited within the same limit: a process the tool left
/// behind may keep the pipe open past its exit, and the reader is then
/// abandoned.
pub(super) fn run(command: &mut Command, limit: Duration) -> Option<Output> {
    let started = Instant::now();
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take().and_then(read);
    let stderr = child.stderr.take().and_then(read);
    let (Some(stdout), Some(stderr)) = (stdout, stderr) else {
        stop(&mut child);
        return None;
    };
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) => return None,
            Ok(None) if started.elapsed() < limit => std::thread::sleep(POLL),
            Ok(None) | Err(_) => {
                stop(&mut child);
                return None;
            }
        }
    }
    let rest = || limit.saturating_sub(started.elapsed());
    Some(Output {
        stdout: stdout.recv_timeout(rest()).ok()??,
        stderr: stderr.recv_timeout(rest()).ok()??,
    })
}

fn stop(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// Everything `pipe` yields, or `None` past [`MAX_OUTPUT`] (the rest is
/// drained so the tool can finish).
fn read(mut pipe: impl Read + Send + 'static) -> Option<Receiver<Option<String>>> {
    let (done, output) = sync_channel(1);
    std::thread::Builder::new()
        .name("istmo-vpn-security".into())
        .spawn(move || {
            let mut bytes = Vec::new();
            let whole = (&mut pipe)
                .take(MAX_OUTPUT as u64 + 1)
                .read_to_end(&mut bytes)
                .is_ok()
                && bytes.len() <= MAX_OUTPUT;
            if !whole {
                let _ = std::io::copy(&mut pipe, &mut std::io::sink());
            }
            // Nobody listens any more when the tool took too long.
            let _ = done.send(whole.then(|| String::from_utf8_lossy(&bytes).into_owned()));
        })
        .ok()?;
    Some(output)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    const LIMIT: Duration = Duration::from_secs(3);

    fn sh(script: &str, limit: Duration) -> Option<Output> {
        run(Command::new("sh").args(["-c", script]), limit)
    }

    #[test]
    fn output_beyond_the_pipe_is_read_whole() {
        let output = sh("head -c 200000 /dev/zero", LIMIT).expect("output");
        assert_eq!(output.stdout.len(), 200_000);
    }

    #[test]
    fn too_much_output_and_failures_are_no_answer() {
        let script = format!("head -c {} /dev/zero", MAX_OUTPUT + 1);
        assert!(sh(&script, LIMIT).is_none());
        assert!(sh("echo yes; exit 1", LIMIT).is_none());
        assert!(run(&mut Command::new("istmo-no-such-tool"), LIMIT).is_none());
    }

    #[test]
    fn a_tool_that_hangs_or_leaves_its_pipe_open_ends_on_time() {
        let limit = Duration::from_millis(300);
        for script in ["sleep 20", "echo early; sleep 20 & exit 0"] {
            let started = Instant::now();
            assert!(sh(script, limit).is_none(), "{script}");
            assert!(started.elapsed() < Duration::from_secs(5), "{script}");
        }
    }
}
