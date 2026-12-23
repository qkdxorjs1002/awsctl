#![cfg(target_os = "macos")]

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::FromRawFd;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command};
use std::thread;
use std::time::{Duration, Instant};

struct Session {
    master: Option<File>,
    child: Child,
    output: Vec<u8>,
}

impl Session {
    fn start(home: &Path, controlling: bool) -> Self {
        // Avoid a concurrent test inheriting this master between openpty and
        // setting FD_CLOEXEC, which would prevent the intended hangup.
        static SPAWN: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let guard = SPAWN.lock().unwrap();
        let (mut master, mut slave) = (-1, -1);
        let mut size = libc::winsize {
            ws_row: 24,
            ws_col: 100,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: openpty initializes two owned descriptors on success. Neither
        // original descriptor may be inherited by the child on exec.
        let (master, slave) = unsafe {
            assert_eq!(
                libc::openpty(
                    &mut master,
                    &mut slave,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut size
                ),
                0
            );
            for fd in [master, slave] {
                assert_eq!(libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC), 0);
            }
            assert_eq!(libc::fcntl(master, libc::F_SETFL, libc::O_NONBLOCK), 0);
            (File::from_raw_fd(master), File::from_raw_fd(slave))
        };
        let mut command = Command::new(env!("CARGO_BIN_EXE_awsctl"));
        command
            .env_clear()
            .env("HOME", home)
            .env("PATH", home)
            .env("CI", "1")
            .env("TERM", "xterm-256color")
            .current_dir(home)
            .stdin(slave.try_clone().unwrap())
            .stdout(slave.try_clone().unwrap())
            .stderr(slave);
        // SAFETY: only set up the child session and its private controlling tty.
        unsafe {
            command.pre_exec(move || {
                if libc::setsid() == -1
                    || (controlling && libc::ioctl(0, libc::TIOCSCTTY.into(), 0) == -1)
                {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut session = Self {
            master: Some(master),
            child: command.spawn().unwrap(),
            output: Vec::new(),
        };
        drop(command);
        drop(guard);
        // Wait for the first frame, not just the alternate-screen switch.
        session.until(|s| s.output.windows(6).filter(|w| *w == b"\x1b[?25l").count() >= 2);
        session
    }

    fn until(&mut self, mut ready: impl FnMut(&mut Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(master) = &mut self.master {
                let mut buf = [0; 8192];
                match master.read(&mut buf) {
                    Ok(n) => self.output.extend_from_slice(&buf[..n]),
                    Err(e)
                        if e.kind() == io::ErrorKind::WouldBlock
                            || e.raw_os_error() == Some(libc::EIO) => {}
                    Err(e) => panic!("PTY read failed: {e}"),
                }
            }
            if ready(self) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for awsctl, status {:?}",
                self.child.try_wait()
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn send(&mut self, input: &[u8]) {
        self.master.as_mut().unwrap().write_all(input).unwrap();
    }

    fn close(&mut self) {
        assert!(self.child.try_wait().unwrap().is_none());
        self.master.take();
        self.expect_success();
    }

    fn expect_success(&mut self) {
        self.until(|s| s.child.try_wait().unwrap().is_some());
        let status = self.child.wait().unwrap();
        assert!(status.success(), "unexpected exit {status}");
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.master.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn closing_the_terminal_exits_with_or_without_sighup() {
    let home = tempfile::tempdir().unwrap();
    for controlling in [true, false] {
        let mut session = Session::start(home.path(), controlling);
        thread::sleep(Duration::from_millis(50));
        session.close();
    }
}

#[test]
fn incomplete_input_does_not_block_termination() {
    let home = tempfile::tempdir().unwrap();
    let mut session = Session::start(home.path(), true);
    session.send(b"\x1b[");
    thread::sleep(Duration::from_millis(50));
    // SAFETY: the child is ours and hasn't been reaped.
    assert_eq!(
        unsafe { libc::kill(session.child.id() as _, libc::SIGTERM) },
        0
    );
    session.expect_success();
}

#[test]
fn normal_quit_restores_the_screen() {
    let home = tempfile::tempdir().unwrap();
    let mut session = Session::start(home.path(), true);
    session.send(b"q");
    session.expect_success();
    let output = String::from_utf8_lossy(&session.output);
    assert!(output.contains("\x1b[?1049l\x1b[?25h"));
}

fn fake_aws(script: &str) -> tempfile::TempDir {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().unwrap();
    fs::create_dir(home.path().join(".aws")).unwrap();
    fs::write(
        home.path().join(".aws/config"),
        "[default]
sso_start_url = https://example.awsapps.com/start
sso_region = us-east-1
sso_account_id = 123456789012
sso_role_name = example
region = us-east-1
",
    )
    .unwrap();
    let cli = home.path().join("aws");
    fs::write(
        &cli,
        format!(
            "#!/bin/sh\nif [ \"$1\" = --version ]; then echo aws-cli/2.33.0; exit 0; fi\n{script}\n"
        ),
    )
    .unwrap();
    fs::set_permissions(cli, fs::Permissions::from_mode(0o700)).unwrap();
    home
}

fn expect_helper_gone(home: &Path) {
    let pid: libc::pid_t = std::fs::read_to_string(home.join("helper"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(pid > 1);
    let deadline = Instant::now() + Duration::from_secs(1);
    // SAFETY: signal 0 only checks whether the test's helper still exists.
    while unsafe { libc::kill(pid, 0) } == 0 {
        assert!(Instant::now() < deadline, "helper {pid} outlived awsctl");
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::ESRCH));
}

#[test]
fn completed_status_check_does_not_leave_a_credential_helper() {
    let home = fake_aws(
        r#"
        /bin/sleep 6 &
        echo $! > helper
        echo '{"Account":"123456789012","Arn":"arn:aws:iam::123456789012:user/test"}'
    "#,
    );
    let mut session = Session::start(home.path(), true);
    session.until(|_| home.path().join(".cache/awsctl/status-v1.json").exists());
    session.close();
    expect_helper_gone(home.path());
}

#[test]
fn closing_during_login_stops_the_entire_foreground_group() {
    let home = fake_aws(
        r#"
        [ "$1" = sso ] || exit 1
        trap '' INT HUP TERM
        /bin/sleep 6 &
        echo $! > helper
        wait
    "#,
    );
    let mut session = Session::start(home.path(), true);
    session.send(b"\r");
    session.until(|_| home.path().join("helper").exists());
    session.close();
    expect_helper_gone(home.path());
}

#[test]
fn terminal_close_does_not_wait_forever_on_a_busy_cache_lock() {
    let home = fake_aws(
        r#"
        echo '{"Account":"123456789012","Arn":"arn:aws:iam::123456789012:user/test"}'
        echo done > checked
    "#,
    );
    let cache = home.path().join(".cache/awsctl");
    std::fs::create_dir_all(&cache).unwrap();
    let lock = File::create(cache.join("status.lock")).unwrap();
    fs2::FileExt::lock_exclusive(&lock).unwrap();
    let mut session = Session::start(home.path(), true);
    session.until(|_| home.path().join("checked").exists());
    thread::sleep(Duration::from_millis(350));
    session.close();
    assert!(!cache.join("status-v1.json").exists());
}

#[test]
fn closing_during_a_status_check_cancels_its_helpers() {
    let home = fake_aws(
        r#"
        /bin/sleep 6 &
        echo $! > helper
        wait
    "#,
    );
    let mut session = Session::start(home.path(), true);
    session.until(|_| home.path().join("helper").exists());
    session.close();
    expect_helper_gone(home.path());
}

#[test]
fn successful_login_restores_foreground_input() {
    let home = fake_aws(
        r#"
        [ "$1" = sso ] || exit 1
        printf 'fixture-login-prompt'
        read -r response
        [ "$response" = ok ] && echo done > logged-in
    "#,
    );
    for controlling in [true, false] {
        let mut session = Session::start(home.path(), controlling);
        session.send(b"\r");
        session.until(|s| String::from_utf8_lossy(&s.output).contains("fixture-login-prompt"));
        session.send(b"ok\r");
        session.until(|s| {
            String::from_utf8_lossy(&s.output)
                .matches("\x1b[?1049h")
                .count()
                == 2
        });
        assert!(home.path().join("logged-in").exists());
        session.send(b"q");
        session.expect_success();
        std::fs::remove_file(home.path().join("logged-in")).unwrap();
    }
}

#[test]
fn closing_the_terminal_cleans_up_an_open_ssm_tunnel() {
    use std::fs;
    let home = fake_aws(
        r#"
        case "$*" in
          *"sts get-caller-identity"*) echo '{"Account":"123456789012","Arn":"arn:aws:iam::123456789012:user/test"}' ;;
          *"ssm start-session"*)
            echo 'Starting session with SessionId: test-session'
            echo 'Port 15432 opened for sessionId test-session.'
            /bin/sleep 6 &
            echo $! > helper
            wait ;;
          *"ssm terminate-session --session-id=test-session") echo done > terminated ;;
          *) exit 1 ;;
        esac
    "#,
    );
    let dir = home.path();
    fs::hard_link(dir.join("aws"), dir.join("session-manager-plugin")).unwrap();
    let cache = dir.join(".cache/awsctl");
    fs::create_dir_all(&cache).unwrap();
    let history = serde_json::json!([{
        "config":dir.join(".aws/config").as_os_str(),
        "credentials":dir.join(".aws/credentials").as_os_str(),
        "routes":[{
            "target":{"scope":{"profile":"default","region":"us-east-1"},
                "account":"123456789012","id":"i-0123456789abcdef0","name":"test"},
            "local_port":15432,"remote_port":5432,"mode":"SsmInstance"
        }]
    }]);
    fs::write(cache.join("tunnel-history-v1.json"), history.to_string()).unwrap();
    let mut session = Session::start(dir, true);
    session.send(b"tr\r");
    session.until(|_| cache.join("tunnel-history.lock").exists() && dir.join("helper").exists());
    session.close();
    expect_helper_gone(dir);
    assert!(dir.join("terminated").exists());
}
