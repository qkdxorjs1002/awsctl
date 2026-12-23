mod aws;
mod connect;
mod ec2;
#[cfg(target_os = "macos")]
mod keyboard;
mod locale;
mod process;
mod profile;
mod status_cache;
mod status_refresh;
mod ui;

use crossterm::cursor::{Hide, MoveTo, Show};
use crossterm::event::{self, Event};
#[cfg(target_os = "macos")]
use crossterm::event::{DisableFocusChange, EnableFocusChange};
use crossterm::style::ResetColor;
use crossterm::terminal::{self, Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen};
use crossterm::{execute, queue};
use locale::Language;
use profile::{ConfigPaths, Profile, ProfileStore, Removal};
use ratatui::{Terminal, backend::CrosstermBackend};
use signal_hook::{
    consts::{SIGHUP, SIGINT, SIGTERM},
    flag,
};
use status_cache::{CheckResult, CheckState, StatusCache};
use status_refresh::{FinishedCheck, StatusRefresh};
use std::collections::HashSet;
use std::env;
use std::io::{self, IsTerminal, Write};
use std::process::ExitCode;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant, SystemTime};
use ui::{Action, Ui};

const VERSION: &str = concat!("awsctl ", env!("CARGO_PKG_VERSION"));
const HELP_EN: &str = "\
awsctl — AWS CLI profile manager

Usage:
  awsctl              Open the terminal interface
  awsctl --help       Show this help
  awsctl --version    Show the version
";
const HELP_KO: &str = "\
awsctl — AWS CLI 프로필 관리자

사용법:
  awsctl              터미널 인터페이스 열기
  awsctl --help       도움말 표시
  awsctl --version    버전 표시
";

fn help(language: Language) -> &'static str {
    language.text(HELP_KO, HELP_EN)
}

fn unexpected_arguments(language: Language) -> &'static str {
    language.text(
        "awsctl: 알 수 없는 인자입니다. awsctl --help를 확인해 주세요.",
        "awsctl: unexpected arguments. See awsctl --help.",
    )
}

fn main() -> ExitCode {
    let language = Language::detect();
    let mut arguments = env::args_os().skip(1);
    let argument = arguments.next();
    if arguments.next().is_some() {
        eprintln!("{}", unexpected_arguments(language));
        return ExitCode::from(2);
    }

    match argument.as_deref() {
        Some(argument) if argument == "--help" || argument == "-h" => print!("{}", help(language)),
        Some(argument) if argument == "--version" || argument == "-V" => println!("{VERSION}"),
        None => {
            if let Err(error) = run(language) {
                let _ = writeln!(
                    io::stderr(),
                    "awsctl: {}",
                    locale::display_profile_error(language, &error)
                );
                return ExitCode::FAILURE;
            }
        }
        Some(_) => {
            eprintln!("{}", unexpected_arguments(language));
            return ExitCode::from(2);
        }
    }
    ExitCode::SUCCESS
}

fn terminal_connected() -> bool {
    // On macOS a PTY without a controlling session can still pass isatty()
    // after its master closes. Probe for hangup without consuming input.
    let mut input = libc::pollfd {
        fd: libc::STDIN_FILENO,
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: input is a single initialized pollfd, valid for this call.
    unsafe { libc::poll(&mut input, 1, 0) };
    input.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) == 0
        && io::stdin().is_terminal()
        && io::stdout().is_terminal()
}

fn bound_terminal_reads() -> io::Result<()> {
    // After a partial escape sequence crossterm reads again without polling.
    // Return to the event loop within a decisecond even if no more bytes arrive.
    // disable_raw_mode restores the original settings before a prompt or shell.
    let mut attrs = std::mem::MaybeUninit::uninit();
    // SAFETY: tcgetattr initializes attrs on success for the same live stdin.
    unsafe {
        if libc::tcgetattr(libc::STDIN_FILENO, attrs.as_mut_ptr()) == -1 {
            return Err(io::Error::last_os_error());
        }
        let mut attrs = attrs.assume_init();
        attrs.c_cc[libc::VMIN] = 0;
        attrs.c_cc[libc::VTIME] = 1;
        if libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &attrs) == -1 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

struct TerminalSession(
    Terminal<CrosstermBackend<Box<dyn Write>>>,
    #[cfg(target_os = "macos")] keyboard::EnglishInput,
);

impl TerminalSession {
    fn enter() -> io::Result<Self> {
        terminal::enable_raw_mode()?;
        let mut output: Box<dyn Write> = Box::new(io::stdout());
        let mut entered = false;
        let setup = (|| {
            bound_terminal_reads()?;
            execute!(output, EnterAlternateScreen)?;
            entered = true;
            execute!(output, Hide)?;
            #[cfg(target_os = "macos")]
            execute!(output, EnableFocusChange)?;
            Terminal::new(CrosstermBackend::new(output))
        })();
        match setup {
            Ok(terminal) => Ok(Self(
                terminal,
                #[cfg(target_os = "macos")]
                keyboard::EnglishInput::enter(),
            )),
            Err(error) => {
                Self::restore(entered);
                Err(error)
            }
        }
    }

    fn restore(entered: bool) {
        if io::stdout().is_terminal() {
            #[cfg(target_os = "macos")]
            let _ = execute!(io::stdout(), DisableFocusChange);
            if entered {
                let _ = clear_app_screen();
            }
            // Attempt every restoration step even if an earlier terminal write failed.
            let _ = execute!(io::stdout(), LeaveAlternateScreen);
            let _ = execute!(io::stdout(), Show);
        }
        let _ = terminal::disable_raw_mode();
    }
}

fn clear_app_screen() -> io::Result<()> {
    let (_, rows) = terminal::size()?;
    let mut output = io::stdout().lock();
    queue!(output, ResetColor)?;
    // Erasing the whole display can put it in iTerm2's scrollback. Erase each line
    // instead, without scrolling or purging the user's earlier shell output.
    for row in 0..rows {
        queue!(output, MoveTo(0, row), Clear(ClearType::CurrentLine))?;
    }
    execute!(output, MoveTo(0, 0))
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        // We restore the cursor ourselves. Ratatui's subsequent Drop would
        // otherwise panic reporting a failed cursor write to a revoked stderr.
        *self.0.backend_mut() = CrosstermBackend::new(Box::new(io::sink()));
        Self::restore(true);
    }
}

fn sync_cache(cache: &mut Option<StatusCache>, store: &ProfileStore, ui: &mut Ui) -> bool {
    let next = StatusCache::open(&store.paths.config, &store.paths.credentials).ok();
    let unchanged = match (cache.as_ref(), next.as_ref()) {
        (Some(current), Some(next)) => current.same_source(next),
        (None, None) => true,
        _ => false,
    };
    if unchanged {
        return false;
    }
    ui.restore_checks(
        next.as_ref()
            .and_then(|cache| cache.load().ok())
            .unwrap_or_default(),
    );
    *cache = next;
    true
}

fn enqueue_stale(store: &ProfileStore, ui: &Ui, refresh: &mut StatusRefresh) {
    let now = SystemTime::now();
    for profile in &store.profiles {
        if !ui.has_fresh_check(&profile.name, now) {
            refresh.enqueue(profile);
        }
    }
}

fn shares_sso_session(first: &Profile, second: &Profile) -> bool {
    let (profile::Auth::Sso(first), profile::Auth::Sso(second)) = (&first.auth, &second.auth)
    else {
        return false;
    };
    match (&first.session, &second.session) {
        (Some(first), Some(second)) => first == second,
        (None, None) => {
            first.start_url.is_some()
                && first.start_url == second.start_url
                && first.sso_region == second.sso_region
        }
        _ => false,
    }
}

fn record_check(check: FinishedCheck, cache: Option<&StatusCache>, ui: &mut Ui) {
    let language = ui.language();
    let (state, message) = match check.result {
        Ok(identity) => (
            CheckState::Verified {
                account: identity.account,
                arn: identity.arn,
            },
            language.text(
                "STS에서 인증 주체를 확인했습니다.",
                "Verified the caller identity with STS.",
            ),
        ),
        Err(aws::Error::Cancelled) => return,
        Err(error) => {
            let state = match error {
                aws::Error::Reauthenticate => CheckState::Reauth,
                _ => CheckState::Error,
            };
            (state, error.message(language))
        }
    };
    let result = CheckResult::new(state);
    let cache_error = cache.is_some_and(|cache| cache.write(&check.name, &result).is_err());
    ui.record_check(&check.name, result);
    if ui.is_browsing() && ui.selected_profile() == Some(check.name.as_str()) {
        if cache_error {
            ui.report(format!(
                "{message} {}",
                language.text(
                    "상태 캐시를 저장할 수 없습니다.",
                    "Could not save the status cache."
                )
            ));
        } else {
            ui.report(message);
        }
    }
}

fn current_shell_profile() -> String {
    env::var("AWS_DEFAULT_PROFILE")
        .or_else(|_| env::var("AWS_PROFILE"))
        .unwrap_or_else(|_| "default".into())
}

fn reload(store: &mut ProfileStore, ui: &mut Ui) -> bool {
    match ProfileStore::load(store.paths.clone()) {
        Ok(updated) => {
            *store = updated;
            true
        }
        Err(error) => {
            let language = ui.language();
            ui.report(format!(
                "{} {}",
                language.text(
                    "AWS 설정을 다시 읽을 수 없습니다.",
                    "Could not reload the AWS configuration."
                ),
                locale::display_profile_error(language, &error),
            ));
            false
        }
    }
}

fn run(language: Language) -> io::Result<()> {
    let mut tunnels = connect::TunnelManager::default();
    let mut cache = None;
    let result = run_ui(language, &mut tunnels, &mut cache);
    for warning in tunnels.shutdown() {
        let _ = writeln!(io::stderr(), "awsctl: {}", warning.message(language));
    }
    if save_tunnel_history(cache.as_ref(), &mut tunnels).is_err() {
        let _ = writeln!(io::stderr(), "awsctl: {}", tunnel_history_error(language));
    }
    // A window can disappear during a draw as well as during input polling.
    match result {
        Err(error)
            if matches!(
                error.raw_os_error(),
                Some(libc::EIO | libc::ENOTTY | libc::ENXIO)
            ) && !terminal_connected() =>
        {
            Ok(())
        }
        other => other,
    }
}

fn save_tunnel_history(
    cache: Option<&StatusCache>,
    tunnels: &mut connect::TunnelManager,
) -> io::Result<()> {
    let opened = tunnels.take_opened();
    if let Some(cache) = cache.filter(|_| !opened.is_empty()) {
        cache.remember_opened_tunnels(&opened)?;
    }
    Ok(())
}

fn tunnel_history_error(language: Language) -> &'static str {
    language.text(
        "터널 이력을 저장하지 못했습니다.",
        "Could not save tunnel history.",
    )
}

fn run_ui(
    language: Language,
    tunnels: &mut connect::TunnelManager,
    cache: &mut Option<StatusCache>,
) -> io::Result<()> {
    if !terminal_connected() {
        return Err(io::Error::other(language.text(
            "awsctl을 터미널에서 실행해 주세요. 사용법은 awsctl --help로 확인할 수 있습니다.",
            "Run awsctl in a terminal. See awsctl --help for usage.",
        )));
    }
    let mut store = ProfileStore::load(ConfigPaths::from_env()?)?;
    let active_profile = current_shell_profile();
    let mut ui = Ui::new(active_profile.clone(), language);
    let interrupted = Arc::new(AtomicBool::new(false));
    flag::register(SIGINT, interrupted.clone())?;
    let terminating = Arc::new(AtomicBool::new(false));
    for signal in [SIGTERM, SIGHUP] {
        flag::register(signal, terminating.clone())?;
        flag::register(signal, interrupted.clone())?;
    }
    let mut discovery = ec2::Discovery::default();
    let mut discovery_requested = false;

    sync_cache(cache, &store, &mut ui);
    if let Some(regions) = cache
        .as_ref()
        .and_then(|cache| cache.load_ec2_regions().ok())
    {
        ui.restore_ec2_regions(regions);
    }
    if let Some(mut history) = cache
        .as_ref()
        .and_then(|cache| cache.load_tunnel_history().ok())
    {
        history.retain(|route| find_profile(&store, &route.target.scope.profile).is_some());
        tunnels.restore_history(history);
        ui.set_tunnels(tunnels.items());
    }
    let mut refresh = StatusRefresh::default();
    enqueue_stale(&store, &ui, &mut refresh);
    if let Some(profile) = find_profile(&store, &active_profile)
        && !ui.has_fresh_check(&profile.name, SystemTime::now())
    {
        refresh.prioritize(profile);
    }

    let mut terminal = TerminalSession::enter()?;
    let mut redraw = true;
    let mut last_draw = Instant::now();
    loop {
        if interrupted.load(Ordering::Relaxed) || terminating.load(Ordering::Relaxed) {
            return Ok(());
        }
        #[cfg(target_os = "macos")]
        terminal.1.refresh(ui.text_focused());
        enqueue_stale(&store, &ui, &mut refresh);
        for check in refresh.update() {
            if terminating.load(Ordering::Relaxed) || !terminal_connected() {
                return Ok(());
            }
            record_check(check, cache.as_ref(), &mut ui);
            redraw = true;
        }
        if let Some((scope, result)) = discovery.poll() {
            ui.apply_inventory(scope, result);
            redraw = true;
        }
        if tunnels.has_active() && tunnels.poll() {
            ui.set_tunnels(tunnels.items());
            redraw = true;
        }
        if save_tunnel_history(cache.as_ref(), tunnels).is_err() {
            ui.report(tunnel_history_error(language));
            redraw = true;
        }
        redraw |= ui.expire_notice(Instant::now());
        if redraw || last_draw.elapsed() >= Duration::from_secs(1) {
            let size = terminal.0.size()?;
            let area = terminal.0.get_frame().area();
            if size.width != area.width || size.height != area.height {
                // Ratatui clears the display on resize. Blank the old frame first.
                clear_app_screen()?;
            }
            let checking: HashSet<_> = refresh.pending_names().collect();
            terminal.0.draw(|frame| ui.draw(frame, &store, &checking))?;
            redraw = false;
            last_draw = Instant::now();
        }
        // A closed PTY can report EOF or an I/O error without delivering
        // SIGHUP to us. Check the descriptors before dispatching any input.
        let ready = event::poll(Duration::from_millis(100));
        if !terminal_connected() || terminating.load(Ordering::Relaxed) {
            return Ok(());
        }
        if !ready? {
            continue;
        }
        redraw = true;
        let key = match event::read()? {
            Event::Key(key) => key,
            #[cfg(target_os = "macos")]
            Event::FocusGained => {
                terminal.1.focus_changed(true, ui.text_focused());
                continue;
            }
            #[cfg(target_os = "macos")]
            Event::FocusLost => {
                terminal.1.focus_changed(false, ui.text_focused());
                continue;
            }
            _ => continue,
        };
        let action = ui.handle_key(key, &store);
        #[cfg(target_os = "macos")]
        terminal.1.input(ui.text_focused());
        if discovery_requested && ui.inventory_scope().is_none() {
            discovery.clear();
            discovery_requested = false;
        }
        let Some(action) = action else {
            continue;
        };

        match action {
            Action::Quit => return Ok(()),
            Action::LoadInstances { scope, remember } => {
                if remember
                    && cache.as_ref().is_some_and(|cache| {
                        cache
                            .remember_ec2_region(&scope.profile, &scope.region)
                            .is_err()
                    })
                {
                    ui.report(language.text(
                        "최근 EC2 리전을 저장하지 못했습니다.",
                        "Could not save the last EC2 region.",
                    ));
                }
                discovery.request(scope);
                discovery_requested = true;
            }
            Action::StartTunnel(request) => {
                if find_profile(&store, &request.target.scope.profile).is_none() {
                    ui.report(language.text(
                        "터널 이력의 AWS 프로필을 찾을 수 없습니다.",
                        "The AWS profile for this tunnel is missing.",
                    ));
                    continue;
                }
                match tunnels.start(request) {
                    Ok(()) => ui.report(language.text(
                        "백그라운드 연결을 시작했습니다. t에서 확인하세요.",
                        "Starting tunnel in the background. Press t for status.",
                    )),
                    Err(error) => ui.report(error.message(language)),
                }
                ui.set_tunnels(tunnels.items());
            }
            Action::StopTunnel(id) => {
                tunnels.stop(id);
                ui.set_tunnels(tunnels.items());
            }
            Action::RunShell(request) => {
                drop(terminal);
                let result = connect::run_shell(&request, &interrupted);
                if terminating.load(Ordering::Relaxed) || !terminal_connected() {
                    return Ok(());
                }
                interrupted.store(false, Ordering::Relaxed);
                terminal = TerminalSession::enter()?;
                match result {
                    Ok(()) => {
                        ui.report(language.text("셸 세션을 닫았습니다.", "Shell session closed."))
                    }
                    Err(error) => ui.report(error.message(language)),
                }
            }
            Action::Check(name) => {
                if let Some(profile) = find_profile(&store, &name) {
                    refresh.prioritize(profile);
                    ui.report(language.text(
                        "선택한 프로필의 STS 상태를 확인합니다.",
                        "Checking the selected profile with STS.",
                    ));
                }
            }
            Action::CheckAll => {
                if reload(&mut store, &mut ui) {
                    if sync_cache(cache, &store, &mut ui) {
                        refresh.clear();
                    }
                    for profile in &store.profiles {
                        refresh.enqueue(profile);
                    }
                    ui.report(language.text(
                        "전체 프로필의 STS 상태를 다시 확인합니다.",
                        "Rechecking all profiles with STS.",
                    ));
                }
            }
            Action::Login(name) => {
                let Some(profile) = find_profile(&store, &name) else {
                    continue;
                };
                refresh.clear();
                drop(terminal);
                let result = aws::login(profile, &interrupted, language);
                if terminating.load(Ordering::Relaxed) || !terminal_connected() {
                    return Ok(());
                }
                interrupted.store(false, Ordering::Relaxed);
                terminal = TerminalSession::enter()?;
                match result {
                    Ok(()) => {
                        if reload(&mut store, &mut ui) {
                            sync_cache(cache, &store, &mut ui);
                            enqueue_stale(&store, &ui, &mut refresh);
                            if let Some(profile) = find_profile(&store, &name) {
                                for related in &store.profiles {
                                    if shares_sso_session(profile, related) {
                                        refresh.enqueue(related);
                                    }
                                }
                                refresh.prioritize(profile);
                            } else {
                                ui.report(language.text(
                                    "로그인 후 프로필을 다시 찾을 수 없습니다.",
                                    "The profile could not be found after login.",
                                ));
                            }
                        }
                    }
                    Err(error) => {
                        ui.report(error.message(language));
                        enqueue_stale(&store, &ui, &mut refresh);
                    }
                }
            }
            Action::OpenPortal(ref name) | Action::OpenConsole(ref name) => {
                let Some(profile) = find_profile(&store, name) else {
                    continue;
                };
                let destination = if matches!(action, Action::OpenPortal(_)) {
                    aws::portal(profile)
                } else {
                    aws::console(profile)
                };
                match destination.and_then(|url| aws::open_browser(&url)) {
                    Ok(()) => ui.report(language.text(
                        "기본 브라우저에서 열었습니다.",
                        "Opened in the default browser.",
                    )),
                    Err(error) => ui.report(error.message(language)),
                }
            }
            Action::Save {
                original_name,
                input,
            } => {
                refresh.clear();
                match store.save(original_name.as_deref(), &input) {
                    Ok(()) => {
                        ui.finish_edit(Some(&input.name));
                        if reload(&mut store, &mut ui) {
                            sync_cache(cache, &store, &mut ui);
                            enqueue_stale(&store, &ui, &mut refresh);
                            ui.report(language.text(
                                "프로필 설정을 저장했습니다.",
                                "Saved the profile settings.",
                            ));
                        }
                    }
                    Err(error) => {
                        ui.report(locale::display_profile_error(language, &error));
                        enqueue_stale(&store, &ui, &mut refresh);
                    }
                }
            }
            Action::Remove(name) => {
                refresh.clear();
                match store.remove(&name) {
                    Ok(removal) => {
                        ui.finish_edit(None);
                        if reload(&mut store, &mut ui) {
                            sync_cache(cache, &store, &mut ui);
                            enqueue_stale(&store, &ui, &mut refresh);
                            let message = match removal {
                                Removal::Config
                                    if find_profile(&store, &name)
                                        .is_some_and(|profile| profile.has_credentials) =>
                                {
                                    language.text(
                                        "설정을 삭제하고 키를 보존했습니다. d로 로컬 키도 삭제할 수 있습니다.",
                                        "Removed the configuration and kept the keys. Press d to delete the local keys too.",
                                    )
                                }
                                Removal::Config => language.text("선택한 프로필의 설정을 삭제했습니다.", "Removed the selected profile configuration."),
                                Removal::Credentials => language.text(
                                    "로컬 credentials의 키를 백업 없이 삭제했습니다.",
                                    "Deleted the local credentials keys without a backup.",
                                ),
                            };
                            ui.report(message);
                        }
                    }
                    Err(error) => {
                        ui.report(locale::display_profile_error(language, &error));
                        enqueue_stale(&store, &ui, &mut refresh);
                    }
                }
            }
        }
    }
}

fn find_profile<'a>(store: &'a ProfileStore, name: &str) -> Option<&'a Profile> {
    store.profiles.iter().find(|profile| profile.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_and_argument_errors_follow_the_selected_language() {
        assert!(help(Language::Korean).contains("사용법:"));
        assert!(help(Language::English).contains("Usage:"));
        for language in [Language::Korean, Language::English] {
            for command in ["awsctl", "awsctl --help", "awsctl --version"] {
                assert!(help(language).contains(command));
            }
            assert!(unexpected_arguments(language).contains("awsctl --help"));
        }
        assert_eq!(
            unexpected_arguments(Language::English),
            "awsctl: unexpected arguments. See awsctl --help."
        );
        assert!(unexpected_arguments(Language::Korean).contains("알 수 없는 인자"));
    }

    #[test]
    fn automatic_refresh_only_enqueues_expired_or_missing_results_once() {
        let temp = tempfile::tempdir().unwrap();
        let paths = ConfigPaths {
            config: temp.path().join("config"),
            credentials: temp.path().join("credentials"),
        };
        std::fs::write(
            &paths.config,
            "[profile fresh]\n[profile expired]\n[profile missing]\n",
        )
        .unwrap();
        let store = ProfileStore::load(paths).unwrap();
        let mut ui = Ui::new("fresh".into(), Language::Korean);
        ui.record_check("fresh", CheckResult::new(CheckState::Error));
        ui.record_check(
            "expired",
            CheckResult {
                state: CheckState::Error,
                checked_at: SystemTime::UNIX_EPOCH,
            },
        );
        let mut refresh = StatusRefresh::default();
        enqueue_stale(&store, &ui, &mut refresh);
        enqueue_stale(&store, &ui, &mut refresh);
        let mut names = refresh.pending_names().collect::<Vec<_>>();
        names.sort_unstable();
        assert_eq!(names, vec!["expired", "missing"]);
        ui.record_check("expired", CheckResult::new(CheckState::Error));
        ui.record_check("missing", CheckResult::new(CheckState::Reauth));
        refresh.clear();
        enqueue_stale(&store, &ui, &mut refresh);
        assert_eq!(refresh.pending_names().count(), 0);
    }
}
