use crate::ec2::{self, Target};
use crate::locale::Language;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::io::{self, Read};
use std::net::{IpAddr, Ipv6Addr};
use std::os::fd::AsRawFd;
use std::os::unix::fs::FileTypeExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const POLL_INTERVAL: Duration = Duration::from_millis(50);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const HELPER_TIMEOUT: Duration = Duration::from_secs(8);
const GRACE_PERIOD: Duration = Duration::from_millis(750);

#[derive(Clone, Debug)]
pub struct ShellRequest {
    pub target: Target,
    pub mode: ShellMode,
}

#[derive(Clone, Debug)]
pub enum ShellMode {
    Ssm,
    Ssh { destination: String },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TunnelRequest {
    pub target: Target,
    pub local_port: u16,
    pub remote_port: u16,
    pub mode: TunnelMode,
}

impl TunnelRequest {
    pub fn same_route(&self, other: &Self) -> bool {
        self.target.scope == other.target.scope
            && self.target.account == other.target.account
            && self.target.id == other.target.id
            && self.local_port == other.local_port
            && self.remote_port == other.remote_port
            && self.mode == other.mode
    }

    pub fn validate(&self) -> Result<(), ConnectError> {
        check_target(&self.target)?;
        let scope = &self.target.scope;
        if scope.profile.trim().is_empty() || scope.profile.chars().any(char::is_control) {
            return Err(ConnectError::InvalidTarget);
        }
        if !ec2::valid_region(&scope.region) {
            return Err(ConnectError::Identity(ec2::Error::InvalidRegion));
        }
        if self.local_port == 0 || self.remote_port == 0 {
            return Err(ConnectError::InvalidPort);
        }
        match &self.mode {
            TunnelMode::Ssh { destination, .. } if !is_ssh_destination(destination) => {
                Err(ConnectError::InvalidDestination)
            }
            TunnelMode::Ssh { host, .. } | TunnelMode::SsmRemote { host }
                if !is_forward_host(host) =>
            {
                Err(ConnectError::InvalidHost)
            }
            _ => Ok(()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TunnelMode {
    SsmInstance,
    SsmRemote { host: String },
    Ssh { destination: String, host: String },
}

#[derive(Clone, Debug)]
pub struct TunnelView {
    pub id: u64,
    pub request: TunnelRequest,
    pub state: TunnelState,
}

#[derive(Clone, Debug)]
pub enum TunnelState {
    Connecting,
    Open,
    Stopping,
    Closed,
    Failed(ConnectError),
    History,
}

impl TunnelState {
    fn is_restartable(&self) -> bool {
        matches!(self, Self::Closed | Self::History)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectError {
    InvalidTarget,
    InvalidDestination,
    InvalidHost,
    InvalidPort,
    PortInUse,
    AccountChanged,
    Identity(ec2::Error),
    MissingSsh,
    MissingPlugin,
    Cancelled,
    TimedOut,
    SsmAccessDenied,
    SsmTargetUnavailable,
    SsmFailed,
    SshShellFailed,
    SshFailed,
    SshForwardFailed,
    Process,
    RemoteCleanup(CleanupFailure),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CleanupFailure {
    Unverified,
    AccessDenied,
    Credentials,
    AccountChanged,
    TimedOut,
}

impl ConnectError {
    pub fn message(&self, language: Language) -> &'static str {
        match self {
            Self::InvalidTarget => language.text(
                "올바른 EC2 인스턴스와 계정을 선택해 주세요.",
                "Select a valid EC2 instance and account.",
            ),
            Self::InvalidDestination => language.text(
                "SSH 호스트 또는 사용자@호스트를 입력해 주세요.",
                "Enter an SSH host or user@host.",
            ),
            Self::InvalidHost => language.text(
                "포워딩 대상 호스트 이름이나 IP 주소를 입력해 주세요.",
                "Enter a forwarding destination hostname or IP address.",
            ),
            Self::InvalidPort => language.text(
                "1에서 65535 사이의 포트 번호를 입력해 주세요.",
                "Enter port numbers between 1 and 65535.",
            ),
            Self::PortInUse => language.text(
                "로컬 포트가 사용 중입니다.",
                "The local port is already in use.",
            ),
            Self::AccountChanged => language.text(
                "이 프로필의 AWS 계정이 변경되었습니다. EC2 인스턴스를 다시 조회해 주세요.",
                "This profile now resolves to a different AWS account. Refresh the EC2 list.",
            ),
            Self::Identity(error) => error.message(language),
            Self::MissingSsh => language.text(
                "OpenSSH 클라이언트를 설치하고 PATH를 확인해 주세요.",
                "Install the OpenSSH client and make sure ssh is on PATH.",
            ),
            Self::MissingPlugin => language.text(
                "Session Manager 플러그인을 설치하고 PATH를 확인해 주세요.",
                "Install the Session Manager plugin and make sure it is on PATH.",
            ),
            Self::Cancelled => language.text("연결을 취소했습니다.", "The connection was cancelled."),
            Self::TimedOut => language.text("연결 시간이 초과되었습니다.", "The connection timed out."),
            Self::SsmAccessDenied => language.text(
                "Session Manager 세션을 시작할 AWS 권한을 확인해 주세요.",
                "Check your AWS permissions to start a Session Manager session.",
            ),
            Self::SsmTargetUnavailable => language.text(
                "인스턴스가 Session Manager에 연결되어 있는지 확인해 주세요.",
                "Check that the instance is connected to Session Manager.",
            ),
            Self::SsmFailed => language.text(
                "Session Manager 연결이 실패했습니다.",
                "The Session Manager connection failed.",
            ),
            Self::SshShellFailed => language.text("SSH 셸 연결이 실패했습니다.", "The SSH shell connection failed."),
            Self::SshFailed => language.text(
                "SSH 연결이 실패했습니다. 터널은 직접 연결할 수 있는 호스트와 신뢰된 호스트 키가 필요합니다.",
                "SSH failed. Tunnels require a directly reachable host and a trusted host key.",
            ),
            Self::SshForwardFailed => language.text(
                "SSH가 로컬 포워딩을 열 수 없습니다. 로컬 포트와 SSH 설정을 확인해 주세요.",
                "SSH could not open the local forward. Check the local port and SSH settings.",
            ),
            Self::Process => language.text(
                "연결 프로세스를 실행하거나 정리할 수 없습니다.",
                "Could not start or clean up the connection process.",
            ),
            Self::RemoteCleanup(CleanupFailure::Unverified) => language.text(
                "로컬 터널은 닫혔지만 AWS Session Manager 세션 종료를 확인할 수 없습니다.",
                "The local tunnel is closed, but AWS Session Manager session termination could not be verified.",
            ),
            Self::RemoteCleanup(CleanupFailure::AccessDenied) => language.text(
                "로컬 터널은 닫혔습니다. AWS 세션을 종료하려면 이 프로필의 ssm:TerminateSession 권한을 확인해 주세요.",
                "The local tunnel is closed. Check this profile's ssm:TerminateSession permission to end the AWS session.",
            ),
            Self::RemoteCleanup(CleanupFailure::Credentials) => language.text(
                "로컬 터널은 닫혔습니다. AWS 세션을 정리하려면 이 프로필로 다시 인증해 주세요.",
                "The local tunnel is closed. Authenticate this profile again to clean up the AWS session.",
            ),
            Self::RemoteCleanup(CleanupFailure::AccountChanged) => language.text(
                "로컬 터널은 닫혔습니다. 프로필의 AWS 계정이 바뀌어 원래 세션의 종료를 확인할 수 없습니다.",
                "The local tunnel is closed. The profile's AWS account changed, so the original session could not be verified as terminated.",
            ),
            Self::RemoteCleanup(CleanupFailure::TimedOut) => language.text(
                "로컬 터널은 닫혔습니다. AWS 응답 시간이 초과되어 세션 종료를 확인할 수 없습니다.",
                "The local tunnel is closed. AWS did not respond in time to verify session termination.",
            ),
        }
    }
}

pub fn is_ssh_destination(destination: &str) -> bool {
    if let Some((user, host)) = destination.split_once('@') {
        !user.is_empty()
            && !user.starts_with('-')
            && user
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            && is_forward_host(host)
    } else {
        is_forward_host(destination)
    }
}

pub fn is_forward_host(host: &str) -> bool {
    if host.parse::<IpAddr>().is_ok() {
        return true;
    }
    if let Some(ip) = host.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        return ip.parse::<Ipv6Addr>().is_ok();
    }
    let host = host.strip_suffix('.').unwrap_or(host);
    !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        })
}

fn unbracket(host: &str) -> &str {
    host.strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host)
}

fn ssh_destination(destination: &str) -> String {
    if let Some((user, host)) = destination.split_once('@') {
        format!("{user}@{}", unbracket(host))
    } else {
        unbracket(destination).to_owned()
    }
}

fn check_target(target: &Target) -> Result<(), ConnectError> {
    let valid_id = target.id.strip_prefix("i-").is_some_and(|id| {
        matches!(id.len(), 8 | 17)
            && id
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    });
    if !valid_id
        || target.account.len() != 12
        || !target.account.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(ConnectError::InvalidTarget);
    }
    Ok(())
}

fn check_account(target: &Target, cancelled: &AtomicBool) -> Result<(), ConnectError> {
    let account = ec2::account(&target.scope, cancelled).map_err(|error| match error {
        ec2::Error::Cancelled => ConnectError::Cancelled,
        error => ConnectError::Identity(error),
    })?;
    if account != target.account {
        return Err(ConnectError::AccountChanged);
    }
    Ok(())
}

fn check_cancelled(cancelled: &AtomicBool) -> Result<(), ConnectError> {
    if cancelled.load(Ordering::Relaxed) {
        Err(ConnectError::Cancelled)
    } else {
        Ok(())
    }
}

fn ssm_preflight(target: &Target, cancelled: &AtomicBool) -> Result<(), ConnectError> {
    check_cancelled(cancelled)?;
    let status = run_helper(
        Command::new("session-manager-plugin").arg("--version"),
        HELPER_TIMEOUT,
        cancelled,
        ConnectError::MissingPlugin,
    )?;
    if !status.success() {
        return Err(ConnectError::MissingPlugin);
    }
    check_account(target, cancelled)
}

fn start_ssm(target: &Target) -> Command {
    let mut command = ec2::command(&target.scope);
    command.args(["ssm", "start-session", "--target", target.id.as_str()]);
    command
}

fn ssm_forward(request: &TunnelRequest, host: Option<&str>) -> Command {
    let mut parameters = json!({
        "portNumber": [request.remote_port.to_string()],
        "localPortNumber": [request.local_port.to_string()],
    });
    let document = if let Some(host) = host {
        parameters["host"] = json!([unbracket(host)]);
        "AWS-StartPortForwardingSessionToRemoteHost"
    } else {
        "AWS-StartPortForwardingSession"
    };
    let mut command = start_ssm(&request.target);
    command
        .args(["--document-name", document, "--parameters"])
        .arg(parameters.to_string());
    command
}

pub fn run_shell(request: &ShellRequest, cancelled: &AtomicBool) -> Result<(), ConnectError> {
    check_target(&request.target)?;
    check_cancelled(cancelled)?;
    let (mut command, missing, failed) = match &request.mode {
        ShellMode::Ssm => {
            ssm_preflight(&request.target, cancelled)?;
            (
                start_ssm(&request.target),
                ConnectError::Identity(ec2::Error::MissingCli),
                ConnectError::SsmFailed,
            )
        }
        ShellMode::Ssh { destination } => {
            if !is_ssh_destination(destination) {
                return Err(ConnectError::InvalidDestination);
            }
            let mut command = Command::new("ssh");
            command
                .args([
                    "-t",
                    "-o",
                    "ForkAfterAuthentication=no",
                    "-o",
                    "ControlMaster=no",
                    "-o",
                    "ControlPersist=no",
                    "-o",
                    "ControlPath=none",
                    "--",
                ])
                .arg(ssh_destination(destination));
            (
                command,
                ConnectError::MissingSsh,
                ConnectError::SshShellFailed,
            )
        }
    };

    check_cancelled(cancelled)?;
    let _terminal = ForegroundTerminal::save().map_err(|_| ConnectError::Process)?;
    // SAFETY: The closure only calls async-signal-safe POSIX functions. It puts
    // the client in charge of the existing tty before the client can read it.
    unsafe {
        command.pre_exec(|| {
            if libc::setpgid(0, 0) == -1 {
                return Err(io::Error::last_os_error());
            }
            set_foreground_group(libc::getpid())
        });
    }
    let mut process = GroupChild::spawn(&mut command, missing)?;
    loop {
        if check_cancelled(cancelled).is_err() {
            process.stop(libc::SIGINT)?;
            return Err(ConnectError::Cancelled);
        }
        match process.event(libc::WSTOPPED)? {
            Some(libc::CLD_STOPPED) => {
                // Restore the application's tty when a foreground client is suspended.
                process.stop(libc::SIGTERM)?;
                return Err(ConnectError::Cancelled);
            }
            Some(_) => {
                let status = process.reap()?;
                if status.success() {
                    return Ok(());
                }
                if status.signal() == Some(libc::SIGINT) || status.code() == Some(130) {
                    return Err(ConnectError::Cancelled);
                }
                return Err(failed);
            }
            None => thread::sleep(POLL_INTERVAL),
        }
    }
}

struct ForegroundTerminal {
    group: libc::pid_t,
    settings: libc::termios,
}

impl ForegroundTerminal {
    fn save() -> io::Result<Self> {
        // SAFETY: tcgetattr initializes settings on success. The inherited stdin
        // is the foreground terminal whenever the application can start a shell.
        unsafe {
            let group = libc::tcgetpgrp(libc::STDIN_FILENO);
            let mut settings = std::mem::MaybeUninit::uninit();
            if group == -1 || libc::tcgetattr(libc::STDIN_FILENO, settings.as_mut_ptr()) == -1 {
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
        let _ = set_foreground_group(self.group);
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

struct GroupChild {
    child: Child,
    owned: bool,
}

impl GroupChild {
    fn spawn(command: &mut Command, missing: ConnectError) -> Result<Self, ConnectError> {
        let child = command.spawn().map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                missing
            } else {
                ConnectError::Process
            }
        })?;
        Ok(Self { child, owned: true })
    }

    fn background(command: &mut Command, missing: ConnectError) -> Result<Self, ConnectError> {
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
        Self::spawn(command, missing)
    }

    fn event(&mut self, options: libc::c_int) -> Result<Option<libc::c_int>, ConnectError> {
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
            return Err(ConnectError::Process);
        }
    }

    fn signal(&mut self, signal: libc::c_int) -> Result<(), ConnectError> {
        if !self.owned {
            return Ok(());
        }
        let group = self.child.id() as libc::pid_t;
        // SAFETY: While the unreaped child is owned, its group ID cannot
        // have been reassigned to an unrelated process group.
        if unsafe { libc::kill(-group, signal) } == 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error().raw_os_error();
        if error == Some(libc::ESRCH) {
            return Ok(());
        }
        // macOS returns EPERM for a group containing only zombies.
        #[cfg(target_os = "macos")]
        if error == Some(libc::EPERM) && self.event(0)?.is_some() {
            return Ok(());
        }
        Err(ConnectError::Process)
    }

    fn stop(&mut self, signal: libc::c_int) -> Result<ExitStatus, ConnectError> {
        self.signal(signal)?;
        let deadline = Instant::now() + GRACE_PERIOD;
        while Instant::now() < deadline && self.event(0)?.is_none() {
            thread::sleep(POLL_INTERVAL);
        }
        self.reap()
    }

    fn reap(&mut self) -> Result<ExitStatus, ConnectError> {
        let signalled = self.signal(libc::SIGKILL);
        if signalled.is_err() && self.owned {
            self.child.kill().map_err(|_| ConnectError::Process)?;
        }
        let status = self.child.wait().map_err(|_| ConnectError::Process);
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

fn run_helper(
    command: &mut Command,
    timeout: Duration,
    cancelled: &AtomicBool,
    missing: ConnectError,
) -> Result<ExitStatus, ConnectError> {
    check_cancelled(cancelled)?;
    let deadline = Instant::now() + timeout;
    let mut child =
        GroupChild::background(command.stdout(Stdio::null()).stderr(Stdio::null()), missing)?;
    loop {
        check_cancelled(cancelled)?;
        if child.event(0)?.is_some() {
            return child.reap();
        }
        if Instant::now() >= deadline {
            return Err(ConnectError::TimedOut);
        }
        thread::sleep(POLL_INTERVAL);
    }
}

fn ssh_master(destination: &str, socket: &Path) -> Command {
    let mut command = Command::new("ssh");
    command
        .env("SSH_ASKPASS_REQUIRE", "never")
        .env_remove("DISPLAY")
        .env_remove("SSH_ASKPASS")
        .args([
            "-N",
            "-T",
            "-M",
            "-o",
            "BatchMode=yes",
            "-o",
            "StrictHostKeyChecking=yes",
            "-o",
            "ClearAllForwardings=yes",
            "-o",
            "ControlPersist=no",
            "-o",
            "ForkAfterAuthentication=no",
            "-o",
            "ForwardAgent=no",
            "-o",
            "ForwardX11=no",
            "-o",
            "PermitLocalCommand=no",
            "-o",
            "Tunnel=no",
            "-o",
            "GatewayPorts=no",
            "-o",
            "ProxyCommand=none",
            "-o",
            "ProxyJump=none",
            "-o",
            "KnownHostsCommand=none",
            "-o",
            "VerifyHostKeyDNS=no",
            "-o",
            "UpdateHostKeys=no",
            "-o",
            "ServerAliveInterval=15",
            "-o",
            "ServerAliveCountMax=3",
            "-o",
            "ConnectTimeout=15",
            "-S",
        ])
        .arg(socket)
        .arg("--")
        .arg(ssh_destination(destination));
    command
}

fn ssh_forward(request: &TunnelRequest, host: &str, socket: &Path) -> Command {
    let host = unbracket(host);
    let ssh_host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    let forward = format!(
        "127.0.0.1:{}:{ssh_host}:{}",
        request.local_port, request.remote_port
    );
    let mut command = Command::new("ssh");
    command.args(["-F", "/dev/null", "-S"]).arg(socket).args([
        "-O",
        "forward",
        "-L",
        forward.as_str(),
        "--",
        "localhost",
    ]);
    command
}

fn watch_ssh(
    request: &TunnelRequest,
    destination: &str,
    host: &str,
    cancelled: &AtomicBool,
    update: &dyn Fn(Update),
) -> Result<(), ConnectError> {
    check_cancelled(cancelled)?;
    // A short private path leaves space for the suffix OpenSSH appends while
    // creating the control socket, including on macOS.
    let directory = tempfile::Builder::new()
        .prefix("awsctl-")
        .tempdir_in("/tmp")
        .map_err(|_| ConnectError::Process)?;
    let socket = directory.path().join("s");
    let mut command = ssh_master(destination, &socket);
    command.stdout(Stdio::null()).stderr(Stdio::null());
    let mut master = GroupChild::background(&mut command, ConnectError::MissingSsh)?;
    let result = (|| {
        let deadline = Instant::now() + CONNECT_TIMEOUT;
        loop {
            check_cancelled(cancelled)?;
            if master.event(0)?.is_some() {
                return Err(ConnectError::SshFailed);
            }
            if socket
                .symlink_metadata()
                .is_ok_and(|file| file.file_type().is_socket())
            {
                break;
            }
            if Instant::now() >= deadline {
                return Err(ConnectError::TimedOut);
            }
            thread::sleep(POLL_INTERVAL);
        }
        // OpenSSH's private mux server acknowledges success only after its own
        // local listener binds. No TCP connection to the forwarded port is made.
        let status = run_helper(
            &mut ssh_forward(request, host, &socket),
            HELPER_TIMEOUT,
            cancelled,
            ConnectError::MissingSsh,
        )?;
        if !status.success() {
            return Err(ConnectError::SshForwardFailed);
        }
        check_cancelled(cancelled)?;
        if master.event(0)?.is_some() {
            return Err(ConnectError::SshFailed);
        }
        update(Update::Opened);
        loop {
            check_cancelled(cancelled)?;
            if master.event(0)?.is_some() {
                return Err(ConnectError::SshFailed);
            }
            thread::sleep(POLL_INTERVAL);
        }
    })();
    update(Update::Closing);
    master.stop(libc::SIGTERM)?;
    result
}

// Keep only partial lines from a bounded number of nonblocking reads per poll.
struct Lines<R> {
    reader: R,
    pending: Vec<u8>,
    discard: bool,
}

impl<R: Read + AsRawFd> Lines<R> {
    fn new(reader: R) -> Result<Self, ConnectError> {
        let fd = reader.as_raw_fd();
        // SAFETY: The live descriptor is privately owned by this reader.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if flags == -1 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } == -1
        {
            return Err(ConnectError::Process);
        }
        Ok(Self {
            reader,
            pending: Vec::new(),
            discard: false,
        })
    }

    fn drain(&mut self, mut line: impl FnMut(&str)) -> Result<(), ConnectError> {
        let mut buffer = [0; 4096];
        for _ in 0..16 {
            let length = match self.reader.read(&mut buffer) {
                Ok(0) => {
                    self.finish(&mut line);
                    return Ok(());
                }
                Ok(length) => length,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return Err(ConnectError::Process),
            };
            for &byte in &buffer[..length] {
                if byte == b'\n' {
                    self.finish(&mut line);
                } else if !self.discard {
                    if self.pending.len() == 2048 {
                        self.discard = true;
                    } else {
                        self.pending.push(byte);
                    }
                }
            }
        }
        Ok(())
    }

    fn finish(&mut self, line: &mut impl FnMut(&str)) {
        if !self.discard
            && !self.pending.is_empty()
            && let Ok(text) = std::str::from_utf8(&self.pending)
        {
            line(text.trim_end_matches('\r'));
        }
        self.pending.clear();
        self.discard = false;
    }
}

#[derive(Default)]
struct SsmOutput {
    session: Option<String>,
    open: bool,
    error: Option<ConnectError>,
}

impl SsmOutput {
    fn stdout(&mut self, line: &str, port: u16) {
        if let Some(id) = line.strip_prefix("Starting session with SessionId: ") {
            self.record_id(id);
        } else if let Some((number, id)) = line
            .strip_prefix("Port ")
            .and_then(|line| line.split_once(" opened for sessionId "))
            && number.parse::<u16>() == Ok(port)
            && let Some(id) = id.strip_suffix('.')
        {
            self.open |= self.record_id(id);
        }
    }

    fn record_id(&mut self, id: &str) -> bool {
        if !(1..=96).contains(&id.len())
            || !id.as_bytes()[0].is_ascii_alphanumeric()
            || !id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"_.:@+=,-".contains(&byte))
        {
            return false;
        }
        match &self.session {
            Some(session) => session == id,
            None => {
                self.session = Some(id.to_owned());
                true
            }
        }
    }

    fn stderr(&mut self, line: &str) {
        if line.contains("(TargetNotConnected)") {
            self.error = Some(ConnectError::SsmTargetUnavailable);
        } else if line.contains("(AccessDeniedException)") || line.contains("(AccessDenied)") {
            self.error = Some(ConnectError::SsmAccessDenied);
        } else if line.contains("address already in use") {
            self.error = Some(ConnectError::PortInUse);
        } else if line.contains("SessionManagerPlugin is not found") {
            self.error = Some(ConnectError::MissingPlugin);
        }
    }
}

fn terminate_ssm(target: &Target, session: &str) -> Result<(), ConnectError> {
    let uncancelled = AtomicBool::new(false);
    check_account(target, &uncancelled).map_err(|error| {
        ConnectError::RemoteCleanup(match error {
            ConnectError::AccountChanged => CleanupFailure::AccountChanged,
            ConnectError::Identity(ec2::Error::Credentials) => CleanupFailure::Credentials,
            ConnectError::Identity(ec2::Error::TimedOut) => CleanupFailure::TimedOut,
            _ => CleanupFailure::Unverified,
        })
    })?;
    ec2::terminate_session(&target.scope, session, &uncancelled, HELPER_TIMEOUT).map_err(|error| {
        ConnectError::RemoteCleanup(match error {
            ec2::Error::AccessDenied => CleanupFailure::AccessDenied,
            ec2::Error::Credentials => CleanupFailure::Credentials,
            ec2::Error::TimedOut => CleanupFailure::TimedOut,
            _ => CleanupFailure::Unverified,
        })
    })
}

fn watch_ssm(
    command: &mut Command,
    port: u16,
    cancelled: &AtomicBool,
    update: &dyn Fn(Update),
    terminate: impl FnOnce(&str) -> Result<(), ConnectError>,
) -> Result<(), ConnectError> {
    check_cancelled(cancelled)?;
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child =
        GroupChild::background(command, ConnectError::Identity(ec2::Error::MissingCli))?;
    let mut output = SsmOutput::default();
    let result = (|| {
        let mut stdout = Lines::new(child.child.stdout.take().ok_or(ConnectError::Process)?)?;
        let mut stderr = Lines::new(child.child.stderr.take().ok_or(ConnectError::Process)?)?;
        let deadline = Instant::now() + CONNECT_TIMEOUT;
        let mut opened = false;
        let mut result = (|| {
            loop {
                stdout.drain(|line| output.stdout(line, port))?;
                stderr.drain(|line| output.stderr(line))?;
                check_cancelled(cancelled)?;
                if child.event(0)?.is_some() {
                    let status = child.reap()?;
                    stdout.drain(|line| output.stdout(line, port))?;
                    stderr.drain(|line| output.stderr(line))?;
                    return if status.success() && opened {
                        Ok(())
                    } else {
                        Err(output.error.clone().unwrap_or(ConnectError::SsmFailed))
                    };
                }
                if output.open && !opened {
                    opened = true;
                    update(Update::Opened);
                } else if !opened && Instant::now() >= deadline {
                    return Err(output.error.clone().unwrap_or(ConnectError::TimedOut));
                }
                thread::sleep(POLL_INTERVAL);
            }
        })();

        update(Update::Closing);
        if child.owned {
            // Give the in-flight AWS request a chance to publish its session ID
            // before interrupting it. Otherwise a successful response racing
            // with cancellation may leave no ID available for explicit cleanup.
            if result == Err(ConnectError::Cancelled) && output.session.is_none() {
                let deadline = Instant::now() + GRACE_PERIOD;
                while output.session.is_none() && Instant::now() < deadline {
                    let _ = stdout.drain(|line| output.stdout(line, port));
                    let _ = stderr.drain(|line| output.stderr(line));
                    if !matches!(child.event(0), Ok(None)) {
                        break;
                    }
                    thread::sleep(POLL_INTERVAL);
                }
            }
            // The CLI ignores interactive signals while the plugin runs and
            // the plugin can send its terminate flag before we force local exit.
            let stop = child.stop(libc::SIGINT);
            let _ = stdout.drain(|line| output.stdout(line, port));
            let _ = stderr.drain(|line| output.stderr(line));
            if let Err(error) = stop {
                result = Err(error);
            }
        }
        result
    })();
    drop(child);

    if let Some(session) = output.session {
        terminate(&session)?;
    } else if !matches!(
        output.error,
        Some(
            ConnectError::SsmAccessDenied
                | ConnectError::SsmTargetUnavailable
                | ConnectError::MissingPlugin
        )
    ) {
        // The AWS API can create the session before the CLI starts the plugin
        // and prints the ID. Never report remote cleanup as confirmed without it.
        return Err(ConnectError::RemoteCleanup(CleanupFailure::Unverified));
    }
    result
}

enum Update {
    Opened,
    Closing,
}

struct TunnelWorker {
    cancelled: Arc<AtomicBool>,
    handle: JoinHandle<Result<(), ConnectError>>,
}

pub struct TunnelManager {
    views: Vec<TunnelView>,
    workers: HashMap<u64, TunnelWorker>,
    update_sender: mpsc::Sender<(u64, Update)>,
    updates: mpsc::Receiver<(u64, Update)>,
    opened: Vec<TunnelRequest>,
    next_id: u64,
}

impl Default for TunnelManager {
    fn default() -> Self {
        let (update_sender, updates) = mpsc::channel();
        Self {
            views: Vec::new(),
            workers: HashMap::new(),
            update_sender,
            updates,
            opened: Vec::new(),
            next_id: 0,
        }
    }
}

impl TunnelManager {
    /// Adds saved requests in newest-first order without starting workers.
    pub fn restore_history(&mut self, requests: Vec<TunnelRequest>) {
        for request in requests {
            if request.validate().is_err()
                || self
                    .views
                    .iter()
                    .any(|view| view.state.is_restartable() && view.request.same_route(&request))
            {
                continue;
            }
            let Some(id) = self.next_id.checked_add(1) else {
                break;
            };
            self.next_id = id;
            self.views.push(TunnelView {
                id,
                request,
                state: TunnelState::History,
            });
        }
    }

    /// Drains readiness notifications collected by polling or shutdown, oldest first.
    pub fn take_opened(&mut self) -> Vec<TunnelRequest> {
        std::mem::take(&mut self.opened)
    }

    pub fn start(&mut self, request: TunnelRequest) -> Result<(), ConnectError> {
        self.start_worker(request, |request, cancelled, update| match &request.mode {
            TunnelMode::SsmInstance | TunnelMode::SsmRemote { .. } => {
                ssm_preflight(&request.target, cancelled)?;
                let host = match &request.mode {
                    TunnelMode::SsmRemote { host } => Some(host.as_str()),
                    _ => None,
                };
                watch_ssm(
                    &mut ssm_forward(request, host),
                    request.local_port,
                    cancelled,
                    update,
                    |session| terminate_ssm(&request.target, session),
                )
            }
            TunnelMode::Ssh { destination, host } => {
                watch_ssh(request, destination, host, cancelled, update)
            }
        })
    }

    fn start_worker(
        &mut self,
        request: TunnelRequest,
        run: impl FnOnce(&TunnelRequest, &AtomicBool, &dyn Fn(Update)) -> Result<(), ConnectError>
        + Send
        + 'static,
    ) -> Result<(), ConnectError> {
        request.validate()?;
        self.poll();
        if self.views.iter().any(|view| {
            self.workers.contains_key(&view.id) && view.request.local_port == request.local_port
        }) {
            return Err(ConnectError::PortInUse);
        }
        let id = self.next_id.checked_add(1).ok_or(ConnectError::Process)?;
        let worker_request = request.clone();
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_cancelled = Arc::clone(&cancelled);
        let sender = self.update_sender.clone();
        let handle = thread::Builder::new()
            .name("awsctl-tunnel".to_owned())
            .spawn(move || {
                run(&worker_request, &worker_cancelled, &|event| {
                    let _ = sender.send((id, event));
                })
            })
            .map_err(|_| ConnectError::Process)?;
        self.next_id = id;
        self.workers.insert(id, TunnelWorker { cancelled, handle });
        let index = self
            .views
            .iter()
            .position(|view| matches!(view.state, TunnelState::History))
            .unwrap_or(self.views.len());
        self.views.insert(
            index,
            TunnelView {
                id,
                request,
                state: TunnelState::Connecting,
            },
        );
        Ok(())
    }

    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        let mut closed = Vec::new();
        for view in &mut self.views {
            if self
                .workers
                .get(&view.id)
                .is_some_and(|worker| worker.handle.is_finished())
                && let Some(worker) = self.workers.remove(&view.id)
            {
                view.state = finished(worker).map_or(TunnelState::Closed, TunnelState::Failed);
                if matches!(view.state, TunnelState::Closed) {
                    closed.push(view.id);
                }
                changed = true;
            }
        }
        let changed = self.poll_updates() || changed;
        for id in closed {
            let Some(index) = self.views.iter().position(|view| view.id == id) else {
                continue;
            };
            let request = &self.views[index].request;
            // A worker that opened has already replaced any previous row for this route.
            if self.views.iter().any(|view| {
                view.id != id && view.state.is_restartable() && view.request.same_route(request)
            }) {
                self.views.remove(index);
            }
        }
        changed
    }

    fn poll_updates(&mut self) -> bool {
        let mut changed = false;
        for (id, event) in self.updates.try_iter() {
            let Some(view) = self.views.iter_mut().find(|view| view.id == id) else {
                continue;
            };
            match event {
                Update::Opened => {
                    if matches!(view.state, TunnelState::Connecting) {
                        view.state = TunnelState::Open;
                    }
                    let request = view.request.clone();
                    self.views.retain(|view| {
                        view.id == id
                            || !view.state.is_restartable()
                            || !view.request.same_route(&request)
                    });
                    self.opened.push(request);
                    changed = true;
                }
                Update::Closing
                    if matches!(view.state, TunnelState::Connecting | TunnelState::Open) =>
                {
                    view.state = TunnelState::Stopping;
                    changed = true;
                }
                Update::Closing => {}
            }
        }
        changed
    }

    pub fn items(&self) -> &[TunnelView] {
        &self.views
    }

    pub fn has_active(&self) -> bool {
        !self.workers.is_empty()
    }

    pub fn stop(&mut self, id: u64) {
        if let Some(worker) = self.workers.get(&id) {
            worker.cancelled.store(true, Ordering::Relaxed);
            if let Some(view) = self.views.iter_mut().find(|view| view.id == id) {
                view.state = TunnelState::Stopping;
            }
        }
    }

    pub fn shutdown(&mut self) -> Vec<ConnectError> {
        for worker in self.workers.values() {
            worker.cancelled.store(true, Ordering::Relaxed);
        }
        let mut errors = Vec::new();
        for view in &mut self.views {
            if let Some(worker) = self.workers.remove(&view.id) {
                view.state = if let Some(error) = finished(worker) {
                    errors.push(error.clone());
                    TunnelState::Failed(error)
                } else {
                    TunnelState::Closed
                };
            } else if let TunnelState::Failed(error @ ConnectError::RemoteCleanup(_)) = &view.state
            {
                errors.push(error.clone());
            }
        }
        self.poll_updates();
        errors
    }
}

fn finished(worker: TunnelWorker) -> Option<ConnectError> {
    match worker.handle.join() {
        Ok(Ok(()) | Err(ConnectError::Cancelled)) => None,
        Ok(Err(error)) => Some(error),
        Err(_) => Some(ConnectError::Process),
    }
}

impl Drop for TunnelManager {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ec2::Scope;

    fn request(port: u16) -> TunnelRequest {
        TunnelRequest {
            target: Target {
                scope: Scope {
                    profile: "fixture profile".into(),
                    region: "ap-northeast-2".into(),
                },
                account: "123456789012".into(),
                id: "i-0123456789abcdef0".into(),
                name: "fixture".into(),
            },
            local_port: port,
            remote_port: 5432,
            mode: TunnelMode::SsmInstance,
        }
    }

    fn args(command: &Command) -> Vec<&str> {
        command
            .get_args()
            .map(|value| value.to_str().unwrap())
            .collect()
    }

    fn until(mut condition: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !condition() {
            assert!(Instant::now() < deadline, "timed out waiting for fixture");
            thread::sleep(POLL_INTERVAL);
        }
    }

    #[test]
    fn connection_arguments_pin_scope_and_validate_addresses() {
        for host in ["db.local", "a_b", "db.local.", "192.0.2.1", "::1", "[::1]"] {
            assert!(is_forward_host(host));
        }
        for destination in [
            "-f",
            "user@-g",
            "user@host -f",
            "a@b@c",
            "a\nb",
            "host%h",
            "ssh://host",
            "host:22",
            "/tmp/a",
        ] {
            assert!(!is_ssh_destination(destination), "{destination}");
        }
        assert!(is_ssh_destination("ec2-user@[::1]"));
        assert_eq!(ssh_destination("ec2-user@[::1]"), "ec2-user@::1");

        let ssm = ssm_forward(&request(10432), Some("db.local"));
        let arguments = args(&ssm);
        assert!(arguments.contains(&"--profile=fixture profile"));
        assert!(arguments.contains(&"--region=ap-northeast-2"));
        assert!(
            arguments
                .windows(2)
                .any(|pair| pair == ["--target", "i-0123456789abcdef0"])
        );
        assert!(arguments.contains(&"AWS-StartPortForwardingSessionToRemoteHost"));
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(arguments.last().unwrap()).unwrap(),
            json!({"host": ["db.local"], "portNumber": ["5432"], "localPortNumber": ["10432"]}),
        );
        assert!(
            args(&ssm_forward(&request(10432), None)).contains(&"AWS-StartPortForwardingSession")
        );

        let socket = Path::new("/tmp/awsctl-test/s");
        let master = ssh_master("fixture-alias", socket);
        for option in [
            "ClearAllForwardings=yes",
            "BatchMode=yes",
            "StrictHostKeyChecking=yes",
            "ControlPersist=no",
            "ForkAfterAuthentication=no",
            "ProxyCommand=none",
            "ProxyJump=none",
        ] {
            assert!(args(&master).contains(&option));
        }
        assert_eq!(args(&master).last().copied(), Some("fixture-alias"));
        assert_eq!(
            args(&ssh_forward(&request(10432), "::1", socket)),
            [
                "-F",
                "/dev/null",
                "-S",
                "/tmp/awsctl-test/s",
                "-O",
                "forward",
                "-L",
                "127.0.0.1:10432:[::1]:5432",
                "--",
                "localhost"
            ]
        );
    }

    #[test]
    fn ssm_readiness_uses_exact_port_and_owned_session_id() {
        let mut output = SsmOutput::default();
        output.stdout(
            "Starting session with SessionId: user@example.com-id",
            10432,
        );
        assert_eq!(output.session.as_deref(), Some("user@example.com-id"));
        for line in [
            "Port 10433 opened for sessionId user@example.com-id.",
            "Port 10432 opened for sessionId unrelated-id.",
            "prefix Port 10432 opened for sessionId user@example.com-id.",
            "Port 10432 opened for sessionId user@example.com-id. trailing",
            "Port 10432 opened for sessionId user@example.com-id",
        ] {
            output.stdout(line, 10432);
            assert!(!output.open, "{line}");
        }
        output.stdout(
            "Port 10432 opened for sessionId user@example.com-id.",
            10432,
        );
        assert!(output.open);
    }

    #[test]
    fn reaping_a_finished_group_leader_closes_descendant_pipes() {
        let mut leader = GroupChild::background(
            Command::new("/bin/sh")
                .args(["-c", "sleep 30 &"])
                .stdout(Stdio::piped()),
            ConnectError::Process,
        )
        .unwrap();
        let mut output = Lines::new(leader.child.stdout.take().unwrap()).unwrap();
        until(|| leader.event(0).unwrap().is_some());
        assert_eq!(
            output.reader.read(&mut [0]).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert!(leader.reap().unwrap().success());
        until(|| matches!(output.reader.read(&mut [0]), Ok(0)));
    }

    #[test]
    fn independent_tunnels_stop_and_reap_without_a_tcp_probe() {
        let mut manager = TunnelManager::default();
        let (cleaned, terminated) = mpsc::channel();
        for (port, id) in [(10432, "fixture-first"), (10433, "fixture-second")] {
            let cleaned = cleaned.clone();
            manager.start_worker(request(port), move |request, cancelled, update| {
                let mut command = Command::new("/bin/sh");
                command.args([
                    "-c",
                    "trap 'exit 0' INT TERM; printf 'Starting session with SessionId: %s\nPort %s opened for sessionId %s.\n' \"$1\" \"$2\" \"$1\"; while :; do sleep 1; done",
                    "fixture",
                    id,
                    &request.local_port.to_string(),
                ]);
                watch_ssm(&mut command, request.local_port, cancelled, update, |session| {
                    let _ = cleaned.send(session.to_owned());
                    Ok(())
                })
            }).unwrap();
        }
        until(|| {
            manager.poll();
            manager
                .items()
                .iter()
                .all(|view| matches!(view.state, TunnelState::Open))
        });
        assert_eq!(
            manager.start_worker(request(10433), |_, _, _| panic!("duplicate port launched")),
            Err(ConnectError::PortInUse),
        );
        manager.stop(manager.items()[0].id);
        until(|| {
            manager.poll();
            matches!(manager.items()[0].state, TunnelState::Closed)
        });
        assert!(manager.has_active());
        assert!(matches!(manager.items()[1].state, TunnelState::Open));
        assert_eq!(terminated.try_recv().unwrap(), "fixture-first");
        assert!(manager.shutdown().is_empty());
        assert!(matches!(manager.items()[1].state, TunnelState::Closed));
        assert_eq!(terminated.try_recv().unwrap(), "fixture-second");
        assert!(!manager.has_active());
    }

    #[test]
    fn restored_tunnels_are_inert_and_do_not_reserve_ports() {
        let mut manager = TunnelManager::default();
        let mut renamed = request(10433);
        renamed.target.name = "renamed instance".into();
        manager.restore_history(vec![request(10433), request(0), renamed, request(10432)]);

        let ports: Vec<_> = manager
            .items()
            .iter()
            .map(|view| view.request.local_port)
            .collect();
        assert_eq!(ports, [10433, 10432]);
        assert_ne!(manager.items()[0].id, manager.items()[1].id);
        manager.stop(manager.items()[0].id);
        assert!(!manager.has_active());
        assert!(!manager.poll());
        assert!(manager.shutdown().is_empty());
        assert!(manager.take_opened().is_empty());
        assert!(
            manager
                .items()
                .iter()
                .all(|view| matches!(view.state, TunnelState::History))
        );

        manager
            .start_worker(request(10433), |_, _, _| Err(ConnectError::SsmFailed))
            .unwrap();
        until(|| {
            manager.poll();
            !manager.has_active()
        });
        assert!(matches!(
            manager.items()[0].state,
            TunnelState::Failed(ConnectError::SsmFailed)
        ));
        assert!(matches!(manager.items()[1].state, TunnelState::History));
        assert!(manager.take_opened().is_empty());
    }

    #[test]
    fn reopening_a_saved_route_removes_its_history_row_after_readiness() {
        let mut manager = TunnelManager::default();
        manager.restore_history(vec![request(10433), request(10432)]);

        let (ready, wait_for_ready) = mpsc::channel();
        let mut renamed = request(10432);
        renamed.target.name = "renamed instance".into();
        manager
            .start_worker(renamed, move |_, _, update| {
                wait_for_ready.recv().unwrap();
                update(Update::Opened);
                Ok(())
            })
            .unwrap();
        assert!(matches!(manager.items()[0].state, TunnelState::Connecting));
        assert!(matches!(manager.items()[2].state, TunnelState::History));
        assert!(manager.take_opened().is_empty());

        ready.send(()).unwrap();
        until(|| {
            manager.poll();
            !manager.has_active()
        });
        assert_eq!(manager.items().len(), 2);
        assert!(matches!(manager.items()[0].state, TunnelState::Closed));
        assert!(matches!(manager.items()[1].state, TunnelState::History));
        assert_eq!(manager.items()[1].request.local_port, 10433);
        let opened = manager.take_opened();
        assert_eq!(opened.len(), 1);
        assert!(opened[0].same_route(&request(10432)));
        assert_eq!(opened[0].target.name, "renamed instance");
        assert!(manager.take_opened().is_empty());
    }

    #[test]
    fn tunnel_history_keeps_the_latest_closed_row_for_each_route() {
        let mut manager = TunnelManager::default();
        let mut alternate = request(10432);
        alternate.remote_port = 5433;
        manager.restore_history(vec![alternate.clone()]);

        for name in ["first", "second", "third"] {
            let mut route = request(10432);
            route.target.name = name.into();
            manager
                .start_worker(route, |_, _, update| {
                    update(Update::Opened);
                    Ok(())
                })
                .unwrap();
            until(|| {
                manager.poll();
                !manager.has_active()
            });

            let [latest, other] = manager.items() else {
                panic!("expected one row per route: {:?}", manager.items());
            };
            assert!(matches!(latest.state, TunnelState::Closed));
            assert_eq!(latest.request.target.name, name);
            assert!(other.request.same_route(&alternate));
            assert!(matches!(other.state, TunnelState::History));
        }
    }

    #[test]
    fn tunnel_history_keeps_the_previous_row_when_reopening_is_cancelled() {
        let mut manager = TunnelManager::default();
        manager.restore_history(vec![request(10432)]);
        let saved_id = manager.items()[0].id;

        manager
            .start_worker(request(10432), |_, _, _| Err(ConnectError::Cancelled))
            .unwrap();
        until(|| {
            manager.poll();
            !manager.has_active()
        });

        let [saved] = manager.items() else {
            panic!(
                "expected only the original history row: {:?}",
                manager.items()
            );
        };
        assert_eq!(saved.id, saved_id);
        assert!(matches!(saved.state, TunnelState::History));
        assert!(manager.take_opened().is_empty());
    }

    #[test]
    fn shutdown_collects_unpolled_readiness_in_worker_event_order() {
        let mut manager = TunnelManager::default();
        let (second_opened, allow_first) = mpsc::channel();
        manager
            .start_worker(request(10432), move |_, _, update| {
                allow_first.recv().unwrap();
                update(Update::Opened);
                Ok(())
            })
            .unwrap();
        manager
            .start_worker(request(10433), move |_, _, update| {
                update(Update::Opened);
                second_opened.send(()).unwrap();
                Ok(())
            })
            .unwrap();
        assert!(manager.shutdown().is_empty());
        let ports: Vec<_> = manager
            .take_opened()
            .iter()
            .map(|request| request.local_port)
            .collect();
        assert_eq!(ports, [10433, 10432]);
        assert!(!manager.has_active());
    }

    #[test]
    fn reports_remote_cleanup_failure_after_a_failed_local_start() {
        let result = watch_ssm(
            Command::new("/bin/sh").args([
                "-c",
                "printf 'Starting session with SessionId: fixture-failed\n'; exit 1",
            ]),
            10432,
            &AtomicBool::new(false),
            &|_| {},
            |session| {
                assert_eq!(session, "fixture-failed");
                Err(ConnectError::RemoteCleanup(CleanupFailure::Unverified))
            },
        );
        assert_eq!(
            result,
            Err(ConnectError::RemoteCleanup(CleanupFailure::Unverified))
        );
    }

    #[test]
    fn shutdown_reports_cleanup_permission_failure_after_polling() {
        let mut manager = TunnelManager::default();
        let denied = ConnectError::RemoteCleanup(CleanupFailure::AccessDenied);
        let error = denied.clone();
        manager
            .start_worker(request(10432), |_, _, _| Err(error))
            .unwrap();
        until(|| {
            manager.poll();
            !manager.has_active()
        });
        assert_eq!(manager.shutdown(), [denied]);
    }
}
