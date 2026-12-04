mod aws;
#[cfg(target_os = "macos")]
mod keyboard;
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
use profile::{ConfigPaths, Profile, ProfileStore, Removal};
use ratatui::{Terminal, backend::CrosstermBackend};
use signal_hook::{consts::SIGINT, flag};
use status_cache::{CheckResult, CheckState, StatusCache};
use status_refresh::{FinishedCheck, StatusRefresh};
use std::collections::HashSet;
use std::env;
use std::io::{self, IsTerminal, Stdout};
use std::process::ExitCode;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant, SystemTime};
use ui::{Action, Ui};

const VERSION: &str = concat!("awsctl ", env!("CARGO_PKG_VERSION"));
const HELP: &str = "\
awsctl — AWS CLI profile manager

Usage:
  awsctl              Open the terminal interface
  awsctl --help       Show this help
  awsctl --version    Show the version
";

fn main() -> ExitCode {
    let mut arguments = env::args_os().skip(1);
    let argument = arguments.next();
    if arguments.next().is_some() {
        eprintln!("awsctl: unexpected arguments. See awsctl --help.");
        return ExitCode::from(2);
    }

    match argument.as_deref() {
        Some(argument) if argument == "--help" || argument == "-h" => print!("{HELP}"),
        Some(argument) if argument == "--version" || argument == "-V" => println!("{VERSION}"),
        None => {
            if let Err(error) = run() {
                eprintln!("awsctl: {error}");
                return ExitCode::FAILURE;
            }
        }
        Some(_) => {
            eprintln!("awsctl: unexpected arguments. See awsctl --help.");
            return ExitCode::from(2);
        }
    }
    ExitCode::SUCCESS
}

struct TerminalSession(
    Terminal<CrosstermBackend<Stdout>>,
    #[cfg(target_os = "macos")] keyboard::EnglishInput,
);

impl TerminalSession {
    fn enter() -> io::Result<Self> {
        terminal::enable_raw_mode()?;
        let mut output = io::stdout();
        let mut entered = false;
        let setup = (|| {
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
        #[cfg(target_os = "macos")]
        let _ = execute!(io::stdout(), DisableFocusChange);
        if entered {
            let _ = clear_app_screen();
        }
        // Attempt every restoration step even if an earlier terminal write failed.
        let _ = execute!(io::stdout(), LeaveAlternateScreen);
        let _ = execute!(io::stdout(), Show);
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
    let (state, message) = match check.result {
        Ok(identity) => (
            CheckState::Verified {
                account: identity.account,
                arn: identity.arn,
            },
            "STS에서 인증 주체를 확인했습니다.",
        ),
        Err(aws::Error::Cancelled) => return,
        Err(error) => {
            let state = match error {
                aws::Error::Reauthenticate => CheckState::Reauth,
                _ => CheckState::Error,
            };
            (state, error.message())
        }
    };
    let result = CheckResult::new(state);
    let cache_error = cache.is_some_and(|cache| cache.write(&check.name, &result).is_err());
    ui.record_check(&check.name, result);
    if ui.is_browsing() && ui.selected_profile() == Some(check.name.as_str()) {
        if cache_error {
            ui.report(format!("{message} 상태 캐시를 저장할 수 없습니다."));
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
            ui.report(format!("AWS 설정을 다시 읽을 수 없습니다. {error}"));
            false
        }
    }
}

fn run() -> io::Result<()> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(io::Error::other(
            "awsctl을 터미널에서 실행해 주세요. 사용법은 awsctl --help로 확인할 수 있습니다.",
        ));
    }
    let mut store = ProfileStore::load(ConfigPaths::from_env()?)?;
    let active_profile = current_shell_profile();
    let mut ui = Ui::new(active_profile.clone());
    let interrupted = Arc::new(AtomicBool::new(false));
    flag::register(SIGINT, interrupted.clone())?;

    let mut cache = None;
    sync_cache(&mut cache, &store, &mut ui);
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
        if interrupted.load(Ordering::Relaxed) {
            return Ok(());
        }
        enqueue_stale(&store, &ui, &mut refresh);
        for check in refresh.update() {
            record_check(check, cache.as_ref(), &mut ui);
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
        if !event::poll(Duration::from_millis(100))? {
            continue;
        }
        redraw = true;
        let key = match event::read()? {
            Event::Key(key) => key,
            #[cfg(target_os = "macos")]
            Event::FocusGained => {
                terminal.1.activate();
                continue;
            }
            _ => continue,
        };
        let Some(action) = ui.handle_key(key, &store) else {
            continue;
        };

        match action {
            Action::Quit => return Ok(()),
            Action::Check(name) => {
                if let Some(profile) = find_profile(&store, &name) {
                    refresh.prioritize(profile);
                    ui.report("선택한 프로필의 STS 상태를 확인합니다.");
                }
            }
            Action::CheckAll => {
                if reload(&mut store, &mut ui) {
                    if sync_cache(&mut cache, &store, &mut ui) {
                        refresh.clear();
                    }
                    for profile in &store.profiles {
                        refresh.enqueue(profile);
                    }
                    ui.report("전체 프로필의 STS 상태를 다시 확인합니다.");
                }
            }
            Action::Login(name) => {
                let Some(profile) = find_profile(&store, &name) else {
                    continue;
                };
                refresh.clear();
                drop(terminal);
                let result = aws::login(profile, &interrupted);
                interrupted.store(false, Ordering::Relaxed);
                terminal = TerminalSession::enter()?;
                match result {
                    Ok(()) => {
                        if reload(&mut store, &mut ui) {
                            sync_cache(&mut cache, &store, &mut ui);
                            enqueue_stale(&store, &ui, &mut refresh);
                            if let Some(profile) = find_profile(&store, &name) {
                                for related in &store.profiles {
                                    if shares_sso_session(profile, related) {
                                        refresh.enqueue(related);
                                    }
                                }
                                refresh.prioritize(profile);
                            } else {
                                ui.report("로그인 후 프로필을 다시 찾을 수 없습니다.");
                            }
                        }
                    }
                    Err(error) => {
                        ui.report(error.message());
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
                    Ok(()) => ui.report("기본 브라우저에서 열었습니다."),
                    Err(error) => ui.report(error.message()),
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
                            sync_cache(&mut cache, &store, &mut ui);
                            enqueue_stale(&store, &ui, &mut refresh);
                            ui.report("프로필 설정을 저장했습니다.");
                        }
                    }
                    Err(error) => {
                        ui.report(error.to_string());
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
                            sync_cache(&mut cache, &store, &mut ui);
                            enqueue_stale(&store, &ui, &mut refresh);
                            let message = match removal {
                                Removal::Config
                                    if find_profile(&store, &name)
                                        .is_some_and(|profile| profile.has_credentials) =>
                                {
                                    "설정을 삭제하고 키를 보존했습니다. d로 로컬 키도 삭제할 수 있습니다."
                                }
                                Removal::Config => "선택한 프로필의 설정을 삭제했습니다.",
                                Removal::Credentials => {
                                    "로컬 credentials의 키를 백업 없이 삭제했습니다."
                                }
                            };
                            ui.report(message);
                        }
                    }
                    Err(error) => {
                        ui.report(error.to_string());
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
        let mut ui = Ui::new("fresh".into());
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
