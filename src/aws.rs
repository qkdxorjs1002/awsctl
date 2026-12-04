use crate::locale::Language;
use crate::profile::{Auth, Profile};
use serde::Deserialize;
use signal_hook::consts::SIGINT;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use url::{Url, form_urlencoded};
use wait_timeout::ChildExt;

#[cfg(unix)]
use std::os::unix::process::{CommandExt, ExitStatusExt};

const CHECK_TIMEOUT: Duration = Duration::from_secs(15);
const LOGIN_TIMEOUT: Duration = Duration::from_secs(600);
const MAX_RESPONSE: u64 = 64 * 1024;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Identity {
    pub account: String,
    pub arn: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    MissingCli,
    ProfileNotFound,
    UnsupportedCli,
    ConsoleCliTooOld,
    Cancelled,
    TimedOut,
    Reauthenticate,
    Credentials,
    Network,
    InvalidResponse,
    Failed,
    InvalidPortal,
    Browser,
}

impl Error {
    pub fn message(&self, language: Language) -> &'static str {
        match self {
            Self::MissingCli => language.text(
                "AWS CLI v2를 설치하고 PATH에서 aws를 실행할 수 있게 해 주세요.",
                "Install AWS CLI v2 and make sure aws is available on PATH.",
            ),
            Self::ProfileNotFound => language.text(
                "AWS CLI 설정에서 이 프로필을 찾을 수 없습니다.",
                "This profile was not found in the AWS CLI configuration.",
            ),
            Self::UnsupportedCli => language.text(
                "AWS CLI v2가 필요합니다. aws --version을 확인해 주세요.",
                "AWS CLI v2 is required. Check aws --version.",
            ),
            Self::ConsoleCliTooOld => language.text(
                "Console 로그인에는 AWS CLI v2.32.0 이상이 필요합니다.",
                "Console login requires AWS CLI v2.32.0 or later.",
            ),
            Self::Cancelled => {
                language.text("인증 작업을 취소했습니다.", "Authentication was cancelled.")
            }
            Self::TimedOut => language.text(
                "AWS CLI 응답 시간이 초과되었습니다.",
                "The AWS CLI request timed out.",
            ),
            Self::Reauthenticate => language.text(
                "AWS 자격 증명을 갱신하거나 다시 인증해 주세요.",
                "Refresh your AWS credentials or authenticate again.",
            ),
            Self::Credentials => language.text(
                "이 프로필의 AWS 자격 증명을 확인해 주세요.",
                "Check the AWS credentials for this profile.",
            ),
            Self::Network => language.text(
                "AWS에 연결할 수 없습니다. 네트워크를 확인해 주세요.",
                "Could not connect to AWS. Check your network connection.",
            ),
            Self::InvalidResponse => language.text(
                "STS 주체 응답을 확인할 수 없습니다.",
                "Could not verify the STS identity response.",
            ),
            Self::Failed => language.text(
                "AWS CLI 작업이 실패했습니다.",
                "The AWS CLI operation failed.",
            ),
            Self::InvalidPortal => language.text(
                "이 프로필의 HTTPS SSO Start URL을 확인해 주세요.",
                "Check the HTTPS SSO start URL for this profile.",
            ),
            Self::Browser => language.text(
                "기본 브라우저를 열 수 없습니다.",
                "Could not open the default browser.",
            ),
        }
    }
}

fn command() -> Command {
    let mut command = Command::new("aws");
    command
        .env("AWS_PAGER", "")
        .env("AWS_CLI_AUTO_PROMPT", "off");
    command
}

fn wait(
    mut child: Child,
    timeout: Duration,
    cancelled: &AtomicBool,
    own_group: bool,
) -> Result<ExitStatus, Error> {
    let deadline = Instant::now() + timeout;
    let failure = loop {
        if cancelled.load(Ordering::Relaxed) {
            break Error::Cancelled;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break Error::TimedOut;
        }
        match child.wait_timeout(remaining.min(Duration::from_millis(75))) {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => {}
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => break Error::Failed,
        }
    };
    #[cfg(unix)]
    if own_group {
        // Kill any credential providers still in the captured command's process group.
        if let Ok(group) = i32::try_from(child.id()) {
            unsafe { libc::kill(-group, libc::SIGKILL) };
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    Err(failure)
}

struct Captured {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

fn capture(
    command: &mut Command,
    timeout: Duration,
    cancelled: &AtomicBool,
) -> Result<Captured, Error> {
    // Anonymous files allow both streams to be drained by the child concurrently.
    // A provider that spawns a descendant with inherited output cannot block reading.
    let stdout = tempfile::tempfile().map_err(|_| Error::Failed)?;
    let stderr = tempfile::tempfile().map_err(|_| Error::Failed)?;
    command
        .stdin(Stdio::null())
        .stdout(stdout.try_clone().map_err(|_| Error::Failed)?)
        .stderr(stderr.try_clone().map_err(|_| Error::Failed)?);
    #[cfg(unix)]
    // SAFETY: setsid is async-signal-safe, and last_os_error just reads errno.
    // A new session starts its own process group and has no controlling terminal.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    if cancelled.load(Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }
    let child = command.spawn().map_err(spawn_error)?;
    let status = wait(child, timeout, cancelled, true)?;
    Ok(Captured {
        status,
        stdout: read_response(stdout)?,
        stderr: read_response(stderr)?,
    })
}

fn read_response(mut file: File) -> Result<Vec<u8>, Error> {
    let mut response = Vec::new();
    file.seek(SeekFrom::Start(0)).map_err(|_| Error::Failed)?;
    file.take(MAX_RESPONSE + 1)
        .read_to_end(&mut response)
        .map_err(|_| Error::Failed)?;
    if response.len() as u64 > MAX_RESPONSE {
        return Err(Error::InvalidResponse);
    }
    Ok(response)
}

fn spawn_error(error: io::Error) -> Error {
    if error.kind() == io::ErrorKind::NotFound {
        Error::MissingCli
    } else {
        Error::Failed
    }
}

fn cli_version(text: &[u8]) -> Option<(u32, u32)> {
    let text = std::str::from_utf8(text).ok()?;
    let mut components = text
        .split_whitespace()
        .find_map(|word| word.strip_prefix("aws-cli/"))?
        .split('.');
    Some((
        components.next()?.parse().ok()?,
        components.next()?.parse().ok()?,
    ))
}

fn check_version(console: bool, cancelled: &AtomicBool) -> Result<(), Error> {
    let output = capture(
        command().arg("--version"),
        Duration::from_secs(5),
        cancelled,
    )?;
    if !output.status.success() {
        return Err(Error::UnsupportedCli);
    }
    match cli_version(&output.stdout).or_else(|| cli_version(&output.stderr)) {
        Some((2, minor)) if console && minor < 32 => Err(Error::ConsoleCliTooOld),
        Some((2, _)) => Ok(()),
        _ => Err(Error::UnsupportedCli),
    }
}

pub fn login(profile: &Profile, interrupted: &AtomicBool, language: Language) -> Result<(), Error> {
    let console = matches!(profile.auth, Auth::Console);
    check_version(console, interrupted)?;
    if !console && !matches!(profile.auth, Auth::Sso(_)) {
        return Err(Error::Credentials);
    }
    if interrupted.load(Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }

    let mut command = command();
    if !console {
        command.arg("sso");
    }
    eprintln!(
        "{}",
        language.text(
            "AWS CLI에서 로그인합니다. 취소하려면 Ctrl+C를 누르세요.",
            "Signing in with AWS CLI. Press Ctrl+C to cancel.",
        )
    );
    // Keep this child in the terminal's foreground group for AWS CLI prompts.
    let child = command
        .arg("login")
        .arg(format!("--profile={}", profile.name))
        .arg("--no-cli-pager")
        .spawn()
        .map_err(spawn_error)?;
    let status = wait(child, LOGIN_TIMEOUT, interrupted, false)?;
    if status.success() {
        return Ok(());
    }
    #[cfg(unix)]
    if status.signal() == Some(SIGINT) {
        return Err(Error::Cancelled);
    }
    if status.code() == Some(130) || interrupted.load(Ordering::Relaxed) {
        Err(Error::Cancelled)
    } else {
        Err(Error::Failed)
    }
}

pub fn check(profile: &Profile, cancelled: &AtomicBool) -> Result<Identity, Error> {
    check_version(false, cancelled)?;
    let output = capture(
        command()
            .args(["sts", "get-caller-identity"])
            .arg(format!("--profile={}", profile.name))
            .args(["--output", "json", "--no-cli-pager"]),
        CHECK_TIMEOUT,
        cancelled,
    )?;
    if !output.status.success() {
        return Err(check_error(&profile.auth, &output.stderr));
    }
    let identity: Identity =
        serde_json::from_slice(&output.stdout).map_err(|_| Error::InvalidResponse)?;
    if !is_account_id(&identity.account)
        || !identity.arn.starts_with("arn:")
        || identity.arn.chars().any(char::is_control)
    {
        return Err(Error::InvalidResponse);
    }
    Ok(identity)
}

fn check_error(auth: &Auth, stderr: &[u8]) -> Error {
    let stderr = String::from_utf8_lossy(stderr).to_ascii_lowercase();
    if stderr.contains("the config profile") && stderr.contains("could not be found") {
        return Error::ProfileNotFound;
    }
    // Console-backed STS calls can fail while refreshing the OAuth grant,
    // before AWS CLI makes the STS request.
    if matches!(auth, Auth::Console)
        && stderr.contains("(validationexception)")
        && (stderr.contains("calling the createoauth2token operation")
            || stderr.contains("calling the createoauth2tokenwithiam operation"))
        && (stderr.contains("invalid_grant")
            || (stderr.contains("authorization grant")
                && ["invalid", "expired", "revoked"]
                    .iter()
                    .any(|reason| stderr.contains(reason))))
    {
        return Error::Reauthenticate;
    }
    if [
        "enter mfa code",
        "mfa required",
        "mfa token required",
        "mfa is required",
        "multi-factor authentication required",
        "interactive authentication",
        "interactive login",
        "requires a terminal",
        "/dev/tty",
        "no tty present",
        "no controlling tty",
        "unauthorizedssotokenerror",
        "error loading sso token",
        "error loading login session token",
        "login session has expired",
        "aws sso login",
        "aws login",
    ]
    .iter()
    .any(|term| stderr.contains(term))
    {
        return Error::Reauthenticate;
    }
    if [
        "could not connect",
        "endpointconnectionerror",
        "connection was closed",
        "connection timed out",
        "connect timeout",
        "read timeout",
        "proxy connection",
        "ssl validation failed",
    ]
    .iter()
    .any(|term| stderr.contains(term))
    {
        return Error::Network;
    }
    if [
        "expiredtoken",
        "invalidclienttokenid",
        "invalidaccesskeyid",
        "unrecognizedclientexception",
        "signaturedoesnotmatch",
        "unable to locate credentials",
        "partial credentials found",
        "error when retrieving credentials from",
        "token has expired",
        "token does not exist",
    ]
    .iter()
    .any(|term| stderr.contains(term))
    {
        return match auth {
            Auth::Sso(_) | Auth::Console => Error::Reauthenticate,
            Auth::Existing => Error::Credentials,
        };
    }
    Error::Failed
}

pub fn portal(profile: &Profile) -> Result<Url, Error> {
    let Auth::Sso(sso) = &profile.auth else {
        return Err(Error::InvalidPortal);
    };
    let url = sso
        .start_url
        .as_deref()
        .filter(|url| !url.chars().any(char::is_control))
        .and_then(|url| Url::parse(url).ok())
        .filter(|url| {
            url.scheme() == "https"
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
        })
        .ok_or(Error::InvalidPortal)?;
    Ok(url)
}

pub fn console(profile: &Profile) -> Result<Url, Error> {
    let account = profile.account_id.as_deref().filter(|id| is_account_id(id));
    if let Auth::Sso(sso) = &profile.auth {
        let mut url = portal(profile)?;
        if supports_shortcut(&url)
            && let (Some(account), Some(role)) = (account, sso.role_name.as_deref())
            && !role.is_empty()
        {
            let params = form_urlencoded::Serializer::new(String::new())
                .append_pair("account_id", account)
                .append_pair("role_name", role)
                .finish();
            if !url.path().ends_with('/') {
                url.set_path(&format!("{}/", url.path()));
            }
            url.set_fragment(Some(&format!("/console?{params}")));
        }
        return Ok(url);
    }

    let region = profile.region.as_deref().unwrap_or_default();
    let destination = if region.starts_with("us-gov-") {
        "https://console.amazonaws-us-gov.com/".to_owned()
    } else if region.starts_with("cn-") {
        "https://console.amazonaws.cn/".to_owned()
    } else if let Some(account) = account {
        format!("https://{account}.signin.aws.amazon.com/console/")
    } else {
        "https://console.aws.amazon.com/".to_owned()
    };
    Url::parse(&destination).map_err(|_| Error::Browser)
}

fn supports_shortcut(url: &Url) -> bool {
    if url.port().is_some() {
        return false;
    }
    let host = url.host_str().unwrap_or_default();
    if host.ends_with(".awsapps.com") {
        return matches!(url.path(), "/start" | "/start/") || url.path().starts_with("/directory/");
    }
    let labels: Vec<_> = host.split('.').collect();
    matches!(labels.as_slice(), [name, "portal", region, "app", "aws"]
        if !name.is_empty() && !region.is_empty())
        && url.path() == "/"
}

fn is_account_id(value: &str) -> bool {
    value.len() == 12 && value.bytes().all(|byte| byte.is_ascii_digit())
}

pub fn open_browser(url: &Url) -> Result<(), Error> {
    #[cfg(target_os = "macos")]
    let program = "open";
    #[cfg(not(target_os = "macos"))]
    let program = "xdg-open";
    let child = Command::new(program)
        .arg(url.as_str())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| Error::Browser)?;
    match wait(
        child,
        Duration::from_secs(5),
        &AtomicBool::new(false),
        false,
    ) {
        Ok(status) if status.success() => Ok(()),
        _ => Err(Error::Browser),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::SsoProfile;

    #[test]
    fn every_application_error_has_korean_and_english_messages() {
        for error in [
            Error::MissingCli,
            Error::ProfileNotFound,
            Error::UnsupportedCli,
            Error::ConsoleCliTooOld,
            Error::Cancelled,
            Error::TimedOut,
            Error::Reauthenticate,
            Error::Credentials,
            Error::Network,
            Error::InvalidResponse,
            Error::Failed,
            Error::InvalidPortal,
            Error::Browser,
        ] {
            let korean = error.message(Language::Korean);
            let english = error.message(Language::English);
            assert!(!korean.is_empty(), "{error:?}");
            assert!(!english.is_empty(), "{error:?}");
            assert_ne!(korean, english, "{error:?}");
            assert!(english.is_ascii(), "{error:?}");
        }
    }

    #[test]
    fn recognizes_console_oauth_grant_rejection_and_missing_profiles() {
        assert_eq!(
            check_error(
                &Auth::Console,
                b"An error occurred (ValidationException) when calling the CreateOAuth2Token operation: The authorization grant is invalid, expired, revoked, or malformed."
            ),
            Error::Reauthenticate
        );
        assert_eq!(
            check_error(
                &Auth::Console,
                b"An error occurred (ValidationException) when calling the CreateOAuth2Token operation: Invalid request parameter."
            ),
            Error::Failed
        );
        assert_eq!(
            check_error(
                &Auth::Console,
                b"An error occurred (ValidationException) when calling the GetCallerIdentity operation: The authorization grant is invalid."
            ),
            Error::Failed
        );
        assert_eq!(
            check_error(
                &Auth::Existing,
                b"The config profile (fixture) could not be found"
            ),
            Error::ProfileNotFound
        );
    }

    fn sso(url: &str) -> Profile {
        Profile {
            name: "team".into(),
            region: None,
            account_id: Some("111122223333".into()),
            auth: Auth::Sso(SsoProfile {
                session: None,
                start_url: Some(url.into()),
                sso_region: None,
                role_name: Some("Dev+Ops".into()),
            }),
            has_config: true,
            has_credentials: false,
            has_inline_credentials: false,
            dependents: Vec::new(),
        }
    }

    #[test]
    fn opens_supported_console_links_with_encoded_permission_sets() {
        for url in [
            "https://team.awsapps.com/start",
            "https://ssoins-demo.portal.us-east-1.app.aws/",
            "https://start.us-gov-west-1.us-gov-home.awsapps.com/directory/example/",
        ] {
            let result = console(&sso(url)).unwrap();
            assert_eq!(
                result.fragment(),
                Some("/console?account_id=111122223333&role_name=Dev%2BOps")
            );
            assert!(result.path().ends_with('/'));
        }
    }

    #[test]
    fn falls_back_to_portal_without_rewriting_unrecognized_hosts() {
        let url = "https://team.awsapps.com.example.org/start";
        assert_eq!(console(&sso(url)).unwrap().as_str(), url);
        assert_eq!(
            portal(&sso("http://example.org")),
            Err(Error::InvalidPortal)
        );
        assert_eq!(
            portal(&sso("https://user:password@example.org")),
            Err(Error::InvalidPortal)
        );
    }

    #[test]
    fn distinguishes_version_expiration_and_connection_errors() {
        assert_eq!(cli_version(b"aws-cli/2.33.14 Python/3.13"), Some((2, 33)));
        assert_eq!(cli_version(b"unknown CLI"), None);
        assert_eq!(
            check_error(&sso("https://team.awsapps.com/start").auth, b"ExpiredToken"),
            Error::Reauthenticate
        );
        assert_eq!(
            check_error(&Auth::Existing, b"ExpiredToken"),
            Error::Credentials
        );
        assert_eq!(
            check_error(&Auth::Console, b"Could not connect to the endpoint URL"),
            Error::Network
        );
    }

    #[test]
    fn recognizes_provider_authentication_requests_for_existing_profiles() {
        for message in [
            "Enter MFA code for fixture: EOFError",
            "Cannot refresh credentials: MFA token required.",
            "Error when retrieving credentials from custom-process: interactive authentication required",
            "Credential helper: /dev/tty: Device not configured",
            "The SSO session has expired. Refresh it with aws sso login.",
        ] {
            assert_eq!(
                check_error(&Auth::Existing, message.as_bytes()),
                Error::Reauthenticate
            );
        }
        assert_eq!(
            check_error(
                &Auth::Existing,
                b"Error when retrieving credentials from custom-process: helper failed"
            ),
            Error::Credentials
        );
    }

    #[test]
    fn already_cancelled_capture_does_not_spawn() {
        let result = capture(
            &mut Command::new("/awsctl-nonexistent-fixture"),
            Duration::from_secs(1),
            &AtomicBool::new(true),
        );
        assert!(matches!(result, Err(Error::Cancelled)));
    }

    #[cfg(unix)]
    #[test]
    fn captured_processes_have_no_terminal_input() {
        let result = capture(
            Command::new("/bin/sh").args([
                "-c",
                "if ( : </dev/tty ) 2>/dev/null; then exit 1; fi\nif read -r line; then exit 2; fi\nprintf 'captured'",
            ]),
            Duration::from_secs(1),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(result.status.success());
        assert_eq!(result.stdout, b"captured");
    }
}
