use fs2::FileExt;
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tempfile::Builder;
use url::Url;

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};

const CONSOLE_MARKER: &str = "# awsctl: console-login";
const STALE: &str = "AWS configuration changed. Reload the profile list and try again.";

#[derive(Clone, Debug)]
pub struct ConfigPaths {
    pub config: PathBuf,
    pub credentials: PathBuf,
}

impl ConfigPaths {
    pub fn from_env() -> io::Result<Self> {
        Self::from_lookup(|key| env::var_os(key))
    }

    fn from_lookup(get: impl Fn(&str) -> Option<OsString>) -> io::Result<Self> {
        let path = |key: &str, filename: &str| -> io::Result<PathBuf> {
            let home = || {
                get("HOME")
                    .filter(|value| !value.is_empty())
                    .map(PathBuf::from)
                    .ok_or_else(|| invalid("HOME must be set to resolve AWS file paths."))
            };
            match get(key)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
            {
                Some(value) => match value.strip_prefix("~") {
                    Ok(rest) => Ok(home()?.join(rest)),
                    Err(_) => Ok(value),
                },
                None => Ok(home()?.join(".aws").join(filename)),
            }
        };
        Ok(Self {
            config: path("AWS_CONFIG_FILE", "config")?,
            credentials: path("AWS_SHARED_CREDENTIALS_FILE", "credentials")?,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SsoSession {
    pub name: String,
    pub start_url: Option<String>,
    pub region: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SsoProfile {
    pub session: Option<String>,
    pub start_url: Option<String>,
    pub sso_region: Option<String>,
    pub role_name: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Auth {
    Sso(SsoProfile),
    Console,
    Existing,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    pub name: String,
    pub region: Option<String>,
    pub account_id: Option<String>,
    pub auth: Auth,
    pub has_config: bool,
    pub has_credentials: bool,
    pub has_inline_credentials: bool,
    pub dependents: Vec<String>,
}

#[derive(Clone, Debug)]
pub enum SessionChoice {
    Existing(String),
    New {
        name: String,
        start_url: String,
        region: String,
    },
    Legacy {
        start_url: String,
        region: String,
    },
}

#[derive(Clone, Debug)]
pub enum EditAuth {
    Sso {
        account_id: String,
        role_name: String,
        session: SessionChoice,
    },
    Console,
    Existing,
}

#[derive(Clone, Debug)]
pub struct ProfileInput {
    pub name: String,
    pub region: Option<String>,
    pub auth: EditAuth,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Removal {
    Config,
    Credentials,
}

pub struct ProfileStore {
    pub paths: ConfigPaths,
    pub profiles: Vec<Profile>,
    pub sessions: Vec<SsoSession>,
    // Config may contain inline secrets. Never include the document in Debug or errors.
    snapshot: Option<String>,
    target: PathBuf,
    // Shared credentials are also private and compared byte-for-byte before writing.
    credentials_snapshot: Option<String>,
    credentials_target: PathBuf,
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn malformed() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Could not parse the AWS INI file. Check its section headers and settings.",
    )
}

fn stale() -> io::Error {
    io::Error::other(STALE)
}

#[derive(Clone, Eq, Ord, PartialEq, PartialOrd)]
enum SectionName {
    Profile(String),
    Session(String),
    Other(String),
}

// AWS config section names use shell-style quoting, but never undergo shell expansion.
fn unquote_name(raw: &str) -> Option<String> {
    let mut name = String::new();
    let mut quote = None;
    let mut chars = raw.trim().chars().peekable();
    while let Some(ch) = chars.next() {
        match (quote, ch) {
            (None, '"' | '\'') => quote = Some(ch),
            (Some(q), ch) if ch == q => quote = None,
            (None, '\\') => name.push(chars.next()?),
            (Some('"'), '\\') if matches!(chars.peek(), Some('"' | '\\')) => {
                name.push(chars.next()?)
            }
            (None, ch) if ch.is_whitespace() => return None,
            _ => name.push(ch),
        }
    }
    (quote.is_none() && !name.is_empty()).then_some(name)
}

fn config_section(title: &str) -> SectionName {
    if title == "default" {
        return SectionName::Profile(title.to_owned());
    }
    if let Some((kind, rest)) = title.split_once(char::is_whitespace)
        && let Some(name) = unquote_name(rest)
    {
        match kind {
            "profile" => return SectionName::Profile(name),
            "sso-session" => return SectionName::Session(name),
            _ => {}
        }
    }
    SectionName::Other(title.to_owned())
}

struct OptionLine {
    index: usize,
    value: Range<usize>,
    multiline: bool,
}

struct Section {
    name: SectionName,
    start: usize,
    end: usize,
    options: BTreeMap<String, OptionLine>,
    console: bool,
}

struct Document<'a> {
    lines: Vec<&'a str>,
    sections: Vec<Section>,
}

fn without_ending(line: &str) -> &str {
    line.trim_end_matches(['\r', '\n'])
}

fn comment(line: &str) -> bool {
    line.trim_start().starts_with([';', '#'])
}

impl<'a> Document<'a> {
    fn parse(content: &'a str, credentials: bool) -> io::Result<Self> {
        let lines: Vec<_> = content.split_inclusive('\n').collect();
        let mut sections: Vec<Section> = Vec::new();
        let mut seen = BTreeSet::new();
        let mut previous: Option<(usize, String)> = None;
        for (index, line) in lines.iter().enumerate() {
            let body = without_ending(line);
            let text = body.trim();
            if text.is_empty() || comment(body) {
                if text == CONSOLE_MARKER
                    && let Some(section) = sections.last_mut()
                {
                    section.console = true;
                }
                continue;
            }
            if let Some(rest) = text.strip_prefix('[') {
                let (title, tail) = rest.split_once(']').ok_or_else(malformed)?;
                if title.is_empty() || !(tail.trim().is_empty() || comment(tail)) {
                    return Err(malformed());
                }
                if let Some(section) = sections.last_mut() {
                    section.end = index;
                }
                let name = if credentials {
                    SectionName::Profile(title.to_owned())
                } else {
                    config_section(title)
                };
                if !seen.insert(name.clone()) {
                    return Err(malformed());
                }
                sections.push(Section {
                    name,
                    start: index,
                    end: lines.len(),
                    options: BTreeMap::new(),
                    console: false,
                });
                previous = None;
                continue;
            }
            let section = sections.last_mut().ok_or_else(malformed)?;
            let indent = body.len() - body.trim_start().len();
            if let Some((level, key)) = &previous
                && indent > *level
            {
                section.options.get_mut(key).unwrap().multiline = true;
                continue;
            }
            let delimiter = body.find(['=', ':']).ok_or_else(malformed)?;
            let key = body[..delimiter].trim().to_ascii_lowercase();
            if key.is_empty() {
                return Err(malformed());
            }
            let raw = &body[delimiter + 1..];
            // Keep a trailing annotation byte-for-byte when replacing the setting. A marker
            // inside a value (e.g. a URL fragment) is part of the value.
            let comment_index = raw
                .char_indices()
                .find_map(|(i, ch)| {
                    (matches!(ch, ';' | '#') && raw[..i].ends_with(char::is_whitespace))
                        .then_some(i)
                })
                .unwrap_or(raw.len());
            let field = &raw[..comment_index];
            let leading = if field.trim().is_empty() && comment_index < raw.len() {
                0
            } else {
                field.len() - field.trim_start().len()
            };
            let start = delimiter + 1 + leading;
            let value = start..start + field.trim().len();
            if section
                .options
                .insert(
                    key.clone(),
                    OptionLine {
                        index,
                        value,
                        multiline: false,
                    },
                )
                .is_some()
            {
                return Err(malformed());
            }
            previous = Some((indent, key));
        }
        Ok(Self { lines, sections })
    }

    fn value(&self, section: &Section, key: &str) -> Option<String> {
        let option = section.options.get(key)?;
        let value = &self.lines[option.index][option.value.clone()];
        (!value.is_empty()).then(|| value.to_owned())
    }

    fn profile(&self, name: &str) -> Option<&Section> {
        self.sections
            .iter()
            .find(|s| matches!(&s.name, SectionName::Profile(n) if n == name))
    }

    fn ending(&self) -> &'static str {
        if self
            .lines
            .iter()
            .find(|line| line.ends_with('\n'))
            .is_some_and(|line| line.ends_with("\r\n"))
        {
            "\r\n"
        } else {
            "\n"
        }
    }
}

fn read_optional(path: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

pub(crate) fn resolved(path: &Path) -> io::Result<PathBuf> {
    match fs::canonicalize(path) {
        Ok(value) => Ok(value),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            if let Ok(metadata) = fs::symlink_metadata(path) {
                if metadata.file_type().is_symlink() {
                    return Err(invalid("An AWS file path is a dangling symlink."));
                }
                // Another writer may have created this path since canonicalize failed.
                return fs::canonicalize(path);
            }
            let path = std::path::absolute(path)?;
            let parent = path
                .parent()
                .ok_or_else(|| invalid("Expected a file path."))?;
            Ok(resolved(parent)?.join(
                path.file_name()
                    .ok_or_else(|| invalid("Expected a file name."))?,
            ))
        }
        Err(err) => Err(err),
    }
}

pub(crate) fn same_file(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    if let (Ok(a), Ok(b)) = (fs::metadata(a), fs::metadata(b))
        && metadata_aliases(&a, &b)
    {
        return true;
    }
    false
}

fn metadata_aliases(a: &Metadata, b: &Metadata) -> bool {
    #[cfg(unix)]
    {
        a.dev() == b.dev() && a.ino() == b.ino()
    }
    #[cfg(not(unix))]
    {
        let _ = (a, b);
        false
    }
}

// A blocking flock can be restarted after SIGHUP, keeping the UI and its
// tunnels alive indefinitely. Fail the write if the lock remains unavailable.
pub fn lock_exclusive(file: &File) -> io::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        match file.try_lock_exclusive() {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                if Instant::now() >= deadline {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            result => return result,
        }
    }
}

struct WriteLock {
    file: File,
    path: PathBuf,
    target: PathBuf,
}

impl WriteLock {
    fn acquire(target: &Path, protected: &[&Path], held: Option<&Self>) -> io::Result<Self> {
        let parent = target
            .parent()
            .ok_or_else(|| invalid("Expected an AWS file directory."))?;
        let name = target
            .file_name()
            .ok_or_else(|| invalid("Expected an AWS file name."))?;
        let mut dirs = fs::DirBuilder::new();
        dirs.recursive(true);
        #[cfg(unix)]
        dirs.mode(0o700);
        dirs.create(parent)?;
        let path = parent.join(suffixed(name, ".awsctl.lock"));
        let lock_target = resolved(&path)?;
        if protected.iter().any(|aws| same_file(&lock_target, aws))
            || held.is_some_and(|lock| same_file(&lock_target, &lock.target))
        {
            return Err(invalid("An AWS lock path conflicts with a protected file."));
        }
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        options.mode(0o600);
        let lock = Self {
            file: options.open(&path)?,
            path,
            target: lock_target,
        };
        // Check opened handles before flock: two lock paths can be hard links to
        // the same inode, which would otherwise deadlock on the second lock.
        lock.check(protected, held)?;
        lock_exclusive(&lock.file)?;
        lock.check(protected, held)?;
        Ok(lock)
    }

    fn check(&self, protected: &[&Path], held: Option<&Self>) -> io::Result<()> {
        if resolved(&self.path)? != self.target {
            return Err(stale());
        }
        let opened = self.file.metadata()?;
        #[cfg(unix)]
        if !metadata_aliases(&opened, &fs::metadata(&self.path)?) {
            return Err(stale());
        }
        for path in protected {
            if same_file(&self.target, path)
                || match fs::metadata(path) {
                    Ok(metadata) => metadata_aliases(&opened, &metadata),
                    Err(err) if err.kind() == io::ErrorKind::NotFound => false,
                    Err(err) => return Err(err),
                }
            {
                return Err(invalid("An AWS lock path conflicts with a protected file."));
            }
        }
        if let Some(held) = held
            && (same_file(&self.target, &held.target)
                || metadata_aliases(&opened, &held.file.metadata()?))
        {
            return Err(invalid("AWS lock paths must refer to separate files."));
        }
        Ok(())
    }
}

fn config_target(paths: &ConfigPaths) -> io::Result<PathBuf> {
    let config = resolved(&paths.config)?;
    if same_file(&config, &resolved(&paths.credentials)?) {
        return Err(invalid(
            "AWS config and credentials must use separate files.",
        ));
    }
    Ok(config)
}

const SSO_KEYS: [&str; 5] = [
    "sso_session",
    "sso_start_url",
    "sso_region",
    "sso_account_id",
    "sso_role_name",
];

impl ProfileStore {
    pub fn load(paths: ConfigPaths) -> io::Result<Self> {
        let config = config_target(&paths)?;
        let snapshot = read_optional(&config)?;
        let credentials_target = resolved(&paths.credentials)?;
        let credentials_snapshot = read_optional(&credentials_target)?;
        let doc = Document::parse(snapshot.as_deref().unwrap_or_default(), false)?;
        let creds = Document::parse(credentials_snapshot.as_deref().unwrap_or_default(), true)?;
        let mut sessions = Vec::new();
        let mut names = BTreeSet::new();
        let mut sources: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (file, section) in doc
            .sections
            .iter()
            .map(|s| (&doc, s))
            .chain(creds.sections.iter().map(|s| (&creds, s)))
        {
            match &section.name {
                SectionName::Session(name) => sessions.push(SsoSession {
                    name: name.clone(),
                    start_url: file.value(section, "sso_start_url"),
                    region: file.value(section, "sso_region"),
                }),
                SectionName::Profile(name) => {
                    names.insert(name.clone());
                    if let Some(source) = file.value(section, "source_profile") {
                        sources.entry(source).or_default().insert(name.clone());
                    }
                    // Some AWS parsers treat a trailing inline annotation as literal text.
                    if let Some(option) = section.options.get("source_profile") {
                        let raw = file.lines[option.index][option.value.start..].trim();
                        sources
                            .entry(raw.to_owned())
                            .or_default()
                            .insert(name.clone());
                    }
                }
                SectionName::Other(_) => {}
            }
        }
        sessions.sort_by(|a, b| a.name.cmp(&b.name));
        let mut profiles = Vec::with_capacity(names.len());
        for name in names {
            let section = doc.profile(&name);
            let cred = creds.profile(&name);
            let value = |key: &str| {
                cred.and_then(|s| creds.value(s, key))
                    .or_else(|| section.and_then(|s| doc.value(s, key)))
            };
            let has = |key: &str| {
                section.is_some_and(|s| s.options.contains_key(key))
                    || cred.is_some_and(|s| s.options.contains_key(key))
            };
            let auth = if SSO_KEYS.iter().any(|key| has(key)) {
                let session = value("sso_session");
                let (start_url, sso_region) = match &session {
                    Some(name) => {
                        let entry = sessions.iter().find(|s| s.name == *name);
                        (
                            entry.and_then(|s| s.start_url.clone()),
                            entry.and_then(|s| s.region.clone()),
                        )
                    }
                    None => (value("sso_start_url"), value("sso_region")),
                };
                Auth::Sso(SsoProfile {
                    session,
                    start_url,
                    sso_region,
                    role_name: value("sso_role_name"),
                })
            } else if has("login_session") || section.is_some_and(|s| s.console) {
                Auth::Console
            } else {
                Auth::Existing
            };
            let has_inline_credentials = section.is_some_and(|s| {
                [
                    "aws_access_key_id",
                    "aws_secret_access_key",
                    "aws_session_token",
                    "aws_security_token",
                ]
                .iter()
                .any(|key| s.options.contains_key(*key))
            });
            profiles.push(Profile {
                region: value("region"),
                account_id: value("sso_account_id")
                    .or_else(|| value("aws_account_id"))
                    .or_else(|| value("login_session").as_deref().and_then(arn_account)),
                auth,
                has_config: section.is_some(),
                has_credentials: cred.is_some(),
                has_inline_credentials,
                dependents: sources
                    .remove(&name)
                    .unwrap_or_default()
                    .into_iter()
                    .collect(),
                name,
            });
        }
        Ok(Self {
            paths,
            profiles,
            sessions,
            snapshot,
            target: config,
            credentials_snapshot,
            credentials_target,
        })
    }

    pub fn save(&self, original_name: Option<&str>, input: &ProfileInput) -> io::Result<()> {
        validate_name(&input.name)?;
        if let Some(region) = &input.region {
            validate_region(region)?;
        }
        let original = original_name.map(|name| self.lookup(name)).transpose()?;
        if original_name != Some(&input.name) && self.profiles.iter().any(|p| p.name == input.name)
        {
            return Err(invalid("A profile with this name already exists."));
        }
        if let Some(old) = original {
            if old.name != input.name {
                check_detach(old)?;
                if old.has_credentials {
                    return Err(invalid(
                        "Renaming would disconnect this profile from its shared credentials.",
                    ));
                }
            }
            if !same_auth(&old.auth, &input.auth)
                && (old.has_credentials || old.has_inline_credentials)
            {
                return Err(invalid(
                    "The authentication type is tied to stored credentials.",
                ));
            }
        }
        let doc = Document::parse(self.snapshot.as_deref().unwrap_or_default(), false)?;
        let section = original_name.and_then(|name| doc.profile(name));
        if original.is_some_and(|old| !same_auth(&old.auth, &input.auth))
            && section.is_some_and(|s| {
                [
                    "credential_process",
                    "source_profile",
                    "role_arn",
                    "credential_source",
                    "web_identity_token_file",
                ]
                .iter()
                .any(|key| s.options.contains_key(*key))
            })
            && !matches!(input.auth, EditAuth::Existing)
        {
            return Err(invalid(
                "Existing credential-provider settings conflict with this authentication type.",
            ));
        }
        let mut settings = vec![("region", input.region.as_deref())];
        let mut new_session = None;
        let mut marker = false;
        let mut sso = [None; 5];
        match &input.auth {
            EditAuth::Sso {
                account_id,
                role_name,
                session,
            } => {
                if account_id.len() != 12 || !account_id.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(invalid("An AWS account ID must contain exactly 12 digits."));
                }
                validate_text(role_name, "Enter a valid SSO role name.")?;
                sso[3] = Some(account_id.as_str());
                sso[4] = Some(role_name.as_str());
                match session {
                    SessionChoice::Existing(name) => {
                        let entry = self
                            .sessions
                            .iter()
                            .find(|s| s.name == *name)
                            .ok_or_else(|| invalid("SSO session not found."))?;
                        validate_name(name)?;
                        validate_portal(entry.start_url.as_deref().unwrap_or_default())?;
                        validate_region(entry.region.as_deref().unwrap_or_default())?;
                        sso[0] = Some(name.as_str());
                    }
                    SessionChoice::New {
                        name,
                        start_url,
                        region,
                    } => {
                        validate_name(name)?;
                        validate_region(region)?;
                        validate_portal(start_url)?;
                        if self.sessions.iter().any(|s| s.name == *name) {
                            return Err(invalid("An SSO session with this name already exists."));
                        }
                        new_session = Some((name, start_url, region));
                        sso[0] = Some(name.as_str());
                    }
                    SessionChoice::Legacy { start_url, region } => {
                        validate_region(region)?;
                        validate_portal(start_url)?;
                        sso[1] = Some(start_url.as_str());
                        sso[2] = Some(region.as_str());
                    }
                }
            }
            EditAuth::Console => {
                marker = !section.is_some_and(|s| s.options.contains_key("login_session"));
            }
            EditAuth::Existing => {}
        }
        settings.extend(SSO_KEYS.into_iter().zip(sso));
        if !matches!(input.auth, EditAuth::Console) {
            settings.push(("login_session", None));
        }
        if original.is_some_and(|p| p.has_credentials) {
            let shared = read_optional(&self.paths.credentials)?.unwrap_or_default();
            let creds = Document::parse(&shared, true)?;
            if let Some(section) = creds.profile(&input.name) {
                for &(key, desired) in &settings {
                    if section.options.contains_key(key)
                        && creds.value(section, key).as_deref() != desired
                    {
                        return Err(invalid(
                            "A setting in shared credentials takes precedence over this edit.",
                        ));
                    }
                }
            }
        }
        let title = profile_title(&input.name);
        let mut output = match section {
            Some(section) => rewrite(
                &doc,
                section,
                (original_name != Some(&input.name)).then_some(title.as_str()),
                settings,
                marker,
            )?,
            None => {
                let mut out = self.snapshot.clone().unwrap_or_default();
                append_section(&mut out, &title, &settings, marker, doc.ending());
                out
            }
        };
        if let Some((name, url, region)) = new_session {
            let title = format!("sso-session {}", quoted_name(name));
            append_section(
                &mut output,
                &title,
                &[
                    ("sso_start_url", Some(url)),
                    ("sso_region", Some(region)),
                    ("sso_registration_scopes", Some("sso:account:access")),
                ],
                false,
                doc.ending(),
            );
        }
        self.commit(&output)
    }

    pub fn remove(&self, name: &str) -> io::Result<Removal> {
        let old = self.lookup(name)?;
        check_detach(old)?;
        let removal = if old.has_config {
            Removal::Config
        } else if old.has_credentials {
            Removal::Credentials
        } else {
            return Err(stale());
        };
        let snapshot = match removal {
            Removal::Config => &self.snapshot,
            Removal::Credentials => &self.credentials_snapshot,
        };
        let doc = Document::parse(
            snapshot.as_deref().unwrap_or_default(),
            removal == Removal::Credentials,
        )?;
        let section = doc.profile(name).ok_or_else(stale)?;
        let mut out = String::new();
        for (i, line) in doc.lines.iter().enumerate() {
            if i < section.start
                || i >= section.end
                || line.trim().is_empty()
                || (comment(line) && line.trim() != CONSOLE_MARKER)
            {
                out.push_str(line);
            } else if i == section.start {
                if let Some((_, tail)) = line.split_once(']')
                    && comment(tail)
                    && tail.trim() != CONSOLE_MARKER
                {
                    out.push_str(tail);
                }
            } else if let Some((index, _)) = line.char_indices().find(|(index, ch)| {
                matches!(ch, ';' | '#') && line[..*index].ends_with(char::is_whitespace)
            }) {
                let tail = &line[index..];
                if tail.trim() != CONSOLE_MARKER {
                    out.push_str(tail);
                }
            }
        }
        self.commit_file(removal, &out)?;
        Ok(removal)
    }

    fn lookup(&self, name: &str) -> io::Result<&Profile> {
        self.profiles
            .iter()
            .find(|p| p.name == name)
            .ok_or_else(|| invalid("Profile not found."))
    }

    fn confirm_current(&self, target: &Path) -> io::Result<()> {
        let live = Self::load(self.paths.clone())?;
        if live.target != target
            || self.target != live.target
            || self.snapshot != live.snapshot
            || self.credentials_target != live.credentials_target
            || self.credentials_snapshot != live.credentials_snapshot
            || self.profiles != live.profiles
        {
            return Err(stale());
        }
        Ok(())
    }

    fn commit(&self, output: &str) -> io::Result<()> {
        self.commit_file(Removal::Config, output)
    }

    fn commit_file(&self, removal: Removal, output: &str) -> io::Result<()> {
        let config = config_target(&self.paths)?;
        let credentials = resolved(&self.paths.credentials)?;
        let protected = [config.as_path(), credentials.as_path()];
        // Every app write takes the config lock first. Credential removal holds both
        // locks through replacement so no app config edit can introduce a dependency.
        let config_lock = WriteLock::acquire(&config, &protected, None)?;
        let credentials_lock = if removal == Removal::Credentials {
            Some(WriteLock::acquire(
                &credentials,
                &protected,
                Some(&config_lock),
            )?)
        } else {
            None
        };
        let confirm = || -> io::Result<()> {
            config_lock.check(&protected, None)?;
            if let Some(lock) = &credentials_lock {
                lock.check(&protected, Some(&config_lock))?;
            }
            self.confirm_current(&config)
        };
        confirm()?;
        let (target, snapshot) = match removal {
            Removal::Config => (&config, &self.snapshot),
            Removal::Credentials => (&credentials, &self.credentials_snapshot),
        };
        if snapshot.as_deref() == Some(output) {
            return Ok(());
        }
        let parent = target
            .parent()
            .ok_or_else(|| invalid("Expected an AWS file directory."))?;
        let name = target
            .file_name()
            .ok_or_else(|| invalid("Expected an AWS file name."))?;

        let previous = fs::metadata(target).map(Some).or_else(|err| {
            if err.kind() == io::ErrorKind::NotFound {
                Ok(None)
            } else {
                Err(err)
            }
        })?;
        let mut replacement = Builder::new().prefix(".awsctl-edit-").tempfile_in(parent)?;
        replacement.write_all(output.as_bytes())?;
        if let Some(meta) = &previous {
            replacement.as_file().set_permissions(meta.permissions())?;
        }
        replacement.as_file().sync_all()?;

        if removal == Removal::Config
            && let Some(old) = snapshot
        {
            let prefix = suffixed(name, ".awsctl-backup-");
            let mut backup = Builder::new().prefix(&prefix).tempfile_in(parent)?;
            backup.write_all(old.as_bytes())?;
            backup.as_file().sync_all()?;
            confirm()?;
            if !metadata_matches(target, previous.as_ref())? {
                return Err(stale());
            }
            backup.keep()?;
            replacement.persist(target)?;
        } else {
            confirm()?;
            if snapshot.is_some() {
                if !metadata_matches(target, previous.as_ref())? {
                    return Err(stale());
                }
                // Credential deletion deliberately creates no backup containing old keys.
                replacement.persist(target)?;
            } else {
                replacement.persist_noclobber(target)?;
            }
        }
        #[cfg(unix)]
        // The rename is already committed. A filesystem that declines directory fsync must
        // not make the editor report that a successfully saved change needs to be retried.
        let _ = File::open(parent).and_then(|dir| dir.sync_all());
        Ok(())
    }
}

fn suffixed(name: &OsStr, suffix: &str) -> OsString {
    let mut out = name.to_owned();
    out.push(suffix);
    out
}

fn metadata_matches(path: &Path, previous: Option<&Metadata>) -> io::Result<bool> {
    let Some(old) = previous else {
        return Ok(false);
    };
    let current = fs::metadata(path)?;
    #[cfg(unix)]
    {
        Ok(current.dev() == old.dev()
            && current.ino() == old.ino()
            && current.ctime() == old.ctime()
            && current.ctime_nsec() == old.ctime_nsec()
            && current.permissions().mode() == old.permissions().mode())
    }
    #[cfg(not(unix))]
    {
        Ok(current.modified()? == old.modified()?
            && current.permissions().readonly() == old.permissions().readonly())
    }
}

fn check_detach(profile: &Profile) -> io::Result<()> {
    if profile.has_inline_credentials {
        return Err(invalid(
            "This config section contains credentials. Renaming or removing it would affect those credentials.",
        ));
    }
    if !profile.dependents.is_empty() {
        return Err(invalid(
            "Another profile uses this name as its source_profile.",
        ));
    }
    Ok(())
}

fn same_auth(a: &Auth, b: &EditAuth) -> bool {
    matches!(
        (a, b),
        (Auth::Existing, EditAuth::Existing)
            | (Auth::Console, EditAuth::Console)
            | (Auth::Sso(_), EditAuth::Sso { .. })
    )
}

fn validate_text(value: &str, message: &'static str) -> io::Result<()> {
    if value.trim() != value
        || value.is_empty()
        || value.chars().any(char::is_control)
        || value
            .as_bytes()
            .windows(2)
            .any(|pair| pair[0].is_ascii_whitespace() && matches!(pair[1], b';' | b'#'))
    {
        return Err(invalid(message));
    }
    Ok(())
}

fn validate_name(name: &str) -> io::Result<()> {
    validate_text(name, "Enter a valid name.")?;
    if name.contains(['[', ']']) {
        return Err(invalid("Names cannot contain square brackets."));
    }
    Ok(())
}

fn arn_account(arn: &str) -> Option<String> {
    let mut parts = arn.splitn(6, ':');
    if parts.next()? != "arn" || !parts.next()?.starts_with("aws") || parts.next()?.is_empty() {
        return None;
    }
    let _region = parts.next()?;
    let account = parts.next()?;
    (account.len() == 12
        && account.bytes().all(|b| b.is_ascii_digit())
        && !parts.next()?.is_empty())
    .then(|| account.to_owned())
}

fn validate_region(region: &str) -> io::Result<()> {
    if region.is_empty()
        || !region
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(invalid(
            "Enter a region using lowercase letters, digits, and hyphens.",
        ));
    }
    Ok(())
}

fn validate_portal(value: &str) -> io::Result<()> {
    let error = || invalid("Enter an HTTPS SSO start URL without credentials, query, or fragment.");
    validate_text(value, "Enter a valid HTTPS SSO start URL.")?;
    let url = Url::parse(value).map_err(|_| error())?;
    let authority = value
        .split_once("://")
        .map(|(_, rest)| rest.split('/').next().unwrap_or_default());
    if !authority.is_some_and(|host| !host.is_empty() && !host.contains('@'))
        || url.scheme() != "https"
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || value.contains([' ', '\\'])
    {
        return Err(error());
    }
    Ok(())
}

fn quoted_name(name: &str) -> String {
    if name
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '"' | '\'' | '\\'))
    {
        format!("\"{}\"", name.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        name.to_owned()
    }
}

fn profile_title(name: &str) -> String {
    if name == "default" {
        name.to_owned()
    } else {
        format!("profile {}", quoted_name(name))
    }
}

fn append_section(
    out: &mut String,
    title: &str,
    settings: &[(&str, Option<&str>)],
    marker: bool,
    nl: &str,
) {
    if !out.is_empty() {
        if !out.ends_with('\n') {
            out.push_str(nl);
        }
        if !out
            .lines()
            .last()
            .is_some_and(|line| line.trim().is_empty())
        {
            out.push_str(nl);
        }
    }
    out.push_str(&format!("[{title}]{nl}"));
    if marker {
        out.push_str(CONSOLE_MARKER);
        out.push_str(nl);
    }
    for (key, value) in settings {
        if let Some(value) = value {
            out.push_str(&format!("{key} = {value}{nl}"));
        }
    }
}

fn rewrite(
    doc: &Document<'_>,
    section: &Section,
    title: Option<&str>,
    settings: Vec<(&str, Option<&str>)>,
    marker: bool,
) -> io::Result<String> {
    let mut changes: BTreeMap<usize, String> = BTreeMap::new();
    if let Some(title) = title {
        let mut header = doc.lines[section.start].to_owned();
        let start = header.find('[').unwrap() + 1;
        let end = header[start..].find(']').unwrap() + start;
        header.replace_range(start..end, title);
        changes.insert(section.start, header);
    }
    let nl = doc.ending();
    let mut additions = String::new();
    if marker && !section.console {
        additions.push_str(CONSOLE_MARKER);
        additions.push_str(nl);
    }
    for (key, value) in settings {
        match (section.options.get(key), value) {
            (None, Some(value)) => additions.push_str(&format!("{key} = {value}{nl}")),
            (Some(option), new) => {
                let line = doc.lines[option.index];
                if new == Some(&line[option.value.clone()]) {
                    continue;
                }
                if option.multiline {
                    return Err(invalid(
                        "A managed setting spans multiple lines. Edit that setting in the AWS config file.",
                    ));
                }
                let revised = match new {
                    Some(text) => {
                        let mut revised = line.to_owned();
                        revised.replace_range(option.value.clone(), text);
                        revised
                    }
                    None => {
                        let tail = &line[option.value.end..];
                        if comment(tail) {
                            tail.trim_start().to_owned()
                        } else {
                            String::new()
                        }
                    }
                };
                changes.insert(option.index, revised);
            }
            (None, None) => {}
        }
    }
    if !marker && section.console {
        for (index, line) in doc
            .lines
            .iter()
            .enumerate()
            .take(section.end)
            .skip(section.start + 1)
        {
            if line.trim() == CONSOLE_MARKER {
                changes.insert(index, String::new());
            }
        }
    }
    // Insert after the last setting, before any comments introducing the next section.
    let mut at = section.end;
    while at > section.start + 1
        && (doc.lines[at - 1].trim().is_empty() || comment(doc.lines[at - 1]))
    {
        at -= 1;
    }
    let mut out = String::new();
    for i in 0..=doc.lines.len() {
        if i == at && !additions.is_empty() {
            if !out.ends_with('\n') {
                out.push_str(nl);
            }
            out.push_str(&additions);
        }
        if let Some(line) = doc.lines.get(i) {
            out.push_str(changes.get(&i).map(String::as_str).unwrap_or(line));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Barrier};
    use tempfile::{TempDir, tempdir};

    struct Fixture {
        dir: TempDir,
        paths: ConfigPaths,
    }

    impl Fixture {
        fn new(config: Option<&str>, creds: Option<&str>) -> Self {
            let dir = tempdir().unwrap();
            let paths = ConfigPaths {
                config: dir.path().join("config"),
                credentials: dir.path().join("credentials"),
            };
            if let Some(text) = config {
                fs::write(&paths.config, text).unwrap();
            }
            if let Some(text) = creds {
                fs::write(&paths.credentials, text).unwrap();
            }
            Self { dir, paths }
        }
        fn store(&self) -> ProfileStore {
            ProfileStore::load(self.paths.clone()).unwrap()
        }
        fn contents(&self) -> String {
            fs::read_to_string(&self.paths.config).unwrap()
        }
        fn backups(&self) -> Vec<PathBuf> {
            self.backups_for("config")
        }
        fn backups_for(&self, filename: &str) -> Vec<PathBuf> {
            let prefix = format!("{filename}.awsctl-backup-");
            self.dir
                .path()
                .read_dir()
                .unwrap()
                .filter_map(|e| {
                    let entry = e.unwrap();
                    entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with(&prefix)
                        .then(|| entry.path())
                })
                .collect()
        }
    }

    fn edit(name: &str, auth: EditAuth) -> ProfileInput {
        ProfileInput {
            name: name.into(),
            region: Some("us-east-2".into()),
            auth,
        }
    }

    fn sso(session: SessionChoice) -> EditAuth {
        EditAuth::Sso {
            account_id: "012345678901".into(),
            role_name: "Developer".into(),
            session,
        }
    }

    #[test]
    fn resolves_independent_file_overrides_and_default_home_paths() {
        let custom = ConfigPaths::from_lookup(|key| match key {
            "AWS_CONFIG_FILE" => Some("/tmp/custom-config".into()),
            "AWS_SHARED_CREDENTIALS_FILE" => Some("/tmp/custom-keys".into()),
            _ => None,
        })
        .unwrap();
        assert_eq!(custom.config, Path::new("/tmp/custom-config"));
        assert_eq!(custom.credentials, Path::new("/tmp/custom-keys"));
        let mixed = ConfigPaths::from_lookup(|key| match key {
            "HOME" => Some("/tmp/awsctl-home".into()),
            "AWS_SHARED_CREDENTIALS_FILE" => Some("~/override".into()),
            _ => None,
        })
        .unwrap();
        assert_eq!(mixed.config, Path::new("/tmp/awsctl-home/.aws/config"));
        assert_eq!(mixed.credentials, Path::new("/tmp/awsctl-home/override"));
        assert!(ConfigPaths::from_lookup(|_| None).is_err());
    }

    #[test]
    fn lists_default_legacy_modern_console_credentials_and_dependencies() {
        let config = "[default]\nregion = ap-northeast-2\n[profile \"cloud dev\"]\nsso_session = org\nsso_account_id = 012345678901\nsso_role_name = ReadOnly\n[sso-session org]\nsso_start_url = https://example.awsapps.com/start\nsso_region = ap-northeast-2\n[services local]\ns3 =\n  endpoint_url = http://localhost\n[profile legacy]\nsso_start_url = https://legacy.example/start\nsso_region = us-east-1\n[profile console]\nlogin_session = arn:aws:signin:us-east-1:123456789012:oauth2/public-client/example\n[profile role]\nsource_profile = keys\nrole_arn = arn:aws:iam::123456789012:role/Example\n";
        let shared = "[keys]\naws_access_key_id = fake-id\naws_secret_access_key = fake-secret\n[default]\naws_session_token = fake-token\n";
        let fixture = Fixture::new(Some(config), Some(shared));
        let store = fixture.store();
        assert_eq!(store.profiles.len(), 6);
        assert!(store.lookup("default").unwrap().has_credentials);
        let cloud = store.lookup("cloud dev").unwrap();
        assert_eq!(cloud.account_id.as_deref(), Some("012345678901"));
        let Auth::Sso(info) = &cloud.auth else {
            panic!()
        };
        assert_eq!(info.session.as_deref(), Some("org"));
        assert_eq!(
            info.start_url.as_deref(),
            Some("https://example.awsapps.com/start")
        );
        assert_eq!(info.sso_region.as_deref(), Some("ap-northeast-2"));
        let Auth::Sso(legacy) = &store.lookup("legacy").unwrap().auth else {
            panic!()
        };
        assert!(legacy.session.is_none());
        assert_eq!(legacy.sso_region.as_deref(), Some("us-east-1"));
        assert_eq!(store.lookup("console").unwrap().auth, Auth::Console);
        assert_eq!(
            store.lookup("console").unwrap().account_id.as_deref(),
            Some("123456789012")
        );
        let keys = store.lookup("keys").unwrap();
        assert!(!keys.has_config && keys.has_credentials);
        assert_eq!(keys.dependents, ["role"]);
        assert!(!format!("{:?}", store.profiles).contains("fake-"));
    }

    #[test]
    fn edit_preserves_raw_lines_comments_credentials_and_backup() {
        let original = "# beginning\r\n[profile example] ; header\r\nRegion :  us-east-1   ; region note\r\noutput = json\r\ns3 =\r\n  addressing_style = virtual\r\n\r\n# A different section\r\n[services custom]\r\necs =\r\n  endpoint_url = https://example.com";
        let shared = "[example]\naws_secret_access_key = fixture\n";
        let f = Fixture::new(Some(original), Some(shared));
        #[cfg(unix)]
        fs::set_permissions(&f.paths.config, fs::Permissions::from_mode(0o640)).unwrap();
        f.store()
            .save(Some("example"), &edit("example", EditAuth::Existing))
            .unwrap();
        assert_eq!(f.contents(), original.replace("us-east-1", "us-east-2"));
        assert_eq!(fs::read_to_string(&f.paths.credentials).unwrap(), shared);
        let backups = f.backups();
        assert_eq!(backups.len(), 1);
        assert_eq!(fs::read_to_string(&backups[0]).unwrap(), original);
        #[cfg(unix)]
        {
            assert_eq!(fs::metadata(&f.paths.config).unwrap().mode() & 0o777, 0o640);
            assert_eq!(fs::metadata(&backups[0]).unwrap().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn write_new_and_reuse_session_without_changing_shared_section() {
        let f = Fixture::new(None, None);
        let session = SessionChoice::New {
            name: "my team".into(),
            start_url: "https://org.example/start".into(),
            region: "us-gov-west-1".into(),
        };
        f.store()
            .save(None, &edit("team dev", sso(session)))
            .unwrap();
        let original = f.contents();
        assert!(original.contains("[profile \"team dev\"]"));
        assert!(original.contains("[sso-session \"my team\"]"));
        assert!(original.contains("sso_registration_scopes = sso:account:access"));
        #[cfg(unix)]
        assert_eq!(fs::metadata(&f.paths.config).unwrap().mode() & 0o777, 0o600);
        f.store()
            .save(
                None,
                &edit("default", sso(SessionChoice::Existing("my team".into()))),
            )
            .unwrap();
        assert!(f.contents().starts_with(&original));
        assert!(f.contents().contains("[default]"));
        assert_eq!(f.store().sessions.len(), 1);
        f.store().remove("team dev").unwrap();
        assert_eq!(f.store().sessions.len(), 1);
        assert!(f.store().lookup("default").is_ok());
        assert!(!f.paths.credentials.exists());
    }

    #[test]
    fn legacy_edits_and_auth_transitions_preserve_unmanaged_settings() {
        let f = Fixture::new(
            Some(
                "[profile old]\nsso_start_url = https://old.example/start\nsso_region = us-east-1\noutput = yaml\n",
            ),
            None,
        );
        let legacy = SessionChoice::Legacy {
            start_url: "https://new.example/start".into(),
            region: "us-west-1".into(),
        };
        f.store()
            .save(Some("old"), &edit("legacy", sso(legacy)))
            .unwrap();
        assert!(!f.contents().contains("old"));
        assert!(
            f.contents()
                .contains("sso_start_url = https://new.example/start")
        );
        f.store()
            .save(Some("legacy"), &edit("console", EditAuth::Console))
            .unwrap();
        assert!(f.contents().contains("output = yaml"));
        assert!(!f.contents().contains("sso_"));
        assert_eq!(f.store().lookup("console").unwrap().auth, Auth::Console);
        let with_login = f.contents() + "login_session = my-aws-session\n";
        fs::write(&f.paths.config, with_login).unwrap();
        f.store()
            .save(Some("console"), &edit("console", EditAuth::Console))
            .unwrap();
        assert!(f.contents().contains("login_session = my-aws-session"));
        assert!(!f.contents().contains(CONSOLE_MARKER));
    }

    #[test]
    fn destructive_operations_respect_keys_and_references() {
        let config = "[profile inline]\naws_access_key_id = fixture\n[profile base]\nregion = us-west-1\n[profile paired]\nregion = us-west-1\n";
        let shared = "[paired]\naws_access_key_id = fixture\n[source]\nsource_profile = base\n[only]\naws_session_token = fixture\n";
        let f = Fixture::new(Some(config), Some(shared));
        let store = f.store();
        for protected in ["inline", "base"] {
            assert!(store.remove(protected).is_err());
            assert!(
                store
                    .save(Some(protected), &edit("renamed", EditAuth::Existing))
                    .is_err()
            );
        }
        assert!(
            store
                .save(Some("inline"), &edit("inline", EditAuth::Console))
                .is_err()
        );
        assert!(
            store
                .save(Some("paired"), &edit("renamed", EditAuth::Existing))
                .is_err()
        );
        assert!(
            store
                .save(Some("paired"), &edit("paired", EditAuth::Console))
                .is_err()
        );
        assert_eq!(f.contents(), config);
        store.remove("paired").unwrap();
        let paired = f.store().lookup("paired").unwrap().clone();
        assert!(paired.has_credentials && !paired.has_config);
        f.store()
            .save(Some("only"), &edit("only", EditAuth::Existing))
            .unwrap();
        assert!(f.store().lookup("only").unwrap().has_config);
        assert_eq!(fs::read_to_string(&f.paths.credentials).unwrap(), shared);
    }

    #[test]
    fn deleting_twice_removes_config_then_credentials_without_key_backups() {
        let config = "[profile paired]\nregion = us-west-1\n[default]\noutput = json\n";
        let shared = "[paired]\naws_access_key_id = fixture-id\naws_secret_access_key = fixture-secret\n[other]\naws_session_token = fixture-token\n";
        let f = Fixture::new(Some(config), Some(shared));
        let first = f.store();
        assert_eq!(first.remove("paired").unwrap(), Removal::Config);
        assert_eq!(fs::read_to_string(&f.paths.credentials).unwrap(), shared);
        assert_eq!(f.backups().len(), 1);
        let config_after = f.contents();
        // A stale confirmation for config removal cannot become key deletion.
        assert!(first.remove("paired").is_err());
        let second = f.store();
        assert!(!second.lookup("paired").unwrap().has_config);
        assert_eq!(second.remove("paired").unwrap(), Removal::Credentials);
        assert_eq!(f.contents(), config_after);
        assert_eq!(
            fs::read_to_string(&f.paths.credentials).unwrap(),
            "[other]\naws_session_token = fixture-token\n"
        );
        assert!(f.store().lookup("paired").is_err());
        assert!(f.store().lookup("other").is_ok());
        assert_eq!(f.backups().len(), 1);
        assert!(f.backups_for("credentials").is_empty());
    }

    #[test]
    fn credentials_removal_preserves_crlf_annotations_and_other_profiles() {
        let shared = "# leading\r\n[default] # header\r\naws_access_key_id = fixture-id # key note\r\naws_secret_access_key = fixture-secret\r\n\r\n# retain note\r\n[team dev]\r\naws_session_token = fixture-token\r\n";
        let f = Fixture::new(None, Some(shared));
        assert_eq!(f.store().remove("default").unwrap(), Removal::Credentials);
        assert_eq!(
            fs::read_to_string(&f.paths.credentials).unwrap(),
            "# leading\r\n # header\r\n# key note\r\n\r\n# retain note\r\n[team dev]\r\naws_session_token = fixture-token\r\n"
        );
        assert!(!f.paths.config.exists());
        assert!(f.store().lookup("default").is_err());
        assert!(f.store().lookup("team dev").is_ok());
        assert!(f.backups_for("credentials").is_empty());
    }

    #[test]
    fn removing_last_credentials_section_keeps_an_empty_file() {
        let f = Fixture::new(None, Some("[only]\naws_session_token = fixture-token\n"));
        assert_eq!(f.store().remove("only").unwrap(), Removal::Credentials);
        assert_eq!(fs::read_to_string(&f.paths.credentials).unwrap(), "");
        assert!(!f.paths.config.exists());
        assert!(f.store().profiles.is_empty());
        assert!(f.backups_for("credentials").is_empty());
        assert!(f.dir.path().read_dir().unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".awsctl-edit-")
        }));
    }

    #[test]
    fn credentials_removal_respects_references_in_both_files() {
        for (config, shared) in [
            (
                Some("[profile role]\nsource_profile = keys\n"),
                "[keys]\naws_secret_access_key = fixture-secret\n",
            ),
            (
                None,
                "[keys]\naws_secret_access_key = fixture-secret\n[role]\nsource_profile = keys\n",
            ),
        ] {
            let f = Fixture::new(config, Some(shared));
            assert!(f.store().remove("keys").is_err());
            assert_eq!(fs::read_to_string(&f.paths.credentials).unwrap(), shared);
            assert_eq!(read_optional(&f.paths.config).unwrap().as_deref(), config);
            assert!(f.backups().is_empty());
            assert!(f.backups_for("credentials").is_empty());
        }
    }

    #[test]
    fn credentials_rotation_rejects_key_deletion_and_config_edits() {
        let config = "[profile configured]\nregion = us-east-1\n";
        let f = Fixture::new(
            Some(config),
            Some("[keys]\naws_secret_access_key = fixture-old\n"),
        );
        let snapshot = f.store();
        let rotated = "[keys]\naws_secret_access_key = fixture-rotated\n";
        fs::write(&f.paths.credentials, rotated).unwrap();
        // Rotation does not change the public profile metadata.
        assert_eq!(snapshot.profiles, f.store().profiles);
        let error = snapshot.remove("keys").unwrap_err();
        assert_eq!(error.to_string(), STALE);
        assert!(!error.to_string().contains("fixture-"));
        assert!(
            snapshot
                .save(Some("configured"), &edit("configured", EditAuth::Existing))
                .is_err()
        );
        assert_eq!(f.contents(), config);
        assert_eq!(fs::read_to_string(&f.paths.credentials).unwrap(), rotated);
        assert!(f.backups().is_empty());
        assert!(f.backups_for("credentials").is_empty());
    }

    #[test]
    fn credentials_creation_and_removal_invalidate_a_config_snapshot() {
        let f = Fixture::new(Some("[default]\n"), None);
        let missing = f.store();
        fs::write(&f.paths.credentials, "").unwrap();
        assert!(missing.remove("default").is_err());
        let empty = f.store();
        fs::remove_file(&f.paths.credentials).unwrap();
        assert!(empty.remove("default").is_err());
        assert_eq!(f.contents(), "[default]\n");
        assert!(f.backups().is_empty());
    }

    #[test]
    fn new_references_after_loading_reject_credentials_removal() {
        for in_config in [true, false] {
            let shared = "[keys]\naws_secret_access_key = fixture-secret\n";
            let f = Fixture::new(Some("[default]\n"), Some(shared));
            let snapshot = f.store();
            if in_config {
                fs::write(
                    &f.paths.config,
                    "[default]\n[profile role]\nsource_profile = keys\n",
                )
                .unwrap();
            } else {
                fs::write(
                    &f.paths.credentials,
                    format!("{shared}[role]\nsource_profile = keys\n"),
                )
                .unwrap();
            }
            let before = fs::read_to_string(&f.paths.credentials).unwrap();
            assert!(snapshot.remove("keys").is_err());
            assert_eq!(fs::read_to_string(&f.paths.credentials).unwrap(), before);
            assert!(f.backups().is_empty());
            assert!(f.backups_for("credentials").is_empty());
        }
    }

    #[test]
    fn credentials_deletion_and_config_write_serialize_on_the_config_lock() {
        let shared = "[keys]\naws_secret_access_key = fixture-secret\n";
        let f = Fixture::new(Some("[default]\n"), Some(shared));
        let barrier = Arc::new(Barrier::new(2));
        let deleting = f.store();
        let ready = Arc::clone(&barrier);
        let deletion = std::thread::spawn(move || {
            ready.wait();
            deleting.remove("keys")
        });
        let writing = f.store();
        let write = std::thread::spawn(move || {
            barrier.wait();
            writing.save(None, &edit("new", EditAuth::Existing))
        });
        let deleted = deletion.join().unwrap().is_ok();
        let written = write.join().unwrap().is_ok();
        assert_ne!(deleted, written);
        if deleted {
            assert!(f.store().lookup("keys").is_err());
            assert_eq!(f.contents(), "[default]\n");
            assert!(f.backups().is_empty());
        } else {
            assert!(f.store().lookup("new").is_ok());
            assert_eq!(fs::read_to_string(&f.paths.credentials).unwrap(), shared);
            assert_eq!(f.backups().len(), 1);
        }
        assert!(f.backups_for("credentials").is_empty());
    }

    #[test]
    fn cannot_save_an_ineffective_region_shadowed_by_shared_credentials() {
        let f = Fixture::new(
            Some("[profile pinned]\n"),
            Some("[pinned]\nregion = us-east-1\n"),
        );
        assert!(
            f.store()
                .save(Some("pinned"), &edit("pinned", EditAuth::Existing))
                .is_err()
        );
        assert_eq!(f.contents(), "[profile pinned]\n");
        assert!(f.backups().is_empty());
    }

    #[test]
    fn removal_keeps_annotations_and_unknown_sections() {
        let f = Fixture::new(
            Some(
                "[profile note] # header\nregion = us-east-1 # remember\n[other]\nunmanaged = 1\n",
            ),
            None,
        );
        f.store()
            .save(Some("note"), &edit("note", EditAuth::Existing))
            .unwrap();
        assert!(f.contents().contains("region = us-east-2 # remember"));
        f.store().remove("note").unwrap();
        assert_eq!(
            f.contents(),
            " # header\n# remember\n[other]\nunmanaged = 1\n"
        );
    }

    #[test]
    fn stale_config_and_new_shared_references_reject_edits() {
        let f = Fixture::new(Some("[profile original]\n"), None);
        let stale = f.store();
        fs::write(&f.paths.config, "[profile original]\n# external edit\n").unwrap();
        assert!(stale.remove("original").is_err());
        let snapshot = f.store();
        fs::write(
            &f.paths.credentials,
            "[external]\nsource_profile = original\n",
        )
        .unwrap();
        assert!(snapshot.remove("original").is_err());
        assert!(f.contents().contains("# external edit"));
        assert!(f.backups().is_empty());
    }

    #[test]
    fn concurrent_writers_keep_both_source_and_winning_edit() {
        let f = Fixture::new(Some("[default]\n"), None);
        let barrier = Arc::new(Barrier::new(2));
        let workers: Vec<_> = ["one", "two"]
            .into_iter()
            .map(|name| {
                let current = f.store();
                let ready = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    ready.wait();
                    current.save(None, &edit(name, EditAuth::Existing))
                })
            })
            .collect();
        let successes = workers
            .into_iter()
            .map(|w| w.join().unwrap())
            .filter(Result::is_ok)
            .count();
        assert_eq!(successes, 1);
        assert_eq!(f.store().profiles.len(), 2);
        assert_eq!(f.backups().len(), 1);
    }

    #[test]
    fn invalid_fields_collisions_and_invalid_documents_fail_before_writing() {
        let config = "[default]\n[profile role]\nrole_arn = arn:aws:iam::123456789012:role/Test\n[sso-session missing-fields]\n";
        let f = Fixture::new(Some(config), None);
        let store = f.store();
        for name in ["default", "[other]", "ab\ncd"] {
            assert!(store.save(None, &edit(name, EditAuth::Existing)).is_err());
        }
        for name in ["missing-fields", "absent"] {
            assert!(
                store
                    .save(
                        None,
                        &edit("new", sso(SessionChoice::Existing(name.into())))
                    )
                    .is_err()
            );
        }
        assert!(
            store
                .save(Some("role"), &edit("role", EditAuth::Console))
                .is_err()
        );
        for url in [
            "http://example.com/",
            "https://user@host/",
            "https://host/?secret",
            "https://host/#frag",
        ] {
            let choice = SessionChoice::Legacy {
                start_url: url.into(),
                region: "us-east-1".into(),
            };
            assert!(store.save(None, &edit("bad", sso(choice))).is_err());
        }
        assert_eq!(f.contents(), config);
        assert!(f.backups().is_empty());
        fs::write(
            &f.paths.config,
            "[profile duplicate]\n[profile \"duplicate\"]\n",
        )
        .unwrap();
        assert!(ProfileStore::load(f.paths).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn preserves_credentials_symlink_and_existing_permissions() {
        use std::os::unix::fs::symlink;
        let f = Fixture::new(
            None,
            Some("[keys]\naws_secret_access_key = fixture-secret\n[other]\nregion = us-east-1\n"),
        );
        let target = f.dir.path().join("actual-credentials");
        fs::rename(&f.paths.credentials, &target).unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
        symlink(&target, &f.paths.credentials).unwrap();
        assert_eq!(f.store().remove("keys").unwrap(), Removal::Credentials);
        assert!(
            fs::symlink_metadata(&f.paths.credentials)
                .unwrap()
                .is_symlink()
        );
        assert_eq!(
            fs::read_to_string(&target).unwrap(),
            "[other]\nregion = us-east-1\n"
        );
        assert_eq!(fs::metadata(&target).unwrap().mode() & 0o777, 0o600);
        assert!(f.backups_for("actual-credentials").is_empty());
        assert!(!f.paths.config.exists());
    }

    #[cfg(unix)]
    #[test]
    fn retargeting_either_aws_symlink_rejects_credentials_removal() {
        use std::os::unix::fs::symlink;
        for retarget_config in [true, false] {
            let f = Fixture::new(
                Some("[default]\n"),
                Some("[keys]\naws_secret_access_key = fixture-secret\n"),
            );
            let path = if retarget_config {
                &f.paths.config
            } else {
                &f.paths.credentials
            };
            let original = f.dir.path().join("original");
            let replacement = f.dir.path().join("replacement");
            fs::rename(path, &original).unwrap();
            fs::copy(&original, &replacement).unwrap();
            symlink(&original, path).unwrap();
            let snapshot = f.store();
            fs::remove_file(path).unwrap();
            symlink(&replacement, path).unwrap();
            assert_eq!(snapshot.remove("keys").unwrap_err().to_string(), STALE);
            assert_eq!(
                fs::read_to_string(&original).unwrap(),
                fs::read_to_string(&replacement).unwrap()
            );
            assert!(f.backups().is_empty());
            assert!(f.backups_for("credentials").is_empty());
        }
    }

    #[cfg(unix)]
    #[test]
    fn new_config_credentials_alias_rejects_credentials_removal() {
        let shared = "[keys]\naws_secret_access_key = fixture-secret\n";
        let f = Fixture::new(None, Some(shared));
        let snapshot = f.store();
        fs::hard_link(&f.paths.credentials, &f.paths.config).unwrap();
        assert!(snapshot.remove("keys").is_err());
        assert_eq!(f.contents(), shared);
        assert_eq!(fs::read_to_string(&f.paths.credentials).unwrap(), shared);
        assert!(f.backups_for("credentials").is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn aws_and_lock_hardlink_collisions_fail_before_the_second_flock() {
        use std::sync::mpsc;
        use std::time::Duration;
        for (lock, source) in [
            ("config.awsctl.lock", "config"),
            ("config.awsctl.lock", "credentials"),
            ("credentials.awsctl.lock", "config"),
            ("credentials.awsctl.lock", "credentials"),
            ("credentials.awsctl.lock", "config.awsctl.lock"),
        ] {
            let shared = "[keys]\naws_secret_access_key = fixture-secret\n";
            let f = Fixture::new(Some("[default]\n"), Some(shared));
            let snapshot = f.store();
            let source = f.dir.path().join(source);
            if !source.exists() {
                fs::write(&source, "").unwrap();
            }
            fs::hard_link(source, f.dir.path().join(lock)).unwrap();
            let (sender, result) = mpsc::channel();
            std::thread::spawn(move || sender.send(snapshot.remove("keys").is_err()).unwrap());
            assert!(result.recv_timeout(Duration::from_secs(5)).unwrap());
            assert_eq!(f.contents(), "[default]\n");
            assert_eq!(fs::read_to_string(&f.paths.credentials).unwrap(), shared);
            assert!(f.backups().is_empty());
            assert!(f.backups_for("credentials").is_empty());
        }
    }

    #[cfg(unix)]
    #[test]
    fn aws_and_lock_symlink_collisions_fail_without_changing_keys() {
        use std::os::unix::fs::symlink;
        for (lock, source) in [
            ("config.awsctl.lock", "credentials"),
            ("credentials.awsctl.lock", "config"),
            ("credentials.awsctl.lock", "config.awsctl.lock"),
        ] {
            let shared = "[keys]\naws_secret_access_key = fixture-secret\n";
            let f = Fixture::new(Some("[default]\n"), Some(shared));
            let snapshot = f.store();
            let source = f.dir.path().join(source);
            if !source.exists() {
                fs::write(&source, "").unwrap();
            }
            symlink(source, f.dir.path().join(lock)).unwrap();
            assert!(snapshot.remove("keys").is_err());
            assert_eq!(f.contents(), "[default]\n");
            assert_eq!(fs::read_to_string(&f.paths.credentials).unwrap(), shared);
            assert!(f.backups_for("credentials").is_empty());
        }
    }

    #[cfg(unix)]
    #[test]
    fn opened_lock_identity_is_checked_even_when_the_path_looks_safe() {
        let f = Fixture::new(
            Some("[default]\n"),
            Some("[keys]\naws_secret_access_key = fixture-secret\n"),
        );
        let path = f.dir.path().join("safe-lock");
        fs::write(&path, "").unwrap();
        // Model a path swapped between validation and open, then restored.
        let lock = WriteLock {
            file: File::open(&f.paths.credentials).unwrap(),
            target: resolved(&path).unwrap(),
            path,
        };
        let protected = [f.paths.config.as_path(), f.paths.credentials.as_path()];
        assert!(lock.check(&protected, None).is_err());
        let held = WriteLock::acquire(&f.paths.config, &protected, None).unwrap();
        fs::rename(&held.path, f.dir.path().join("displaced-lock")).unwrap();
        fs::write(&held.path, "").unwrap();
        assert!(held.check(&protected, None).is_err());
    }

    #[test]
    fn credentials_delete_holds_config_lock_and_rechecks_waiting_changes() {
        use std::sync::mpsc;
        use std::time::{Duration, Instant};
        let shared = "[keys]\naws_secret_access_key = fixture-secret\n";
        let f = Fixture::new(Some("[default]\n"), Some(shared));
        let snapshot = f.store();
        let protected = [f.paths.config.as_path(), f.paths.credentials.as_path()];
        let held = WriteLock::acquire(&f.paths.credentials, &protected, None).unwrap();
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        options.mode(0o600);
        let probe = options
            .open(f.dir.path().join("config.awsctl.lock"))
            .unwrap();
        let (sender, result) = mpsc::channel();
        std::thread::spawn(move || sender.send(snapshot.remove("keys")).unwrap());
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match probe.try_lock_exclusive() {
                Ok(()) => FileExt::unlock(&probe).unwrap(),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) => panic!("Could not inspect fixture lock: {error}"),
            }
            assert!(
                Instant::now() < deadline,
                "Deletion did not take config lock"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        // An external writer ignores the advisory config lock while deletion waits.
        let changed = "[default]\n[profile role]\nsource_profile = keys\n";
        fs::write(&f.paths.config, changed).unwrap();
        drop(held);
        assert!(
            result
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .is_err()
        );
        assert_eq!(f.contents(), changed);
        assert_eq!(fs::read_to_string(&f.paths.credentials).unwrap(), shared);
        assert!(f.backups().is_empty());
        assert!(f.backups_for("credentials").is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn preserves_config_symlink_and_rejects_credential_aliases() {
        use std::os::unix::fs::symlink;
        let f = Fixture::new(None, Some("[private]\naws_secret_access_key=fixture\n"));
        let target = f.dir.path().join("actual");
        fs::write(&target, "[default]\n").unwrap();
        symlink(&target, &f.paths.config).unwrap();
        f.store()
            .save(None, &edit("other", EditAuth::Existing))
            .unwrap();
        assert!(fs::symlink_metadata(&f.paths.config).unwrap().is_symlink());
        assert!(
            fs::read_to_string(target)
                .unwrap()
                .contains("[profile other]")
        );
        let alias = f.dir.path().join("config-alias");
        fs::hard_link(&f.paths.credentials, &alias).unwrap();
        assert!(
            ProfileStore::load(ConfigPaths {
                config: alias,
                credentials: f.paths.credentials
            })
            .is_err()
        );
    }
}
