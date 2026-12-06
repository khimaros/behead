//! hold a systemd-logind sleep block inhibitor while a headunit session is
//! active, so idle suspend does not interrupt a drive. fails softly where
//! systemd-inhibit or logind is absent.

use crate::{command, log};
use std::io::ErrorKind;
use std::os::unix::process::CommandExt;
use std::process::{Child, ChildStdin, Command, Stdio};

const INHIBIT_COMMAND: &str = "systemd-inhibit";
const INHIBIT_ARGS: &[&str] =
    &["--what=sleep", "--who=behead", "--why=car headunit session active", "--mode=block", "cat"];

/// a held sleep inhibitor; dropping it closes stdin and releases the lock
pub struct Hold {
    child: Child,
    stdin: Option<ChildStdin>,
}

impl Hold {
    pub fn acquire() -> Option<Self> {
        let mut process = Command::new(INHIBIT_COMMAND);
        process.args(INHIBIT_ARGS).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0);
        // SAFETY: the hook only calls prctl, which is async-signal-safe
        unsafe { process.pre_exec(command::terminate_with_parent) };
        match process.spawn() {
            Ok(mut child) => {
                let stdin = child.stdin.take();
                Some(Self { child, stdin })
            }
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => {
                log::info(format!("inhibit: cannot run {INHIBIT_COMMAND}: {e}"));
                None
            }
        }
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        self.stdin = None;
        command::finish(&mut self.child);
    }
}
