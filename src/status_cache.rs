use crate::connect::TunnelRequest;
use crate::profile::{resolved, same_file};
use fs2::FileExt;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::env;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{self, Path, PathBuf};
use std::time::{Duration, SystemTime};
use tempfile::NamedTempFile;

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};

const DATA_FILE: &str = "status-v1.json";
const LOCK_FILE: &str = "status.lock";
const EC2_REGIONS_FILE: &str = "ec2-regions-v1.json";
const EC2_REGIONS_LOCK: &str = "ec2-regions.lock";
const TUNNEL_HISTORY_FILE: &str = "tunnel-history-v1.json";
const TUNNEL_HISTORY_LOCK: &str = "tunnel-history.lock";
const TUNNEL_HISTORY_LIMIT: usize = 20;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum CheckState {
    Verified { account: String, arn: String },
    Reauth,
    Error,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CheckResult {
    pub state: CheckState,
    pub checked_at: SystemTime,
}

impl CheckResult {
    pub fn new(state: CheckState) -> Self {
        Self {
            state,
            checked_at: SystemTime::now(),
        }
    }

    pub fn is_fresh(&self, now: SystemTime) -> bool {
        let ttl = match self.state {
            CheckState::Verified { .. } => Duration::from_secs(300),
            CheckState::Reauth | CheckState::Error => Duration::from_secs(60),
        };
        now.duration_since(self.checked_at)
            .is_ok_and(|age| age < ttl)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct Stamp {
    length: u64,
    #[cfg(not(unix))]
    modified: SystemTime,
    #[cfg(unix)]
    modified: (i64, i64),
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
    #[cfg(unix)]
    changed: (i64, i64),
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct SourceFile {
    // OsString preserves non-UTF-8 config overrides through JSON serialization.
    path: OsString,
    stamp: Option<Stamp>,
}

impl SourceFile {
    fn read(path: &Path) -> io::Result<Self> {
        let path = path::absolute(path)?;
        let stamp = match fs::metadata(&path) {
            Ok(m) => Some(Stamp {
                length: m.len(),
                #[cfg(not(unix))]
                modified: m.modified()?,
                #[cfg(unix)]
                modified: (m.mtime(), m.mtime_nsec()),
                #[cfg(unix)]
                device: m.dev(),
                #[cfg(unix)]
                inode: m.ino(),
                #[cfg(unix)]
                changed: (m.ctime(), m.ctime_nsec()),
            }),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        Ok(Self {
            path: path.into_os_string(),
            stamp,
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct Source {
    config: SourceFile,
    credentials: SourceFile,
}

impl Source {
    fn read(config: &Path, credentials: &Path) -> io::Result<Self> {
        Ok(Self {
            config: SourceFile::read(config)?,
            credentials: SourceFile::read(credentials)?,
        })
    }

    fn current(&self) -> io::Result<bool> {
        Ok(*self == Self::read(self.config.path.as_ref(), self.credentials.path.as_ref())?)
    }

    fn same_paths(&self, other: &Self) -> bool {
        self.config.path == other.config.path && self.credentials.path == other.credentials.path
    }
}

#[derive(Serialize, Deserialize)]
struct Scope {
    source: Source,
    checks: HashMap<String, CheckResult>,
}

#[derive(Serialize, Deserialize)]
struct RegionScope {
    config: OsString,
    credentials: OsString,
    regions: HashMap<String, String>,
}

impl RegionScope {
    fn matches(&self, source: &Source) -> bool {
        self.config == source.config.path && self.credentials == source.credentials.path
    }
}

#[derive(Serialize, Deserialize)]
struct TunnelHistoryScope {
    config: OsString,
    credentials: OsString,
    // Most recent open event first.
    routes: Vec<TunnelRequest>,
}

impl TunnelHistoryScope {
    fn matches(&self, source: &Source) -> bool {
        self.config == source.config.path && self.credentials == source.credentials.path
    }
}

fn recent_tunnels(requests: impl IntoIterator<Item = TunnelRequest>) -> Vec<TunnelRequest> {
    let mut routes = Vec::new();
    for request in requests {
        if request.validate().is_ok() && !routes.iter().any(|route| request.same_route(route)) {
            routes.push(request);
            if routes.len() == TUNNEL_HISTORY_LIMIT {
                break;
            }
        }
    }
    routes
}

#[derive(Clone, Debug)]
pub struct StatusCache {
    dir: PathBuf,
    source: Source,
}

fn cache_dir(xdg: Option<OsString>, home: Option<OsString>) -> io::Result<PathBuf> {
    let base = xdg
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            home.map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .map(|p| p.join(".cache"))
        })
        .ok_or_else(|| io::Error::other("Cannot resolve the user cache directory."))?;
    Ok(base.join("awsctl"))
}

impl StatusCache {
    pub fn open(config: &Path, credentials: &Path) -> io::Result<Self> {
        Self::at(
            cache_dir(env::var_os("XDG_CACHE_HOME"), env::var_os("HOME"))?,
            config,
            credentials,
        )
    }

    fn at(dir: PathBuf, config: &Path, credentials: &Path) -> io::Result<Self> {
        Ok(Self {
            dir,
            source: Source::read(config, credentials)?,
        })
    }

    pub fn same_source(&self, other: &Self) -> bool {
        self.source == other.source
    }

    fn check_paths(&self, data_file: &str, lock_file: &str) -> io::Result<()> {
        let dir = resolved(&self.dir)?;
        let data = resolved(&dir.join(data_file))?;
        let lock = resolved(&dir.join(lock_file))?;
        for file in [&self.source.config, &self.source.credentials] {
            let aws_path = resolved(file.path.as_ref())?;
            if dir.starts_with(&aws_path)
                || same_file(&aws_path, &data)
                || same_file(&aws_path, &lock)
            {
                return Err(io::Error::other(
                    "Status cache path conflicts with an AWS file.",
                ));
            }
        }
        Ok(())
    }

    fn records<T: DeserializeOwned>(&self, data_file: &str) -> io::Result<Vec<T>> {
        match fs::read(self.dir.join(data_file)) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes).unwrap_or_default()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }

    pub fn load(&self) -> io::Result<HashMap<String, CheckResult>> {
        self.check_paths(DATA_FILE, LOCK_FILE)?;
        let records = self.records::<Scope>(DATA_FILE)?;
        if self.source.current()?
            && let Some(scope) = records.into_iter().find(|s| s.source == self.source)
        {
            return Ok(scope.checks);
        }
        Ok(HashMap::new())
    }

    fn lock(&self, data_file: &str, lock_file: &str) -> io::Result<File> {
        self.check_paths(data_file, lock_file)?;
        let mut dirs = fs::DirBuilder::new();
        dirs.recursive(true);
        #[cfg(unix)]
        dirs.mode(0o700);
        dirs.create(&self.dir)?;

        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        let lock = options.open(self.dir.join(lock_file))?;
        lock.lock_exclusive()?;
        Ok(lock)
    }

    fn prepare_records<T: Serialize>(&self, records: &[T]) -> io::Result<NamedTempFile> {
        let mut file = NamedTempFile::new_in(&self.dir)?;
        serde_json::to_writer(&mut file, records)?;
        file.as_file().sync_all()?;
        Ok(file)
    }

    pub fn write(&self, name: &str, result: &CheckResult) -> io::Result<()> {
        let _lock = self.lock(DATA_FILE, LOCK_FILE)?;
        let mut records = self.records::<Scope>(DATA_FILE)?;
        let scope = match records
            .iter_mut()
            .find(|s| s.source.same_paths(&self.source))
        {
            Some(scope) => {
                if scope.source != self.source {
                    scope.source = self.source.clone();
                    scope.checks.clear();
                }
                scope
            }
            None => {
                records.push(Scope {
                    source: self.source.clone(),
                    checks: HashMap::new(),
                });
                records.last_mut().unwrap()
            }
        };
        if scope.checks.get(name).is_some_and(|existing| {
            existing.checked_at > result.checked_at && existing.checked_at <= SystemTime::now()
        }) {
            return Ok(());
        }
        scope.checks.insert(name.to_owned(), result.clone());

        let file = self.prepare_records(&records)?;
        // The check may have started before a reload or another process edited its AWS files.
        // Persist the captured generation only. Readers independently verify both source stamps.
        if !self.source.current()? {
            return Err(io::Error::other(
                "AWS files changed during the status check.",
            ));
        }
        file.persist(self.dir.join(DATA_FILE))?;
        Ok(())
    }

    pub fn load_ec2_regions(&self) -> io::Result<HashMap<String, String>> {
        self.check_paths(EC2_REGIONS_FILE, EC2_REGIONS_LOCK)?;
        Ok(self
            .records::<RegionScope>(EC2_REGIONS_FILE)?
            .into_iter()
            .find(|scope| scope.matches(&self.source))
            .map_or_else(HashMap::new, |scope| scope.regions))
    }

    pub fn remember_ec2_region(&self, profile: &str, region: &str) -> io::Result<()> {
        let _lock = self.lock(EC2_REGIONS_FILE, EC2_REGIONS_LOCK)?;
        let mut scopes = self.records::<RegionScope>(EC2_REGIONS_FILE)?;
        let scope = match scopes.iter_mut().find(|scope| scope.matches(&self.source)) {
            Some(scope) => scope,
            None => {
                scopes.push(RegionScope {
                    config: self.source.config.path.clone(),
                    credentials: self.source.credentials.path.clone(),
                    regions: HashMap::new(),
                });
                scopes.last_mut().unwrap()
            }
        };
        if scope
            .regions
            .get(profile)
            .is_some_and(|saved| saved == region)
        {
            return Ok(());
        }
        scope.regions.insert(profile.to_owned(), region.to_owned());
        self.prepare_records(&scopes)?
            .persist(self.dir.join(EC2_REGIONS_FILE))?;
        Ok(())
    }

    pub fn load_tunnel_history(&self) -> io::Result<Vec<TunnelRequest>> {
        self.check_paths(TUNNEL_HISTORY_FILE, TUNNEL_HISTORY_LOCK)?;
        Ok(self
            .records::<TunnelHistoryScope>(TUNNEL_HISTORY_FILE)?
            .into_iter()
            .find(|scope| scope.matches(&self.source))
            .map_or_else(Vec::new, |scope| recent_tunnels(scope.routes)))
    }

    pub fn remember_opened_tunnels(&self, opened: &[TunnelRequest]) -> io::Result<()> {
        if opened.is_empty() {
            return Ok(());
        }
        let _lock = self.lock(TUNNEL_HISTORY_FILE, TUNNEL_HISTORY_LOCK)?;
        let mut scopes = self.records::<TunnelHistoryScope>(TUNNEL_HISTORY_FILE)?;
        let scope = match scopes.iter_mut().find(|scope| scope.matches(&self.source)) {
            Some(scope) => scope,
            None => {
                scopes.push(TunnelHistoryScope {
                    config: self.source.config.path.clone(),
                    credentials: self.source.credentials.path.clone(),
                    routes: Vec::new(),
                });
                scopes.last_mut().unwrap()
            }
        };
        let previous = std::mem::take(&mut scope.routes);
        scope.routes = recent_tunnels(opened.iter().rev().cloned().chain(previous));
        self.prepare_records(&scopes)?
            .persist(self.dir.join(TUNNEL_HISTORY_FILE))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connect::TunnelMode;
    use crate::ec2;
    use std::thread;
    use std::time::UNIX_EPOCH;
    use tempfile::{TempDir, tempdir};

    fn cache(temp: &TempDir) -> StatusCache {
        StatusCache::at(
            temp.path().join("cache"),
            &temp.path().join("config"),
            &temp.path().join("credentials"),
        )
        .unwrap()
    }

    #[test]
    fn recent_regions_survive_cache_reopening_and_aws_file_updates() {
        let temp = tempdir().unwrap();
        let initial = cache(&temp);
        initial.remember_ec2_region("alpha", "eu-west-2").unwrap();
        initial.remember_ec2_region("beta", "us-east-1").unwrap();

        fs::write(
            &initial.source.config.path,
            "[default]\nregion = us-west-2\n",
        )
        .unwrap();
        let reopened = cache(&temp);
        assert_eq!(
            reopened.load_ec2_regions().unwrap(),
            HashMap::from([
                ("alpha".into(), "eu-west-2".into()),
                ("beta".into(), "us-east-1".into()),
            ])
        );
        reopened
            .write("alpha", &CheckResult::new(CheckState::Reauth))
            .unwrap();
        reopened.remember_ec2_region("alpha", "eu-west-3").unwrap();
        assert_eq!(reopened.load_ec2_regions().unwrap()["alpha"], "eu-west-3");
        assert_eq!(reopened.load().unwrap()["alpha"].state, CheckState::Reauth);
    }

    #[test]
    fn recent_regions_are_separate_for_each_aws_file_path_pair() {
        let temp = tempdir().unwrap();
        let initial = cache(&temp);
        let alternate = StatusCache::at(
            initial.dir.clone(),
            initial.source.config.path.as_ref(),
            &temp.path().join("alternate-credentials"),
        )
        .unwrap();

        thread::scope(|scope| {
            scope.spawn(|| initial.remember_ec2_region("alpha", "eu-west-1").unwrap());
            scope.spawn(|| initial.remember_ec2_region("beta", "eu-west-2").unwrap());
            scope.spawn(|| alternate.remember_ec2_region("alpha", "us-east-1").unwrap());
        });
        assert_eq!(initial.load_ec2_regions().unwrap()["alpha"], "eu-west-1");
        assert_eq!(initial.load_ec2_regions().unwrap()["beta"], "eu-west-2");
        assert_eq!(
            alternate.load_ec2_regions().unwrap(),
            HashMap::from([("alpha".into(), "us-east-1".into())])
        );
    }

    fn tunnel(local_port: u16) -> TunnelRequest {
        TunnelRequest {
            target: ec2::Target {
                scope: ec2::Scope {
                    profile: "fixture".into(),
                    region: "ap-northeast-2".into(),
                },
                account: "123456789012".into(),
                id: "i-0123456789abcdef0".into(),
                name: "original".into(),
            },
            local_port,
            remote_port: 5432,
            mode: TunnelMode::SsmInstance,
        }
    }

    #[test]
    fn tunnel_history_keeps_twenty_recent_routes_and_refreshes_duplicates() {
        let temp = tempdir().unwrap();
        let writer = cache(&temp);
        writer.remember_opened_tunnels(&[]).unwrap();
        assert!(writer.load_tunnel_history().unwrap().is_empty());
        assert!(!writer.dir.exists());

        let ports = 5400..5422;
        let request_batch: Vec<_> = ports.clone().map(tunnel).collect();
        writer.remember_opened_tunnels(&request_batch).unwrap();
        let mut renamed = tunnel(5402);
        renamed.target.name = "renamed".into();
        writer
            .remember_opened_tunnels(&[tunnel(5422), renamed])
            .unwrap();

        let history = writer.load_tunnel_history().unwrap();
        let expected: Vec<_> = std::iter::once(5402).chain((5404..=5422).rev()).collect();
        assert_eq!(
            history
                .iter()
                .map(|route| route.local_port)
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(history[0].target.name, "renamed");
    }

    #[test]
    fn tunnel_history_writes_merge_and_survive_reopening_with_the_same_paths() {
        let temp = tempdir().unwrap();
        let initial = cache(&temp);
        let alternate = StatusCache::at(
            initial.dir.clone(),
            initial.source.config.path.as_ref(),
            &temp.path().join("alternate-credentials"),
        )
        .unwrap();
        thread::scope(|scope| {
            scope.spawn(|| initial.remember_opened_tunnels(&[tunnel(5400)]).unwrap());
            scope.spawn(|| initial.remember_opened_tunnels(&[tunnel(5401)]).unwrap());
            scope.spawn(|| alternate.remember_opened_tunnels(&[tunnel(5402)]).unwrap());
        });

        fs::write(
            &initial.source.credentials.path,
            "secret fixture credential",
        )
        .unwrap();
        let reopened = cache(&temp);
        let mut ports: Vec<_> = reopened
            .load_tunnel_history()
            .unwrap()
            .into_iter()
            .map(|route| route.local_port)
            .collect();
        ports.sort_unstable();
        assert_eq!(ports, [5400, 5401]);
        let other_history = alternate.load_tunnel_history().unwrap();
        assert_eq!(other_history.len(), 1);
        assert_eq!(other_history[0].local_port, 5402);
        let data = initial.dir.join(TUNNEL_HISTORY_FILE);
        assert!(
            !fs::read_to_string(&data)
                .unwrap()
                .contains("secret fixture credential")
        );
        assert!(!initial.dir.join(DATA_FILE).exists());
        assert!(!initial.dir.join(EC2_REGIONS_FILE).exists());
        #[cfg(unix)]
        {
            assert_eq!(fs::metadata(&data).unwrap().mode() & 0o777, 0o600);
            assert_eq!(
                fs::metadata(initial.dir.join(TUNNEL_HISTORY_LOCK))
                    .unwrap()
                    .mode()
                    & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn tunnel_history_validates_saved_routes_and_recovers_from_malformed_json() {
        let temp = tempdir().unwrap();
        let cache = cache(&temp);
        fs::create_dir(&cache.dir).unwrap();
        let data = cache.dir.join(TUNNEL_HISTORY_FILE);
        let record = TunnelHistoryScope {
            config: cache.source.config.path.clone(),
            credentials: cache.source.credentials.path.clone(),
            routes: vec![tunnel(0), tunnel(5400)],
        };
        cache
            .prepare_records(&[record])
            .unwrap()
            .persist(&data)
            .unwrap();
        let history = cache.load_tunnel_history().unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].local_port, 5400);

        fs::write(&data, b"invalid JSON").unwrap();
        assert!(cache.load_tunnel_history().unwrap().is_empty());
        cache.remember_opened_tunnels(&[tunnel(5401)]).unwrap();
        assert_eq!(cache.load_tunnel_history().unwrap()[0].local_port, 5401);
    }

    #[test]
    fn tunnel_history_paths_cannot_alias_aws_files() {
        let temp = tempdir().unwrap();
        let cache = cache(&temp);
        fs::create_dir(&cache.dir).unwrap();
        let credentials = &cache.source.credentials.path;
        fs::write(credentials, "fixture credentials").unwrap();
        let data = cache.dir.join(TUNNEL_HISTORY_FILE);
        fs::hard_link(credentials, &data).unwrap();
        assert!(cache.load_tunnel_history().is_err());
        assert!(cache.remember_opened_tunnels(&[tunnel(5400)]).is_err());
        fs::remove_file(&data).unwrap();

        let lock = cache.dir.join(TUNNEL_HISTORY_LOCK);
        #[cfg(unix)]
        std::os::unix::fs::symlink(credentials, lock).unwrap();
        #[cfg(not(unix))]
        fs::hard_link(credentials, lock).unwrap();
        assert!(cache.load_tunnel_history().is_err());
        assert!(cache.remember_opened_tunnels(&[tunnel(5400)]).is_err());
        assert_eq!(
            fs::read_to_string(credentials).unwrap(),
            "fixture credentials"
        );
    }

    fn verified() -> CheckState {
        CheckState::Verified {
            account: "123456789012".into(),
            arn: "arn:aws:iam::123456789012:user/test".into(),
        }
    }

    #[test]
    fn aws_overrides_cannot_be_used_as_cache_files() {
        let temp = tempdir().unwrap();
        let dir = temp.path().join("store");
        fs::create_dir(&dir).unwrap();
        let config = temp.path().join("config");
        fs::write(&config, "example credential data").unwrap();
        fs::hard_link(&config, dir.join(DATA_FILE)).unwrap();
        let cache = StatusCache::at(dir, &config, &temp.path().join("credentials")).unwrap();
        assert!(cache.load().is_err());
        assert!(
            cache
                .write("test", &CheckResult::new(CheckState::Error))
                .is_err()
        );
        assert_eq!(
            fs::read_to_string(config).unwrap(),
            "example credential data"
        );
        let dir = temp.path().join("new-store");
        let cache = StatusCache::at(
            dir.clone(),
            &dir.join(LOCK_FILE),
            &temp.path().join("credentials"),
        )
        .unwrap();
        assert!(
            cache
                .write("test", &CheckResult::new(CheckState::Error))
                .is_err()
        );
        assert!(!dir.exists());
    }

    #[test]
    fn freshness_boundaries_and_clock_rollback() {
        for (state, ttl) in [
            (verified(), 300),
            (CheckState::Reauth, 60),
            (CheckState::Error, 60),
        ] {
            let result = CheckResult::new(state);
            let checked = result.checked_at;
            let boundary = checked + Duration::from_secs(ttl);
            assert!(result.is_fresh(checked));
            assert!(result.is_fresh(boundary - Duration::from_nanos(1)));
            assert!(!result.is_fresh(boundary));
            assert!(!result.is_fresh(checked - Duration::from_nanos(1)));
        }
    }

    #[test]
    fn cache_location_and_relative_source_paths() {
        assert_eq!(
            cache_dir(Some("/cache".into()), None).unwrap(),
            Path::new("/cache/awsctl")
        );
        assert_eq!(
            cache_dir(Some("relative".into()), Some("/user".into())).unwrap(),
            Path::new("/user/.cache/awsctl")
        );
        let relative = Path::new("test-missing-config");
        let absolute = env::current_dir().unwrap().join(relative);
        assert_eq!(
            SourceFile::read(relative).unwrap(),
            SourceFile::read(&absolute).unwrap()
        );
    }

    #[test]
    fn stale_results_round_trip_without_credentials_and_files_are_private() {
        let temp = tempdir().unwrap();
        fs::write(temp.path().join("credentials"), "secret-credential-value").unwrap();
        let writer = cache(&temp);
        assert!(writer.load().unwrap().is_empty());
        assert!(!writer.dir.exists());
        let result = CheckResult {
            state: verified(),
            checked_at: UNIX_EPOCH,
        };
        writer.write("profile", &result).unwrap();
        let reader = cache(&temp);
        assert!(reader.same_source(&writer));
        assert_eq!(reader.load().unwrap().get("profile"), Some(&result));
        let data = writer.dir.join("status-v1.json");
        assert!(
            !fs::read_to_string(&data)
                .unwrap()
                .contains("secret-credential-value")
        );
        #[cfg(unix)]
        {
            assert_eq!(fs::metadata(&writer.dir).unwrap().mode() & 0o777, 0o700);
            assert_eq!(fs::metadata(&data).unwrap().mode() & 0o777, 0o600);
            assert_eq!(
                fs::metadata(writer.dir.join("status.lock")).unwrap().mode() & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn source_changes_invalidate_and_late_writers_cannot_displace_new_results() {
        let temp = tempdir().unwrap();
        let result = CheckResult::new(verified());
        let mut old = cache(&temp);
        old.write("profile", &result).unwrap();
        for file in ["credentials", "config", "credentials"] {
            let replacement = NamedTempFile::new_in(temp.path()).unwrap();
            replacement.persist(temp.path().join(file)).unwrap();
            let current = cache(&temp);
            assert!(!old.same_source(&current));
            assert!(current.load().unwrap().is_empty());
            assert!(old.load().unwrap().is_empty());
            current.write("new", &result).unwrap();
            assert!(old.write("old", &result).is_err());
            assert_eq!(
                current.load().unwrap(),
                HashMap::from([("new".into(), result.clone())])
            );
            old = current;
        }
        fs::remove_file(temp.path().join("config")).unwrap();
        assert!(old.load().unwrap().is_empty());
    }

    #[test]
    fn alternate_paths_remain_separate_and_corruption_is_recoverable() {
        let temp = tempdir().unwrap();
        let first = cache(&temp);
        let second = StatusCache::at(
            first.dir.clone(),
            &temp.path().join("another"),
            &temp.path().join("credentials"),
        )
        .unwrap();
        let result = CheckResult::new(CheckState::Error);
        first.write("first", &result).unwrap();
        assert!(second.load().unwrap().is_empty());
        second.write("second", &result).unwrap();
        assert_eq!(first.load().unwrap().len(), 1);
        assert!(first.load().unwrap().contains_key("first"));
        fs::write(first.dir.join("status-v1.json"), b"invalid JSON").unwrap();
        assert!(first.load().unwrap().is_empty());
        first.write("fresh", &result).unwrap();
        assert_eq!(first.load().unwrap().get("fresh"), Some(&result));
    }

    #[test]
    fn concurrent_writes_merge_and_older_results_do_not_replace_newer_ones() {
        let temp = tempdir().unwrap();
        let cache = cache(&temp);
        thread::scope(|threads| {
            for i in 0..8 {
                let writer = cache.clone();
                threads.spawn(move || {
                    writer
                        .write(&i.to_string(), &CheckResult::new(CheckState::Error))
                        .unwrap()
                });
            }
        });
        let mut expected = cache.load().unwrap();
        assert_eq!(expected.len(), 8);
        let past = CheckResult {
            state: CheckState::Reauth,
            checked_at: UNIX_EPOCH,
        };
        cache.write("0", &past).unwrap();
        assert_eq!(cache.load().unwrap(), expected);
        let future = CheckResult {
            state: verified(),
            checked_at: SystemTime::now() + Duration::from_secs(3600),
        };
        cache.write("0", &future).unwrap();
        cache.write("0", &past).unwrap();
        expected.insert("0".to_owned(), past);
        assert_eq!(cache.load().unwrap(), expected);
    }
}
