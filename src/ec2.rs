use crate::locale::Language;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::process::{Child, Command, Stdio};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use wait_timeout::ChildExt;

#[cfg(unix)]
use std::os::unix::process::CommandExt;

const STS_TIMEOUT: Duration = Duration::from_secs(15);
const EC2_TIMEOUT: Duration = Duration::from_secs(30);
const SSM_TIMEOUT: Duration = Duration::from_secs(20);
const SSM_HISTORY_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_DIAGNOSTIC: u64 = 64 * 1024;
const MAX_INVENTORY: u64 = 16 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scope {
    pub profile: String,
    pub region: String,
}

#[derive(Clone, Debug)]
pub struct Instance {
    pub id: String,
    pub name: String,
    pub state: String,
    pub private_ip: Option<String>,
    pub public_dns: Option<String>,
    pub ssm: SsmStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SsmStatus {
    Online,
    Offline,
    Unmanaged,
    Unknown,
}

#[derive(Clone, Debug)]
pub struct Inventory {
    pub account: String,
    pub instances: Vec<Instance>,
    pub ssm_unavailable: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Target {
    pub scope: Scope,
    pub account: String,
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidRegion,
    MissingCli,
    Cancelled,
    TimedOut,
    Credentials,
    AccessDenied,
    InvalidResponse,
    AccountMismatch,
    ResponseTooLarge,
    Failed,
}

impl Error {
    pub fn message(&self, language: Language) -> &'static str {
        match self {
            Self::InvalidRegion => language.text(
                "EC2를 조회할 올바른 AWS 리전을 입력해 주세요.",
                "Enter a valid AWS Region for EC2.",
            ),
            Self::MissingCli => language.text(
                "AWS CLI v2를 설치하고 PATH에서 aws를 실행할 수 있게 해 주세요.",
                "Install AWS CLI v2 and make sure aws is available on PATH.",
            ),
            Self::Cancelled => language.text("AWS 요청을 취소했습니다.", "AWS request cancelled."),
            Self::TimedOut => language.text(
                "AWS CLI 응답 시간이 초과되었습니다.",
                "The AWS CLI request timed out.",
            ),
            Self::Credentials => language.text(
                "이 프로필의 AWS 자격 증명을 확인하거나 다시 인증해 주세요.",
                "Check the AWS credentials for this profile or authenticate again.",
            ),
            Self::AccessDenied => language.text(
                "이 프로필에 요청을 실행할 AWS 권한이 있는지 확인해 주세요.",
                "Check this profile's AWS permissions for the request.",
            ),
            Self::InvalidResponse => language.text(
                "AWS CLI 응답을 확인할 수 없습니다.",
                "Could not verify the AWS CLI response.",
            ),
            Self::AccountMismatch => language.text(
                "EC2 인스턴스의 소유 계정이 STS에서 확인한 계정과 다릅니다.",
                "The EC2 owner account differs from the account verified by STS.",
            ),
            Self::ResponseTooLarge => language.text(
                "AWS CLI 응답이 인벤토리 크기 한도를 초과했습니다.",
                "The AWS CLI response exceeded the inventory size limit.",
            ),
            Self::Failed => language.text(
                "AWS CLI 요청이 실패했습니다.",
                "The AWS CLI request failed.",
            ),
        }
    }
}

pub fn valid_region(region: &str) -> bool {
    let Some((name, number)) = region.rsplit_once('-') else {
        return false;
    };
    region.len() <= 63
        && name.contains('-')
        && name
            .split('-')
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_lowercase()))
        && !number.is_empty()
        && number.bytes().all(|byte| byte.is_ascii_digit())
}

pub fn command(scope: &Scope) -> Command {
    let mut command = Command::new("aws");
    set_scope(&mut command, scope);
    command
}

fn set_scope(command: &mut Command, scope: &Scope) {
    command
        .arg(format!("--profile={}", scope.profile))
        .arg(format!("--region={}", scope.region))
        .args(["--output=json", "--no-cli-pager", "--no-cli-auto-prompt"])
        .env("AWS_PAGER", "")
        .env("AWS_CLI_AUTO_PROMPT", "off");
}

pub fn account(scope: &Scope, cancelled: &AtomicBool) -> Result<String, Error> {
    account_with(scope, cancelled, &command)
}

pub fn terminate_session(
    scope: &Scope,
    session: &str,
    cancelled: &AtomicBool,
    timeout: Duration,
) -> Result<(), Error> {
    terminate_session_with(scope, session, cancelled, timeout, &command)
}

fn terminate_session_with(
    scope: &Scope,
    session: &str,
    cancelled: &AtomicBool,
    timeout: Duration,
    command: &impl Fn(&Scope) -> Command,
) -> Result<(), Error> {
    let Err(error) = capture(
        command(scope)
            .args(["ssm", "terminate-session"])
            .arg(format!("--session-id={session}")),
        cancelled,
        timeout,
        MAX_DIAGNOSTIC,
    ) else {
        return Ok(());
    };
    if matches!(
        error,
        Error::Credentials | Error::MissingCli | Error::Cancelled
    ) {
        return Err(error);
    }

    // The Session Manager plugin can send a termination flag before it exits.
    let filters = serde_json::json!([{ "key": "SessionId", "value": session }]);
    let history = capture(
        command(scope)
            .args([
                "ssm",
                "describe-sessions",
                "--state=History",
                "--no-paginate",
            ])
            .arg(format!("--filters={filters}")),
        cancelled,
        timeout.min(SSM_HISTORY_TIMEOUT),
        MAX_DIAGNOSTIC,
    )
    .and_then(|output| decode::<SessionHistory>(&output));
    if history.is_ok_and(|history| {
        history
            .sessions
            .iter()
            .any(|entry| entry.session_id == session && entry.status == "Terminated")
    }) {
        Ok(())
    } else {
        Err(error)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct SessionHistory {
    sessions: Vec<SessionHistoryEntry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct SessionHistoryEntry {
    session_id: String,
    status: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct CallerIdentity {
    account: String,
}

fn account_with(
    scope: &Scope,
    cancelled: &AtomicBool,
    command: &impl Fn(&Scope) -> Command,
) -> Result<String, Error> {
    if !valid_region(&scope.region) {
        return Err(Error::InvalidRegion);
    }
    let output = capture(
        command(scope).args(["sts", "get-caller-identity"]),
        cancelled,
        STS_TIMEOUT,
        MAX_DIAGNOSTIC,
    )?;
    let identity: CallerIdentity = decode(&output)?;
    if identity.account.len() != 12 || !identity.account.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(Error::InvalidResponse);
    }
    Ok(identity.account)
}

fn capture(
    command: &mut Command,
    cancelled: &AtomicBool,
    timeout: Duration,
    output_limit: u64,
) -> Result<Vec<u8>, Error> {
    if cancelled.load(Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }
    // Files drain both streams concurrently and allow bounded reads even if a
    // credential provider starts a descendant that inherits stdout or stderr.
    let stdout = tempfile::tempfile().map_err(|_| Error::Failed)?;
    let stderr = tempfile::tempfile().map_err(|_| Error::Failed)?;
    command
        .stdin(Stdio::null())
        .stdout(stdout.try_clone().map_err(|_| Error::Failed)?)
        .stderr(stderr.try_clone().map_err(|_| Error::Failed)?);
    #[cfg(unix)]
    // SAFETY: setsid is async-signal-safe. It also detaches any credential
    // prompts from the TUI's controlling terminal.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn().map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => Error::MissingCli,
        _ => Error::Failed,
    })?;
    let deadline = Instant::now() + timeout;
    let result = loop {
        if cancelled.load(Ordering::Relaxed) {
            break Err(Error::Cancelled);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break Err(Error::TimedOut);
        }
        if let Err(error) =
            check_size(&stdout, output_limit).and_then(|()| check_size(&stderr, MAX_DIAGNOSTIC))
        {
            break Err(error);
        }
        match child.wait_timeout(remaining.min(Duration::from_millis(40))) {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => {}
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => break Err(Error::Failed),
        }
    };
    match result {
        Ok(status) if cancelled.load(Ordering::Relaxed) || status.code() == Some(130) => {
            Err(Error::Cancelled)
        }
        Ok(status) if status.success() => read_limited(stdout, output_limit),
        Ok(_) => Err(classify_failure(&read_limited(stderr, MAX_DIAGNOSTIC)?)),
        Err(error) => {
            stop(&mut child);
            Err(error)
        }
    }
}

fn check_size(file: &File, limit: u64) -> Result<(), Error> {
    if file.metadata().map_err(|_| Error::Failed)?.len() > limit {
        return Err(Error::ResponseTooLarge);
    }
    Ok(())
}

fn read_limited(mut file: File, limit: u64) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    file.seek(SeekFrom::Start(0)).map_err(|_| Error::Failed)?;
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::Failed)?;
    if bytes.len() as u64 > limit {
        return Err(Error::ResponseTooLarge);
    }
    Ok(bytes)
}

fn stop(child: &mut Child) {
    #[cfg(unix)]
    if let Ok(group) = i32::try_from(child.id()) {
        // SAFETY: this child starts a new session with its PID as group ID.
        unsafe { libc::kill(-group, libc::SIGKILL) };
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn classify_failure(stderr: &[u8]) -> Error {
    let message = String::from_utf8_lossy(stderr).to_ascii_lowercase();
    if ["accessdenied", "unauthorizedoperation"]
        .iter()
        .any(|term| message.contains(term))
    {
        return Error::AccessDenied;
    }
    if [
        "expiredtoken",
        "invalidclienttokenid",
        "unrecognizedclient",
        "unable to locate credentials",
        "sso token",
        "login session",
        "aws sso login",
    ]
    .iter()
    .any(|term| message.contains(term))
    {
        return Error::Credentials;
    }
    Error::Failed
}

fn decode<T: serde::de::DeserializeOwned>(output: &[u8]) -> Result<T, Error> {
    serde_json::from_slice(output).map_err(|_| Error::InvalidResponse)
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Ec2Response {
    reservations: Vec<Reservation>,
    next_token: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Reservation {
    owner_id: Option<String>,
    instances: Vec<Ec2Instance>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Ec2Instance {
    instance_id: String,
    state: InstanceState,
    private_ip_address: Option<String>,
    public_dns_name: Option<String>,
    tags: Option<Vec<Tag>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct InstanceState {
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Tag {
    key: String,
    value: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct SsmResponse {
    instance_information_list: Vec<SsmInstance>,
    next_token: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct SsmInstance {
    instance_id: String,
    ping_status: String,
}

fn safe_text(value: String) -> String {
    value
        .chars()
        .filter(|character| {
            !character.is_control()
                && !matches!(
                    character,
                    '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
                )
        })
        .collect()
}

fn safe_optional(value: Option<String>) -> Option<String> {
    value.map(safe_text).filter(|value| !value.is_empty())
}

fn valid_instance_id(id: &str) -> bool {
    id.strip_prefix("i-").is_some_and(|suffix| {
        matches!(suffix.len(), 8 | 17)
            && suffix
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

fn ec2_instances(output: &[u8], account: &str) -> Result<Vec<Instance>, Error> {
    let response: Ec2Response = decode(output)?;
    if response.next_token.is_some_and(|token| !token.is_empty()) {
        return Err(Error::InvalidResponse);
    }
    let mut instances = Vec::new();
    for reservation in response.reservations {
        if reservation.owner_id.is_some_and(|owner| owner != account) {
            return Err(Error::AccountMismatch);
        }
        for raw in reservation.instances {
            if !valid_instance_id(&raw.instance_id) {
                return Err(Error::InvalidResponse);
            }
            let name = raw
                .tags
                .into_iter()
                .flatten()
                .find(|tag| tag.key == "Name")
                .map(|tag| safe_text(tag.value))
                .unwrap_or_default();
            instances.push(Instance {
                id: raw.instance_id,
                name,
                state: safe_text(raw.state.name),
                private_ip: safe_optional(raw.private_ip_address),
                public_dns: safe_optional(raw.public_dns_name),
                ssm: SsmStatus::Unknown,
            });
        }
    }
    instances.sort_by(|left, right| left.id.cmp(&right.id));
    instances.dedup_by(|left, right| left.id == right.id);
    Ok(instances)
}

fn ssm_statuses(output: &[u8]) -> Result<HashMap<String, SsmStatus>, Error> {
    let response: SsmResponse = decode(output)?;
    if response.next_token.is_some_and(|token| !token.is_empty()) {
        return Err(Error::InvalidResponse);
    }
    Ok(response
        .instance_information_list
        .into_iter()
        .filter(|instance| valid_instance_id(&instance.instance_id))
        .map(|instance| {
            let status = match instance.ping_status.as_str() {
                "Online" => SsmStatus::Online,
                "ConnectionLost" | "Inactive" => SsmStatus::Offline,
                _ => SsmStatus::Unknown,
            };
            (instance.instance_id, status)
        })
        .collect())
}

fn discover(scope: &Scope, cancelled: &AtomicBool) -> Result<Inventory, Error> {
    discover_with(scope, cancelled, command)
}

fn discover_with(
    scope: &Scope,
    cancelled: &AtomicBool,
    command: impl Fn(&Scope) -> Command,
) -> Result<Inventory, Error> {
    let account = account_with(scope, cancelled, &command)?;
    // CLI automatically combines all pages before applying a JSON query. Keep
    // the API's response shape and discard fields the inventory doesn't use.
    let ec2 = capture(
        command(scope).args([
            "ec2",
            "describe-instances",
            "--page-size",
            "100",
            "--query",
            concat!(
                "{NextToken:NextToken,Reservations:Reservations[].{",
                "OwnerId:OwnerId,Instances:Instances[].{",
                "InstanceId:InstanceId,State:State,PrivateIpAddress:PrivateIpAddress,",
                "PublicDnsName:PublicDnsName,Tags:Tags[?Key=='Name']}} || `[]`}",
            ),
        ]),
        cancelled,
        EC2_TIMEOUT,
        MAX_INVENTORY,
    )?;
    let mut instances = ec2_instances(&ec2, &account)?;
    let ssm = capture(
        command(scope).args([
            "ssm",
            "describe-instance-information",
            "--page-size",
            "50",
            "--query",
            concat!(
                "{NextToken:NextToken,InstanceInformationList:InstanceInformationList[].{",
                "InstanceId:InstanceId,PingStatus:PingStatus} || `[]`}",
            ),
        ]),
        cancelled,
        SSM_TIMEOUT,
        MAX_INVENTORY,
    )
    .and_then(|output| ssm_statuses(&output));
    let ssm_unavailable = match ssm {
        Ok(statuses) => {
            for instance in &mut instances {
                if let Some(status) = statuses.get(&instance.id) {
                    instance.ssm = *status;
                } else if !matches!(instance.state.as_str(), "stopped" | "terminated") {
                    // SSM does not list stopped or terminated nodes, so absence
                    // cannot establish whether those instances are managed.
                    instance.ssm = SsmStatus::Unmanaged;
                }
            }
            false
        }
        Err(Error::Cancelled) => return Err(Error::Cancelled),
        Err(_) => true,
    };
    Ok(Inventory {
        account,
        instances,
        ssm_unavailable,
    })
}

type Job = Box<dyn FnOnce(&Scope, &AtomicBool) -> Result<Inventory, Error> + Send>;
type Finished = (Scope, Result<Inventory, Error>);

struct Worker {
    scope: Scope,
    cancelled: Arc<AtomicBool>,
    handle: JoinHandle<Result<Inventory, Error>>,
}

#[derive(Default)]
pub struct Discovery {
    active: Option<Worker>,
    pending: Option<(Scope, Job)>,
    ready: Option<Finished>,
}

impl Discovery {
    pub fn request(&mut self, scope: Scope) {
        self.request_with(scope, Box::new(discover));
    }

    fn request_with(&mut self, scope: Scope, job: Job) {
        self.clear();
        self.pending = Some((scope, job));
        self.start();
    }

    pub fn clear(&mut self) {
        if let Some(worker) = &self.active {
            worker.cancelled.store(true, Ordering::Relaxed);
        }
        self.pending = None;
        self.ready = None;
    }

    pub fn poll(&mut self) -> Option<Finished> {
        if self
            .active
            .as_ref()
            .is_some_and(|worker| worker.handle.is_finished())
        {
            let worker = self.active.take()?;
            let result = worker.handle.join().unwrap_or(Err(Error::Failed));
            if !worker.cancelled.load(Ordering::Relaxed) {
                self.ready = Some((worker.scope, result));
            }
        }
        self.start();
        self.ready.take()
    }

    fn start(&mut self) {
        if self.active.is_some() {
            return;
        }
        let Some((scope, job)) = self.pending.take() else {
            return;
        };
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_cancelled = Arc::clone(&cancelled);
        let worker_scope = scope.clone();
        match thread::Builder::new()
            .name("awsctl-ec2".into())
            .spawn(move || job(&worker_scope, &worker_cancelled))
        {
            Ok(handle) => {
                self.active = Some(Worker {
                    scope,
                    cancelled,
                    handle,
                });
            }
            Err(_) => self.ready = Some((scope, Err(Error::Failed))),
        }
    }
}

impl Drop for Discovery {
    fn drop(&mut self) {
        self.clear();
        if let Some(worker) = self.active.take() {
            let _ = worker.handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACCOUNT: &str = "111122223333";
    const INSTANCES: &[u8] = br#"{
        "Reservations": [{
            "OwnerId": "111122223333",
            "Instances": [
                {
                    "InstanceId": "i-00000000000000002",
                    "State": {"Name": "stopped"},
                    "Tags": null
                },
                {
                    "InstanceId": "i-00000000000000001",
                    "State": {"Name": "running"},
                    "Tags": [
                        {"Key": "Environment", "Value": "test"},
                        {"Key": "Name", "Value": "api\u001b\u009b\u202e\n server"}
                    ],
                    "PrivateIpAddress": "10.0.0.1",
                    "PublicDnsName": ""
                },
                {
                    "InstanceId": "i-00000003",
                    "State": {"Name": "running"}
                },
                {
                    "InstanceId": "i-00000004",
                    "State": {"Name": "stopped"}
                }
            ]
        }]
    }"#;

    fn scope(profile: &str) -> Scope {
        Scope {
            profile: profile.into(),
            region: "ap-northeast-2".into(),
        }
    }

    #[test]
    fn checks_region_and_passes_scope_as_literal_arguments() {
        assert!(valid_region("ap-northeast-2"));
        assert!(valid_region("us-isob-east-1"));
        for invalid in ["", "US-east-1", "us-east-", "us-east-1\n", "--x-1", "us-*"] {
            assert!(!valid_region(invalid), "{invalid:?}");
        }
        let command = command(&scope("--other profile"));
        assert_eq!(command.get_program(), "aws");
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            [
                "--profile=--other profile",
                "--region=ap-northeast-2",
                "--output=json",
                "--no-cli-pager",
                "--no-cli-auto-prompt",
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn terminal_session_history_confirms_only_the_requested_session() {
        use std::cell::Cell;

        let scope = scope("fixture");
        let cancelled = AtomicBool::new(false);
        for (code, failure, history, calls, expected) in [
            ("0", "", "", 1, Ok(())),
            (
                "254",
                "Already ended",
                r#"{"Sessions":[{"SessionId":"fixture,session","Status":"Terminated"}]}"#,
                2,
                Ok(()),
            ),
            (
                "254",
                "(AccessDeniedException)",
                r#"{"Sessions":[{"SessionId":"fixture,session","Status":"Terminating"}]}"#,
                2,
                Err(Error::AccessDenied),
            ),
            (
                "254",
                "Already ended",
                r#"{"Sessions":[{"SessionId":"other","Status":"Terminated"}]}"#,
                2,
                Err(Error::Failed),
            ),
            ("254", "(ExpiredToken)", "", 1, Err(Error::Credentials)),
            ("130", "", "", 1, Err(Error::Cancelled)),
        ] {
            let count = Cell::new(0);
            let fake = |scope: &Scope| {
                count.set(count.get() + 1);
                let mut command = Command::new("/bin/sh");
                command.args([
                    "-c",
                    r#"
                        test "$1" = "--profile=fixture" && test "$2" = "--region=ap-northeast-2" || exit 1
                        case "$6 $7" in
                            "ssm terminate-session")
                                test "$8" = "--session-id=fixture,session" || exit 1
                                printf '%s' "$FIXTURE_FAILURE" >&2
                                exit "$FIXTURE_CODE"
                                ;;
                            "ssm describe-sessions")
                                test "$8" = "--state=History" && test "$9" = "--no-paginate" || exit 1
                                test "${10}" = '--filters=[{"key":"SessionId","value":"fixture,session"}]' || exit 1
                                printf '%s' "$FIXTURE_HISTORY"
                                ;;
                            *) exit 1 ;;
                        esac
                    "#,
                    "fake-aws",
                ]);
                set_scope(&mut command, scope);
                command
                    .env("FIXTURE_CODE", code)
                    .env("FIXTURE_FAILURE", failure)
                    .env("FIXTURE_HISTORY", history);
                command
            };
            assert_eq!(
                terminate_session_with(
                    &scope,
                    "fixture,session",
                    &cancelled,
                    Duration::from_secs(1),
                    &fake
                ),
                expected
            );
            assert_eq!(count.get(), calls);
        }
    }

    #[test]
    fn verifies_reservation_owners_and_cleans_display_fields() {
        let instances = ec2_instances(INSTANCES, ACCOUNT).unwrap();
        assert_eq!(instances.len(), 4);
        assert_eq!(instances[0].id, "i-00000000000000001");
        assert_eq!(instances[0].name, "api server");
        assert_eq!(instances[0].state, "running");
        assert_eq!(instances[0].private_ip.as_deref(), Some("10.0.0.1"));
        assert!(instances[0].public_dns.is_none());
        assert_eq!(instances[1].state, "stopped");
        assert_eq!(instances[2].id, "i-00000003");
        assert_eq!(
            ec2_instances(INSTANCES, "333322221111").unwrap_err(),
            Error::AccountMismatch
        );
        assert_eq!(
            ec2_instances(br#"{"Reservations":[],"NextToken":"more"}"#, ACCOUNT).unwrap_err(),
            Error::InvalidResponse
        );
        assert_eq!(
            ssm_statuses(br#"{"InstanceInformationList":[],"NextToken":"more"}"#).unwrap_err(),
            Error::InvalidResponse
        );
    }

    #[cfg(unix)]
    fn fake_aws(scope: &Scope, deny_ssm: bool) -> Command {
        let mut command = Command::new("/bin/sh");
        command.args([
            "-c",
            r#"
                test "$1" = "--profile=--test profile" || exit 1
                test "$2" = "--region=ap-northeast-2" || exit 1
                test "$3" = "--output=json" || exit 1
                test "$4" = "--no-cli-pager" || exit 1
                test "$5" = "--no-cli-auto-prompt" || exit 1
                test -z "$AWS_PAGER" || exit 1
                test "$AWS_CLI_AUTO_PROMPT" = off || exit 1
                case "$6 $7" in
                    "sts get-caller-identity")
                        printf '{"Account":"111122223333"}'
                        ;;
                    "ec2 describe-instances")
                        test "$#" = 11 && test "$8" = "--page-size" && test "$9" = 100 || exit 1
                        printf '%s' "$AWSCTL_FIXTURE_EC2"
                        ;;
                    "ssm describe-instance-information")
                        test "$#" = 11 && test "$8" = "--page-size" && test "$9" = 50 || exit 1
                        if [ "$AWSCTL_FIXTURE_DENY_SSM" = yes ]; then
                            printf '(AccessDeniedException) Fixture denied' >&2
                            exit 254
                        fi
                        printf '%s' '{"InstanceInformationList":[
                            {"InstanceId":"i-00000000000000001","PingStatus":"Online"},
                            {"InstanceId":"i-00000000000000002","PingStatus":"ConnectionLost"},
                            {"InstanceId":"mi-00000003","PingStatus":"Online"}
                        ]}'
                        ;;
                    *) exit 1 ;;
                esac
            "#,
            "fake-aws",
        ]);
        set_scope(&mut command, scope);
        command
            .env(
                "AWSCTL_FIXTURE_EC2",
                std::str::from_utf8(INSTANCES).unwrap(),
            )
            .env(
                "AWSCTL_FIXTURE_DENY_SSM",
                if deny_ssm { "yes" } else { "no" },
            );
        command
    }

    #[cfg(unix)]
    #[test]
    fn distinguishes_ssm_status_and_preserves_ec2_when_ssm_is_denied() {
        for deny_ssm in [false, true] {
            let inventory =
                discover_with(&scope("--test profile"), &AtomicBool::new(false), |scope| {
                    fake_aws(scope, deny_ssm)
                })
                .unwrap();
            assert_eq!(inventory.account, ACCOUNT);
            assert_eq!(inventory.ssm_unavailable, deny_ssm);
            let statuses: Vec<_> = inventory.instances.iter().map(|item| item.ssm).collect();
            if deny_ssm {
                assert_eq!(statuses, [SsmStatus::Unknown; 4]);
            } else {
                assert_eq!(
                    statuses,
                    [
                        SsmStatus::Online,
                        SsmStatus::Offline,
                        SsmStatus::Unmanaged,
                        SsmStatus::Unknown,
                    ]
                );
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn rejects_oversized_responses_and_stops_timed_out_commands() {
        let cancelled = AtomicBool::new(false);
        assert_eq!(
            capture(
                Command::new("/bin/sh").args(["-c", "printf 'oversized'"]),
                &cancelled,
                Duration::from_secs(1),
                4,
            ),
            Err(Error::ResponseTooLarge)
        );
        assert_eq!(
            capture(
                Command::new("/bin/sh").args(["-c", "sleep 5"]),
                &cancelled,
                Duration::from_millis(30),
                1024,
            ),
            Err(Error::TimedOut)
        );
    }

    fn fixture_inventory(account: &str) -> Inventory {
        Inventory {
            account: account.into(),
            instances: Vec::new(),
            ssm_unavailable: false,
        }
    }

    #[test]
    fn only_publishes_the_latest_request_even_for_the_same_scope() {
        let mut discovery = Discovery::default();
        let (started, signal) = std::sync::mpsc::channel();
        let (observed, cancellation) = std::sync::mpsc::channel();
        discovery.request_with(
            scope("same"),
            Box::new(move |_, cancelled| {
                started.send(()).unwrap();
                let deadline = Instant::now() + Duration::from_secs(5);
                while !cancelled.load(Ordering::Relaxed) && Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(1));
                }
                observed.send(cancelled.load(Ordering::Relaxed)).unwrap();
                Ok(fixture_inventory("old"))
            }),
        );
        signal.recv_timeout(Duration::from_secs(5)).unwrap();
        discovery.request_with(
            scope("discarded"),
            Box::new(|_, _| panic!("replaced work must never start")),
        );
        discovery.request_with(
            scope("same"),
            Box::new(|_, _| Ok(fixture_inventory("latest"))),
        );
        assert!(cancellation.recv_timeout(Duration::from_secs(5)).unwrap());
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some((current, inventory)) = discovery.poll() {
                assert_eq!(current, scope("same"));
                assert_eq!(inventory.unwrap().account, "latest");
                break;
            }
            assert!(Instant::now() < deadline, "inventory worker did not finish");
            thread::sleep(Duration::from_millis(1));
        }
        assert!(discovery.poll().is_none());
    }
}
