//! Own subprocess groups until all same-group helpers have been stopped.
//! Never signal a group after reaping its leader (the PID can be reused).

use std::fs::File;
use std::io::{self, Read, Seek};
use std::os::unix::process::CommandExt;
use std::process::{Child, ChildStderr, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

pub const POLL_INTERVAL: Duration = Duration::from_millis(50);
pub const GRACE_PERIOD: Duration = Duration::from_millis(750);

pub struct GroupChild {
    child: Child,
    owned: bool,
}

impl GroupChild {
    fn spawn(command: &mut Command) -> io::Result<Self> {
        Ok(Self {
            child: command.spawn()?,
            owned: true,
        })
    }

    pub fn background(command: &mut Command) -> io::Result<Self> {
        command.stdin(Stdio::null());
        // SAFETY: setsid is async-signal-safe and creates a private process group
        // with no controlling terminal. The parent never signals its own group.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(())
                }
            });
        }
        Self::spawn(command)
    }

    pub fn is_owned(&self) -> bool {
        self.owned
    }

    pub fn take_stdout(&mut self) -> io::Result<ChildStdout> {
        self.child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("missing child stdout"))
    }

    pub fn take_stderr(&mut self) -> io::Result<ChildStderr> {
        self.child
            .stderr
            .take()
            .ok_or_else(|| io::Error::other("missing child stderr"))
    }

    pub fn event(&mut self, options: libc::c_int) -> io::Result<Option<libc::c_int>> {
        // WNOWAIT reserves the leader PID until reap(), even when it exits
        // before descendants in the same process group.
        loop {
            let mut event: libc::siginfo_t = unsafe { std::mem::zeroed() };
            let result = unsafe {
                libc::waitid(
                    libc::P_PID,
                    self.child.id() as libc::id_t,
                    &mut event,
                    libc::WNOHANG | libc::WNOWAIT | libc::WEXITED | options,
                )
            };
            if result == 0 {
                return Ok((event.si_signo != 0).then_some(event.si_code));
            }
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            if error.raw_os_error() == Some(libc::ECHILD) {
                self.owned = false;
            }
            return Err(error);
        }
    }

    fn signal(&mut self, signal: libc::c_int) -> io::Result<()> {
        if !self.owned {
            return Ok(());
        }
        let group = self.child.id() as libc::pid_t;
        // SAFETY: While the unreaped child is owned, its group ID cannot
        // have been reassigned to an unrelated process group.
        if unsafe { libc::kill(-group, signal) } == 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ESRCH) {
            return Ok(());
        }
        // macOS returns EPERM for a group containing only zombies.
        #[cfg(target_os = "macos")]
        if error.raw_os_error() == Some(libc::EPERM) && self.event(0)?.is_some() {
            return Ok(());
        }
        Err(error)
    }

    pub fn stop(&mut self, signal: libc::c_int) -> io::Result<ExitStatus> {
        self.signal(signal)?;
        let deadline = Instant::now() + GRACE_PERIOD;
        while Instant::now() < deadline && self.event(0)?.is_none() {
            thread::sleep(POLL_INTERVAL);
        }
        self.reap()
    }

    pub fn reap(&mut self) -> io::Result<ExitStatus> {
        if !self.owned {
            return Err(io::Error::from_raw_os_error(libc::ECHILD));
        }
        let signalled = self.signal(libc::SIGKILL);
        if signalled.is_err() && self.owned {
            self.child.kill()?;
        }
        let status = self.child.wait();
        self.owned = false;
        signalled.and(status)
    }
}

impl Drop for GroupChild {
    fn drop(&mut self) {
        if self.owned {
            let _ = self.reap();
        }
    }
}

struct ForegroundTerminal {
    group: Option<libc::pid_t>,
    settings: libc::termios,
}

impl ForegroundTerminal {
    fn save() -> io::Result<Self> {
        // SAFETY: tcgetattr initializes settings on success for this stdin.
        unsafe {
            // A PTY can provide interactive input without being this session's
            // controlling terminal. In that case there is no job control to move.
            let group = match libc::tcgetpgrp(libc::STDIN_FILENO) {
                -1 => {
                    let error = io::Error::last_os_error();
                    if error.raw_os_error() != Some(libc::ENOTTY) {
                        return Err(error);
                    }
                    None
                }
                group => Some(group),
            };
            let mut settings = std::mem::MaybeUninit::uninit();
            if libc::tcgetattr(libc::STDIN_FILENO, settings.as_mut_ptr()) == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self {
                group,
                settings: settings.assume_init(),
            })
        }
    }
}

impl Drop for ForegroundTerminal {
    fn drop(&mut self) {
        if let Some(group) = self.group {
            let _ = set_foreground_group(group);
        }
        // SAFETY: These settings were read from the same file descriptor.
        unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &self.settings) };
    }
}

fn set_foreground_group(group: libc::pid_t) -> io::Result<()> {
    // SAFETY: All calls are async-signal-safe. Block SIGTTOU for this thread
    // while switching between foreground process groups, then restore its mask.
    unsafe {
        let mut signals = std::mem::zeroed();
        let mut previous = std::mem::zeroed();
        libc::sigemptyset(&mut signals);
        libc::sigaddset(&mut signals, libc::SIGTTOU);
        let error = libc::pthread_sigmask(libc::SIG_BLOCK, &signals, &mut previous);
        if error != 0 {
            return Err(io::Error::from_raw_os_error(error));
        }
        let result = libc::tcsetpgrp(libc::STDIN_FILENO, group);
        let error = io::Error::last_os_error();
        libc::pthread_sigmask(libc::SIG_SETMASK, &previous, std::ptr::null_mut());
        if result == -1 { Err(error) } else { Ok(()) }
    }
}

pub fn run_foreground(
    command: &mut Command,
    cancelled: &AtomicBool,
    timeout: Option<Duration>,
) -> io::Result<ExitStatus> {
    if cancelled.load(Ordering::Relaxed) || !crate::terminal_connected() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    let terminal = ForegroundTerminal::save()?;
    let job_control = terminal.group.is_some();
    // SAFETY: The closure only calls async-signal-safe POSIX functions. It puts
    // the client in charge of the existing tty before the client can read it.
    unsafe {
        command.pre_exec(move || {
            if libc::setpgid(0, 0) == -1 {
                return Err(io::Error::last_os_error());
            }
            if job_control {
                set_foreground_group(libc::getpid())?;
            }
            Ok(())
        });
    }
    let mut process = GroupChild::spawn(command)?;
    let start = Instant::now();
    loop {
        // A hangup can be delivered only to the foreground group. Its
        // leader or a helper may ignore it while awsctl waits in the background.
        if cancelled.load(Ordering::Relaxed) || !crate::terminal_connected() {
            process.stop(libc::SIGINT)?;
            return Err(io::ErrorKind::Interrupted.into());
        }
        match process.event(libc::WSTOPPED)? {
            Some(libc::CLD_STOPPED) => {
                process.stop(libc::SIGTERM)?;
                return Err(io::ErrorKind::Interrupted.into());
            }
            Some(_) => return process.reap(),
            None if timeout.is_some_and(|limit| start.elapsed() >= limit) => {
                return Err(io::ErrorKind::TimedOut.into());
            }
            None => thread::sleep(POLL_INTERVAL),
        }
    }
}

pub struct Captured {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

fn read_limited(mut file: File, limit: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.rewind()?;
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    Ok(bytes)
}

pub fn capture(
    command: &mut Command,
    cancelled: &AtomicBool,
    timeout: Duration,
    output_limit: u64,
    diagnostic_limit: u64,
) -> io::Result<Captured> {
    if cancelled.load(Ordering::Relaxed) {
        return Err(io::ErrorKind::Interrupted.into());
    }
    // Anonymous files let both streams drain independently, even if a helper
    // inherits them. Bound growth during the wait as well as the final reads.
    let stdout = tempfile::tempfile()?;
    let stderr = tempfile::tempfile()?;
    command
        .stdout(stdout.try_clone()?)
        .stderr(stderr.try_clone()?);
    let mut child = GroupChild::background(command)?;
    let deadline = Instant::now() + timeout;
    loop {
        if cancelled.load(Ordering::Relaxed) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        if stdout.metadata()?.len() > output_limit || stderr.metadata()?.len() > diagnostic_limit {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        if child.event(0)?.is_some() {
            let status = child.reap()?;
            return Ok(Captured {
                status,
                stdout: read_limited(stdout, output_limit)?,
                stderr: read_limited(stderr, diagnostic_limit)?,
            });
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        thread::sleep(remaining.min(POLL_INTERVAL));
    }
}
