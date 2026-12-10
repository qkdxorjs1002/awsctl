use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::{Duration, Instant, SystemTime};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, Cell, HighlightSpacing, Paragraph, Row, Scrollbar, ScrollbarOrientation, ScrollbarState,
    Table, TableState, Wrap,
};

use crate::locale::Language;
use crate::profile::{Auth, EditAuth, Profile, ProfileInput, ProfileStore, SessionChoice};
use crate::status_cache::{CheckResult, CheckState};
use crate::{connect, ec2};

#[path = "ui/dropdown.rs"]
mod dropdown;
#[path = "ui/ec2.rs"]
mod ec2_workspace;

use dropdown::{Candidate, Dropdown, DropdownInput};

const BACKGROUND: Color = Color::Rgb(15, 20, 27);
const BAR: Color = Color::Rgb(35, 47, 62);
const TEXT: Color = Color::Rgb(241, 245, 249);
const MUTED: Color = Color::Rgb(166, 180, 197);
const BORDER: Color = Color::Rgb(83, 101, 122);
const SELECTED: Color = Color::Rgb(38, 61, 83);
const ACCENT: Color = Color::Rgb(255, 153, 0);
const IN_PROGRESS: Color = Color::Rgb(117, 189, 255);
const SUCCESS: Color = Color::Rgb(127, 209, 132);
const WARNING: Color = Color::Rgb(246, 198, 91);
const ERROR: Color = Color::Rgb(255, 138, 128);

#[derive(Debug)]
pub enum Action {
    Quit,
    Login(String),
    Check(String),
    CheckAll,
    OpenPortal(String),
    OpenConsole(String),
    Save {
        original_name: Option<String>,
        input: ProfileInput,
    },
    Remove(String),
    LoadInstances {
        scope: ec2::Scope,
        remember: bool,
    },
    RunShell(connect::ShellRequest),
    StartTunnel(connect::TunnelRequest),
    StopTunnel(u64),
}

impl CheckState {
    fn label(&self, language: Language) -> &'static str {
        match self {
            Self::Verified { .. } => language.text("확인됨", "Verified"),
            Self::Reauth => language.text("재인증", "Reauthenticate"),
            Self::Error => language.text("오류", "Error"),
        }
    }

    fn color(&self) -> Color {
        match self {
            Self::Verified { .. } => SUCCESS,
            Self::Reauth => WARNING,
            Self::Error => ERROR,
        }
    }
}

enum Mode {
    Browse,
    Search,
    Edit(Box<Editor>),
    Remove { name: String, confirm: bool },
}

const NOTICE_DURATION: Duration = Duration::from_secs(5);

struct Notice {
    message: String,
    expires_at: Instant,
}

pub struct Ui {
    language: Language,
    active_profile: String,
    selected: Option<String>,
    select_after_edit: bool,
    table: TableState,
    filter: TextInput,
    search_dropdown: Dropdown,
    checks: HashMap<String, CheckResult>,
    notice: Option<Notice>,
    mode: Mode,
    ec2: ec2_workspace::Workspace,
    quit_confirm: Option<bool>,
}

impl Ui {
    pub fn new(active_profile: String, language: Language) -> Self {
        Self {
            language,
            selected: Some(active_profile.clone()),
            active_profile,
            select_after_edit: false,
            table: TableState::default(),
            filter: TextInput::default(),
            search_dropdown: Dropdown::default(),
            checks: HashMap::new(),
            notice: None,
            mode: Mode::Browse,
            ec2: ec2_workspace::Workspace::default(),
            quit_confirm: None,
        }
    }

    pub fn language(&self) -> Language {
        self.language
    }

    pub fn report(&mut self, message: impl Into<String>) {
        let message = message.into();
        self.notice = (!message.is_empty()).then(|| Notice {
            message,
            expires_at: Instant::now() + NOTICE_DURATION,
        });
    }

    pub fn expire_notice(&mut self, now: Instant) -> bool {
        self.notice
            .take_if(|notice| now >= notice.expires_at)
            .is_some()
    }

    pub fn is_browsing(&self) -> bool {
        matches!(self.mode, Mode::Browse) && !self.ec2.is_open() && self.quit_confirm.is_none()
    }

    #[cfg(any(target_os = "macos", test))]
    pub fn text_focused(&self) -> bool {
        if self.quit_confirm.is_some() {
            return false;
        }
        if self.ec2.is_open() {
            return self.ec2.text_focused();
        }
        match &self.mode {
            Mode::Search => true,
            Mode::Edit(editor) => {
                !editor.locked(editor.focus) && editor.text_input(editor.focus).is_some()
            }
            Mode::Browse | Mode::Remove { .. } => false,
        }
    }

    pub fn inventory_scope(&self) -> Option<&ec2::Scope> {
        self.ec2.scope()
    }

    pub fn restore_ec2_regions(&mut self, regions: HashMap<String, String>) {
        self.ec2.restore_regions(regions);
    }

    pub fn apply_inventory(
        &mut self,
        scope: ec2::Scope,
        result: Result<ec2::Inventory, ec2::Error>,
    ) {
        self.ec2.apply_inventory(&scope, result);
    }

    pub fn set_tunnels(&mut self, tunnels: &[connect::TunnelView]) {
        self.ec2.set_tunnels(tunnels);
    }

    fn request_quit(&mut self) -> Option<Action> {
        if self.ec2.active_tunnels() == 0 {
            Some(Action::Quit)
        } else {
            self.quit_confirm = Some(false);
            None
        }
    }

    pub fn selected_profile(&self) -> Option<&str> {
        self.table.selected().and(self.selected.as_deref())
    }

    pub fn finish_edit(&mut self, name: Option<&str>) {
        let changed_name = match &self.mode {
            Mode::Edit(editor) => editor.original_name.as_deref(),
            Mode::Remove { name, .. } => Some(name.as_str()),
            _ => None,
        };
        if let Some(changed_name) = changed_name {
            self.checks.remove(changed_name);
        }
        if let Some(name) = name {
            self.checks.remove(name);
            self.selected = Some(name.to_owned());
            self.select_after_edit = true;
        }
        self.mode = Mode::Browse;
    }

    pub fn restore_checks(&mut self, checks: HashMap<String, CheckResult>) {
        self.checks = checks;
    }

    pub fn has_fresh_check(&self, profile: &str, now: SystemTime) -> bool {
        self.checks
            .get(profile)
            .is_some_and(|check| check.is_fresh(now))
    }

    pub fn record_check(&mut self, profile: &str, check: CheckResult) {
        self.checks.insert(profile.to_owned(), check);
    }

    fn check_display(
        &self,
        profile: &str,
        checking: bool,
        now: SystemTime,
    ) -> (&'static str, Color) {
        let language = self.language;
        if checking {
            return (language.text("갱신 중", "Refreshing"), IN_PROGRESS);
        }
        match self.checks.get(profile) {
            Some(check) if check.is_fresh(now) => {
                (check.state.label(self.language), check.state.color())
            }
            Some(_) => (language.text("만료됨", "Expired"), MUTED),
            None => (language.text("미확인", "Unchecked"), MUTED),
        }
    }

    fn account_id<'a>(&'a self, profile: &'a Profile) -> Option<&'a str> {
        verified_account(&self.checks, &profile.name).or(profile.account_id.as_deref())
    }

    fn filtered<'a>(&self, store: &'a ProfileStore) -> Vec<&'a Profile> {
        let query = self.filter.value.trim().to_lowercase();
        store
            .profiles
            .iter()
            .filter(|profile| {
                query.is_empty()
                    || profile.name.to_lowercase().contains(&query)
                    || profile
                        .account_id
                        .as_deref()
                        .is_some_and(|account| account.contains(&query))
                    || self
                        .account_id(profile)
                        .is_some_and(|account| account.contains(&query))
            })
            .collect()
    }

    fn search_candidates(&self, store: &ProfileStore, include_exact: bool) -> Vec<Candidate> {
        let query = self.filter.value.trim().to_lowercase();
        let mut accounts = BTreeSet::new();
        let mut candidates = Vec::new();
        let mut exact_profile = false;
        for profile in self.filtered(store) {
            let account = self.account_id(profile);
            for value in [profile.account_id.as_deref(), account]
                .into_iter()
                .flatten()
            {
                if value.contains(&query) {
                    accounts.insert(value);
                }
            }
            exact_profile |= profile.name.to_lowercase() == query;
            let label = account.map_or_else(
                || profile.name.clone(),
                |value| format!("{} · {value}", profile.name),
            );
            candidates.push(Candidate::new(&profile.name, label));
        }
        if !include_exact
            && candidates.len() == 1
            && (exact_profile || accounts.contains(query.as_str()))
        {
            return Vec::new();
        }
        candidates.extend(accounts.into_iter().map(Candidate::plain));
        candidates
    }

    fn handle_search(&mut self, key: KeyEvent, store: &ProfileStore) {
        if key.modifiers.is_empty()
            && matches!(key.code, KeyCode::Up | KeyCode::Down)
            && !self.search_dropdown.is_open()
        {
            self.search_dropdown
                .open(self.search_candidates(store, true), None);
        }
        match self.search_dropdown.handle(key, true) {
            DropdownInput::Picked(value) => {
                if store.profiles.iter().any(|profile| profile.name == value) {
                    self.selected = Some(value.clone());
                }
                self.filter = value.as_str().into();
                self.mode = Mode::Browse;
                self.update_selection(store);
                return;
            }
            DropdownInput::Handled => return,
            DropdownInput::Ignored => {}
        }
        match key.code {
            KeyCode::Esc | KeyCode::Enter | KeyCode::Tab if key.kind != KeyEventKind::Press => {}
            KeyCode::Esc => {
                self.search_dropdown.dismiss();
                self.filter = TextInput::default();
                self.mode = Mode::Browse;
            }
            KeyCode::Enter | KeyCode::Down | KeyCode::Tab => {
                self.search_dropdown.dismiss();
                self.mode = Mode::Browse;
            }
            _ => {
                let previous = self.filter.value.clone();
                self.filter.handle(key);
                if self.filter.value != previous {
                    self.search_dropdown
                        .open(self.search_candidates(store, false), None);
                    self.update_selection(store);
                }
            }
        }
    }

    fn update_selection<'a>(&mut self, store: &'a ProfileStore) -> Vec<&'a Profile> {
        let mut visible = self.filtered(store);
        let mut position = self.selected_position(&visible);
        if std::mem::take(&mut self.select_after_edit)
            && position.is_none()
            && self
                .selected
                .as_ref()
                .is_some_and(|name| store.profiles.iter().any(|profile| &profile.name == name))
        {
            self.filter = TextInput::default();
            visible = self.filtered(store);
            position = self.selected_position(&visible);
        }
        if position.is_none()
            && let Some(profile) = visible.first()
        {
            self.selected = Some(profile.name.clone());
            position = Some(0);
        }
        self.table.select(position);
        visible
    }

    fn selected_position(&self, visible: &[&Profile]) -> Option<usize> {
        let name = self.selected.as_deref()?;
        visible.iter().position(|profile| profile.name == name)
    }

    pub fn handle_key(&mut self, key: KeyEvent, store: &ProfileStore) -> Option<Action> {
        if key.kind == KeyEventKind::Release {
            return None;
        }
        self.notice = None;
        if let Some(confirm) = &mut self.quit_confirm {
            if key.kind != KeyEventKind::Press || !ec2_workspace::is_plain(key) {
                return None;
            }
            match key.code {
                KeyCode::Esc => self.quit_confirm = None,
                KeyCode::Left | KeyCode::Right | KeyCode::Tab | KeyCode::BackTab => {
                    *confirm = !*confirm;
                }
                KeyCode::Enter => {
                    let quit = *confirm;
                    self.quit_confirm = None;
                    return quit.then_some(Action::Quit);
                }
                _ => {}
            }
            return None;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('c' | 'C'))
        {
            return (key.kind == KeyEventKind::Press)
                .then(|| self.request_quit())
                .flatten();
        }
        if self.ec2.is_open() {
            return match self.ec2.handle_key(key, self.language) {
                Some(Action::Quit) => self.request_quit(),
                action => action,
            };
        }
        let visible = self.update_selection(store);
        match &mut self.mode {
            Mode::Browse => {}
            Mode::Search => {
                self.handle_search(key, store);
                return None;
            }
            Mode::Edit(editor) => {
                if key.code == KeyCode::Esc
                    && key.kind == KeyEventKind::Press
                    && !editor.dropdown.is_open()
                {
                    self.mode = Mode::Browse;
                } else {
                    return editor.handle(key, store, &self.checks);
                }
                return None;
            }
            Mode::Remove { name, confirm } => {
                let allowed = store
                    .profiles
                    .iter()
                    .find(|profile| profile.name == *name)
                    .is_some_and(can_remove);
                match key.code {
                    KeyCode::Esc | KeyCode::Char('n') => {
                        self.mode = Mode::Browse;
                    }
                    KeyCode::Tab | KeyCode::BackTab | KeyCode::Left | KeyCode::Right if allowed => {
                        *confirm = !*confirm;
                    }
                    KeyCode::Enter if key.kind == KeyEventKind::Press => {
                        if *confirm && allowed {
                            return Some(Action::Remove(name.clone()));
                        }
                        self.mode = Mode::Browse;
                    }
                    _ => {}
                }
                return None;
            }
        }

        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER)
        {
            return None;
        }
        let position = self.table.selected().unwrap_or(0);
        match key.code {
            KeyCode::Up | KeyCode::Down | KeyCode::Home | KeyCode::End if !visible.is_empty() => {
                let last = visible.len() - 1;
                let next = match key.code {
                    KeyCode::Up => position.saturating_sub(1),
                    KeyCode::Down => (position + 1).min(last),
                    KeyCode::Home => 0,
                    _ => last,
                };
                self.table.select(Some(next));
                self.selected = Some(visible[next].name.clone());
                return None;
            }
            KeyCode::Esc => {
                self.filter = TextInput::default();
                return None;
            }
            _ if key.kind != KeyEventKind::Press => return None,
            KeyCode::Char('/') => {
                self.mode = Mode::Search;
                self.search_dropdown
                    .open(self.search_candidates(store, false), None);
                return None;
            }
            KeyCode::Char('q') => return self.request_quit(),
            KeyCode::Char('t') => {
                self.ec2.open_tunnels();
                return None;
            }
            KeyCode::Char('R') => return Some(Action::CheckAll),
            KeyCode::Char('a') => {
                self.mode = Mode::Edit(Box::new(Editor::new(
                    None,
                    store,
                    &self.active_profile,
                    self.language,
                )));
                return None;
            }
            _ => {}
        }
        let profile = visible.get(position)?;
        let name = || profile.name.clone();
        match key.code {
            KeyCode::Enter if matches!(profile.auth, Auth::Sso(_) | Auth::Console) => {
                Some(Action::Login(name()))
            }
            KeyCode::Enter | KeyCode::Char('r') => Some(Action::Check(name())),
            KeyCode::Char('i') => {
                self.ec2.open(profile);
                None
            }
            KeyCode::Char('o') if has_start_url(profile) => Some(Action::OpenPortal(name())),
            KeyCode::Char('c') => Some(Action::OpenConsole(name())),
            KeyCode::Char('e') => {
                self.mode = Mode::Edit(Box::new(Editor::new(
                    Some(profile),
                    store,
                    &self.active_profile,
                    self.language,
                )));
                None
            }
            KeyCode::Char('d') if profile.has_config || profile.has_credentials => {
                self.mode = Mode::Remove {
                    name: name(),
                    confirm: false,
                };
                None
            }
            _ => None,
        }
    }

    pub fn draw(&mut self, frame: &mut Frame<'_>, store: &ProfileStore, checking: &HashSet<&str>) {
        let visible = self.update_selection(store);
        let area = frame.area();
        if area.is_empty() {
            return;
        }
        frame.render_widget(
            Block::new().style(Style::new().fg(TEXT).bg(BACKGROUND)),
            area,
        );
        let [header, body] =
            Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(area);
        self.draw_header(frame, header);
        if let Some(confirm) = self.quit_confirm {
            self.ec2.draw_quit(frame, body, self.language, confirm);
            return;
        }
        if self.ec2.is_open() {
            let notice = self.notice.as_ref().map(|notice| notice.message.as_str());
            self.ec2.draw(frame, body, self.language, notice);
            return;
        }
        match &self.mode {
            Mode::Edit(editor) => editor.draw(frame, body, store, &self.checks),
            Mode::Remove { name, confirm } => self.draw_removal(frame, body, store, name, *confirm),
            Mode::Browse | Mode::Search => {
                self.draw_workspace(frame, body, store, &visible, checking)
            }
        }
    }

    fn draw_header(&self, frame: &mut Frame<'_>, area: Rect) {
        let language = self.language;
        frame.render_widget(Block::new().style(Style::new().bg(BAR)), area);
        let [brand, shell] =
            Layout::horizontal([Constraint::Length(8), Constraint::Fill(1)]).areas(area);
        frame.render_widget(Paragraph::new(Span::styled(" awsctl", accent())), brand);
        let line = match self.notice.as_ref().filter(|_| !self.ec2.is_open()) {
            Some(notice) => Line::from(vec![
                Span::raw(notice.message.lines().next().unwrap_or_default()),
                Span::raw(" "),
            ]),
            None => Line::from(vec![
                Span::styled(
                    language.text("현재 셸  ", "Current shell  "),
                    Style::new().fg(MUTED),
                ),
                Span::raw(self.active_profile.as_str()),
                Span::raw(" "),
            ]),
        };
        frame.render_widget(Paragraph::new(line).right_aligned(), shell);
    }

    fn draw_workspace(
        &mut self,
        frame: &mut Frame<'_>,
        area: Rect,
        store: &ProfileStore,
        visible: &[&Profile],
        checking: &HashSet<&str>,
    ) {
        let language = self.language;
        let selected = self.table.selected().and_then(|index| visible.get(index));
        let primary = if selected.is_some_and(|profile| matches!(profile.auth, Auth::Existing)) {
            language.text("STS 확인", "Check STS")
        } else {
            language.text("로그인", "Login")
        };
        let removal =
            if selected.is_some_and(|profile| !profile.has_config && profile.has_credentials) {
                language.text("키 삭제", "Delete keys")
            } else {
                language.text("설정 삭제", "Delete config")
            };
        let tunnels = self.ec2.tunnel_label(language);
        let actions = [
            ("↑↓", language.text("이동", "Move")),
            ("Enter", primary),
            ("i", "EC2"),
            ("t", tunnels.as_str()),
            ("r", language.text("상태 확인", "Check")),
            ("R", language.text("전체 확인", "Check all")),
            ("a", language.text("추가", "Add")),
            ("e", language.text("편집", "Edit")),
            ("d", removal),
            ("q", language.text("종료", "Quit")),
        ];
        let search_actions = [
            ("↑↓", language.text("후보 선택", "Choose suggestion")),
            ("Tab", language.text("완성", "Complete")),
            ("Enter", language.text("적용", "Apply")),
            ("Esc", language.text("취소", "Cancel")),
        ];
        let actions = if matches!(self.mode, Mode::Search) {
            search_actions.as_slice()
        } else {
            actions.as_slice()
        };
        let key_lines = key_lines(actions, area.width);
        let [search, panes, keys] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Fill(1),
            Constraint::Length((key_lines.len() as u16).min((area.height / 4).max(1))),
        ])
        .areas(area);
        if panes.width >= 72 {
            let [profiles, details] =
                Layout::horizontal([Constraint::Percentage(49), Constraint::Fill(1)]).areas(panes);
            self.draw_profiles(
                frame,
                profiles,
                visible,
                store.profiles.is_empty(),
                checking,
            );
            self.draw_details(frame, details, selected.copied(), checking);
        } else if selected.is_some() && panes.height >= 5 {
            let [profiles, details] = Layout::vertical([
                Constraint::Fill(1),
                Constraint::Length((panes.height - 3).min(9)),
            ])
            .areas(panes);
            self.draw_profiles(frame, profiles, visible, false, checking);
            self.draw_details(frame, details, selected.copied(), checking);
        } else {
            self.draw_profiles(frame, panes, visible, store.profiles.is_empty(), checking);
        }

        frame.render_widget(Paragraph::new(key_lines).style(Style::new().bg(BAR)), keys);
        self.draw_search(frame, search, panes, visible.len(), store.profiles.len());
    }

    fn draw_search(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        panes: Rect,
        visible: usize,
        total: usize,
    ) {
        let language = self.language;
        let count = format!("{visible}/{total} ");
        let [label, input, right] = Layout::horizontal([
            Constraint::Length(if area.width >= 32 {
                if language == Language::English { 10 } else { 8 }
            } else {
                3
            }),
            Constraint::Fill(1),
            Constraint::Length(count.len() as u16),
        ])
        .areas(area);
        let searching = matches!(self.mode, Mode::Search);
        let text = if area.width >= 32 {
            language.text(" / 검색", " / Search")
        } else {
            " / "
        };
        frame.render_widget(Paragraph::new(Span::styled(text, accent())), label);
        let input_area = if searching && total > 0 {
            self.search_dropdown.indicator(frame, input)
        } else {
            input
        };
        self.filter.draw(
            frame,
            input_area,
            searching,
            language.text("프로필 이름 또는 계정", "Profile name or account"),
        );
        frame.render_widget(
            Paragraph::new(Span::styled(count, Style::new().fg(MUTED))).right_aligned(),
            right,
        );
        if searching {
            self.search_dropdown.draw(frame, input, panes);
        }
    }

    fn draw_profiles(
        &mut self,
        frame: &mut Frame<'_>,
        area: Rect,
        visible: &[&Profile],
        empty_store: bool,
        checking: &HashSet<&str>,
    ) {
        let language = self.language;
        if area.is_empty() {
            return;
        }
        if visible.is_empty() {
            let message = if empty_store {
                language.text("a 키로 프로필을 추가하세요.", "Press a to add a profile.")
            } else {
                language.text("일치하는 프로필이 없습니다.", "No matching profiles.")
            };
            frame.render_widget(
                Paragraph::new(message)
                    .style(Style::new().fg(MUTED))
                    .wrap(Wrap { trim: true }),
                area,
            );
            return;
        }
        let header_height = u16::from(area.height >= 2);
        let viewport = usize::from(area.height - header_height);
        let scrollbar = (area.width > 1 && visible.len() > viewport).then_some(Rect::new(
            area.x,
            area.y + header_height,
            1,
            area.height - header_height,
        ));
        let area = if scrollbar.is_some() {
            Rect::new(area.x + 1, area.y, area.width - 1, area.height)
        } else {
            area
        };
        let state_width = if language == Language::English { 14 } else { 7 };
        let extra_width = state_width - 7;
        let show_account = area.width >= 34 + extra_width;
        let show_type =
            area.width >= 54 + extra_width + if language == Language::English { 4 } else { 0 };
        let show_state = area.width >= 20 + extra_width;
        let mut headings = vec![language.text("프로필", "Profile")];
        let mut widths = vec![Constraint::Fill(1)];
        if show_account {
            headings.push(language.text("계정 ID", "Account ID"));
            widths.push(Constraint::Length(12));
        }
        if show_type {
            headings.push(language.text("유형", "Type"));
            widths.push(Constraint::Length(if language == Language::English {
                13
            } else {
                9
            }));
        }
        if show_state {
            headings.push(language.text("상태", "Status"));
            widths.push(Constraint::Length(state_width));
        }
        let now = SystemTime::now();
        let rows = visible.iter().map(|profile| {
            let current = if profile.name == self.active_profile {
                "* "
            } else {
                "  "
            };
            let mut cells = vec![Cell::from(Line::from(vec![
                Span::styled(current, Style::new().fg(ACCENT)),
                Span::raw(profile.name.as_str()),
            ]))];
            if show_account {
                cells.push(Cell::from(
                    self.account_id(profile).unwrap_or("—").to_owned(),
                ));
            }
            if show_type {
                cells.push(Cell::from(auth_label(profile, self.language)));
            }
            if show_state {
                let (label, color) = self.check_display(
                    &profile.name,
                    checking.contains(profile.name.as_str()),
                    now,
                );
                cells.push(Cell::from(Span::styled(label, Style::new().fg(color))));
            }
            Row::new(cells)
        });
        let mut table = Table::new(rows, widths)
            .row_highlight_style(Style::new().bg(SELECTED))
            .highlight_symbol(Line::from(Span::styled("› ", accent())))
            .highlight_spacing(HighlightSpacing::Always);
        if header_height != 0 {
            table = table.header(Row::new(headings).style(Style::new().fg(MUTED)));
        }
        frame.render_stateful_widget(table, area, &mut self.table);
        if let Some(scrollbar_area) = scrollbar {
            // Each position is a possible first row, including the last full viewport.
            let mut state = ScrollbarState::new(visible.len() - viewport + 1)
                .viewport_content_length(viewport)
                .position(self.table.offset());
            let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalLeft)
                .begin_symbol(None)
                .end_symbol(None)
                .track_symbol(Some("┊"))
                .track_style(BORDER)
                .thumb_symbol("│")
                .thumb_style(MUTED);
            frame.render_stateful_widget(scrollbar, scrollbar_area, &mut state);
        }
    }

    fn draw_details(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        profile: Option<&Profile>,
        checking: &HashSet<&str>,
    ) {
        let language = self.language;
        let Some(profile) = profile else {
            return;
        };
        let border = if area.width >= 35 && frame.area().width >= 72 {
            Block::bordered()
        } else {
            Block::new().borders(ratatui::widgets::Borders::TOP)
        }
        .border_style(Style::new().fg(BORDER));
        let body = border.inner(area);
        frame.render_widget(border, area);
        if body.is_empty() {
            return;
        }

        let check = self.checks.get(&profile.name);
        let mut keys = Vec::new();
        if has_start_url(profile) {
            keys.push(("o", "Start URL"));
        }
        keys.push(("c", language.text("콘솔", "Console")));
        let [details, shortcuts] = Layout::vertical([
            Constraint::Fill(1),
            Constraint::Length(u16::from(body.height >= 3)),
        ])
        .areas(body);

        let mut authentication = auth_label(profile, self.language).to_owned();
        if let Auth::Sso(sso) = &profile.auth
            && let Some(session) = sso.session.as_deref()
        {
            authentication.push_str(" · ");
            authentication.push_str(session);
        }
        let now = SystemTime::now();
        let (status, color) =
            self.check_display(&profile.name, checking.contains(profile.name.as_str()), now);
        let mut lines = vec![
            Line::from(Span::styled(profile.name.as_str(), accent())),
            detail(
                language.text("상태", "Status"),
                Span::styled(status, Style::new().fg(color)),
            ),
        ];
        if details.height <= 7 {
            lines.push(Line::from(format!(
                "{}  {}  {}",
                authentication,
                self.account_id(profile).unwrap_or("—"),
                profile.region.as_deref().unwrap_or("—")
            )));
        } else {
            lines.extend([
                detail(language.text("인증", "Authentication"), authentication),
                detail(
                    language.text("계정 ID", "Account ID"),
                    self.account_id(profile).unwrap_or("—"),
                ),
                detail(
                    language.text("설정 리전", "Region"),
                    profile.region.as_deref().unwrap_or("—"),
                ),
            ]);
        }
        if let Some(check) = check {
            let age = now.duration_since(check.checked_at).unwrap_or_default();
            let freshness = if check.is_fresh(now) {
                ""
            } else {
                language.text(" · 갱신 필요", " · refresh needed")
            };
            lines.push(detail(
                language.text("마지막 확인", "Last checked"),
                format!(
                    "{}{}",
                    elapsed_label(age.as_secs(), self.language),
                    freshness
                ),
            ));
            if let CheckState::Verified { account, arn } = &check.state {
                if details.height > 7 {
                    lines.push(detail(
                        language.text("확인된 계정", "Verified account"),
                        account.as_str(),
                    ));
                }
                lines.push(detail(
                    language.text("확인된 주체", "Verified identity"),
                    arn.as_str(),
                ));
            }
        } else {
            lines.push(detail(
                language.text("마지막 확인", "Last checked"),
                language.text("미확인", "Unchecked"),
            ));
        }
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), details);
        frame.render_widget(
            Paragraph::new(key_lines(&keys, shortcuts.width)).style(Style::new().bg(BAR)),
            shortcuts,
        );
    }

    fn draw_removal(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        store: &ProfileStore,
        name: &str,
        confirm: bool,
    ) {
        let language = self.language;
        let Some(profile) = store.profiles.iter().find(|profile| profile.name == name) else {
            return;
        };
        let allowed = can_remove(profile);
        let credentials_only = !profile.has_config && profile.has_credentials;
        let section = if credentials_only || name == "default" {
            format!("[{name}]")
        } else {
            format!("[profile {name}]")
        };
        let (path, title, action, file_label) = if credentials_only {
            (
                &store.paths.credentials,
                language.text("로컬 키 삭제", "Delete local keys"),
                language.text(" 키 삭제 ", " Delete keys "),
                language.text("키 파일", "Key file"),
            )
        } else {
            (
                &store.paths.config,
                language.text("프로필 설정 삭제", "Delete profile config"),
                language.text(" 설정 삭제 ", " Delete config "),
                language.text("설정 파일", "Config file"),
            )
        };
        let path = path.display().to_string();
        let dependent_profiles = if profile.dependents.is_empty() {
            language.text("없음", "None").to_owned()
        } else {
            profile.dependents.join(", ")
        };
        let active = if name == self.active_profile {
            language.text("이 프로필을 사용 중", "Using this profile")
        } else {
            self.active_profile.as_str()
        };
        let retention = if credentials_only {
            language.text(
                "로컬 키를 백업 없이 삭제합니다.",
                "No backup. Local keys deleted.",
            )
        } else if profile.has_inline_credentials {
            language.text(
                "설정 안에 자격 증명이 있어 삭제할 수 없습니다.",
                "Cannot delete config containing credentials.",
            )
        } else if profile.has_credentials {
            language.text(
                "공유 자격 증명 파일의 키는 보존됩니다.",
                "Keys in shared credentials are kept.",
            )
        } else {
            language.text(
                "공유 SSO 세션과 인증 캐시는 보존됩니다.",
                "Shared SSO sessions and auth caches are kept.",
            )
        };
        let mut lines = vec![detail(language.text("삭제 대상", "Local section"), section)];
        if language == Language::English {
            // Show the longer English safety text before optional metadata and file paths.
            lines.push(detail("Credentials", retention));
            lines.push(detail("Scope", "Only this local section."));
        }
        lines.extend([
            detail(language.text("현재 셸", "Current shell"), active),
            detail(
                language.text("종속 프로필", "Dependents"),
                dependent_profiles,
            ),
        ]);
        if language == Language::Korean {
            lines.push(detail("자격 증명", retention));
        }
        if profile.has_config && profile.has_credentials && !profile.has_inline_credentials {
            lines.push(detail(
                language.text("키 삭제", "Delete keys"),
                language.text(
                    "삭제 후 d로 키를 삭제할 수 있습니다.",
                    "After config removal, d deletes keys.",
                ),
            ));
        }
        lines.push(detail(file_label, path));
        let content = modal_body(frame, area, title);
        let message = if !profile.dependents.is_empty() {
            language.text(
                "종속 프로필이 있어 삭제할 수 없습니다.",
                "Cannot delete: dependent profiles exist.",
            )
        } else {
            ""
        };
        let single_line_width = if language == Language::English {
            55
        } else {
            45
        };
        let action_height = if content.width < single_line_width && content.height >= 8 {
            2
        } else {
            1
        };
        let [description, status, keys] = modal_layout(content, message, action_height);
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), description);
        draw_feedback(frame, status, message, ERROR);
        let mut choices = vec![Span::styled(
            language.text(" 취소 ", " Cancel "),
            if confirm {
                Style::new().fg(MUTED)
            } else {
                button_selected(TEXT)
            },
        )];
        if allowed {
            choices.extend([
                Span::raw("  "),
                Span::styled(
                    action,
                    if confirm {
                        button_selected(ERROR)
                    } else {
                        Style::new().fg(ERROR)
                    },
                ),
            ]);
        }
        let hint = if allowed {
            language.text("   Tab 전환 · Enter 선택", "   Tab switch · Enter select")
        } else {
            language.text("   Enter 닫기", "   Enter close")
        };
        let hint = Span::styled(hint, Style::new().fg(MUTED));
        let lines = if action_height == 1 {
            choices.push(hint);
            vec![Line::from(choices)]
        } else {
            vec![Line::from(choices), Line::from(hint)]
        };
        frame.render_widget(Paragraph::new(lines).style(Style::new().bg(BAR)), keys);
    }
}

fn accent() -> Style {
    Style::new().fg(ACCENT).add_modifier(Modifier::BOLD)
}

fn button_selected(color: Color) -> Style {
    Style::new()
        .fg(color)
        .bg(SELECTED)
        .add_modifier(Modifier::BOLD)
}

fn detail<'a>(label: &'static str, value: impl Into<Span<'a>>) -> Line<'a> {
    Line::from(vec![
        Span::styled(label, Style::new().fg(MUTED)),
        Span::raw("  "),
        value.into(),
    ])
}

fn auth_label(profile: &Profile, language: Language) -> &'static str {
    if !profile.has_config && profile.has_credentials {
        return language.text("키만 보존", "Keys only");
    }
    match profile.auth {
        Auth::Sso(_) => "SSO",
        Auth::Console => "Console",
        Auth::Existing => language.text("기존 키", "Existing keys"),
    }
}

fn has_start_url(profile: &Profile) -> bool {
    matches!(&profile.auth, Auth::Sso(sso) if sso.start_url.as_ref().is_some_and(|url| !url.trim().is_empty()))
}

fn verified_account<'a>(
    checks: &'a HashMap<String, CheckResult>,
    profile: &str,
) -> Option<&'a str> {
    match &checks.get(profile)?.state {
        CheckState::Verified { account, .. } => Some(account),
        _ => None,
    }
}

fn can_remove(profile: &Profile) -> bool {
    (profile.has_config || profile.has_credentials)
        && !profile.has_inline_credentials
        && profile.dependents.is_empty()
}

fn elapsed_label(seconds: u64, language: Language) -> String {
    match seconds {
        0..60 => language.text("방금", "Just now").to_owned(),
        60..3600 => match language {
            Language::Korean => format!("{}분 전", seconds / 60),
            Language::English => format!("{}m ago", seconds / 60),
        },
        3600..86400 => match language {
            Language::Korean => format!("{}시간 전", seconds / 3600),
            Language::English => format!("{}h ago", seconds / 3600),
        },
        _ => match language {
            Language::Korean => format!("{}일 전", seconds / 86400),
            Language::English => format!("{}d ago", seconds / 86400),
        },
    }
}

fn status_height(area: Rect) -> u16 {
    if area.height >= 10 { 2 } else { 1 }
}

fn draw_feedback(frame: &mut Frame<'_>, area: Rect, message: &str, color: Color) {
    if !message.is_empty() {
        frame.render_widget(
            Paragraph::new(message)
                .style(Style::new().fg(color))
                .wrap(Wrap { trim: true }),
            area,
        );
    }
}

fn key_lines<'a>(keys: &[(&'a str, &str)], available_width: u16) -> Vec<Line<'a>> {
    let mut lines = vec![Line::default()];
    let mut width = 0;
    for (key, label) in keys {
        let entry = [
            Span::styled(*key, accent()),
            Span::styled(format!(" {label}  "), Style::new().fg(MUTED)),
        ];
        let entry_width = entry.iter().map(Span::width).sum::<usize>();
        if width > 0 && width + entry_width > usize::from(available_width) {
            lines.push(Line::default());
            width = 0;
        }
        lines.last_mut().expect("one line").spans.extend(entry);
        width += entry_width;
    }
    lines
}

fn modal_body(frame: &mut Frame<'_>, area: Rect, title: &'static str) -> Rect {
    let width = area.width.min(78);
    let area = Rect::new(
        area.x + (area.width - width) / 2,
        area.y,
        width,
        area.height,
    );
    let block = if area.height >= 4 && area.width >= 4 {
        Block::bordered().border_style(Style::new().fg(BORDER))
    } else {
        Block::new()
    }
    .title(Span::styled(title, accent()));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    inner
}

fn modal_layout(area: Rect, report: &str, action_height: u16) -> [Rect; 3] {
    Layout::vertical([
        Constraint::Fill(1),
        Constraint::Length(if report.is_empty() {
            0
        } else {
            status_height(area)
        }),
        Constraint::Length(action_height),
    ])
    .areas(area)
}

#[derive(Default)]
struct TextInput {
    value: String,
    cursor: usize,
}

impl From<&str> for TextInput {
    fn from(value: &str) -> Self {
        Self {
            value: value.to_owned(),
            cursor: value.len(),
        }
    }
}

impl TextInput {
    fn previous(&self) -> usize {
        self.value[..self.cursor]
            .char_indices()
            .next_back()
            .map_or(0, |(index, _)| index)
    }

    fn next(&self) -> usize {
        self.cursor
            + self.value[self.cursor..]
                .chars()
                .next()
                .map_or(0, char::len_utf8)
    }

    fn handle(&mut self, key: KeyEvent) {
        if key
            .modifiers
            .intersects(KeyModifiers::ALT | KeyModifiers::SUPER)
        {
            return;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            if key.code == KeyCode::Char('u') {
                self.value.clear();
                self.cursor = 0;
            }
            return;
        }
        match key.code {
            KeyCode::Char(character) if character.is_ascii_graphic() || character == ' ' => {
                self.value.insert(self.cursor, character);
                self.cursor += 1;
            }
            KeyCode::Backspace => {
                let previous = self.previous();
                self.value.drain(previous..self.cursor);
                self.cursor = previous;
            }
            KeyCode::Delete => {
                self.value.drain(self.cursor..self.next());
            }
            KeyCode::Left => self.cursor = self.previous(),
            KeyCode::Right => self.cursor = self.next(),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.value.len(),
            _ => {}
        }
    }

    fn draw(&self, frame: &mut Frame<'_>, area: Rect, focused: bool, placeholder: &str) {
        if area.is_empty() {
            return;
        }
        let mut position = 0;
        let mut first_visible = self.cursor;
        if focused {
            for (index, character) in self.value[..self.cursor].char_indices().rev() {
                let width = if character.is_control() {
                    0
                } else {
                    Span::raw(character.to_string()).width() as u16
                };
                if position + width >= area.width {
                    break;
                }
                position += width;
                first_visible = index;
            }
        }
        let style = if focused {
            Style::new().bg(SELECTED)
        } else {
            Style::new()
        };
        let content = if self.value.is_empty() {
            Span::styled(placeholder, Style::new().fg(MUTED))
        } else {
            let visible = &self.value[if focused { first_visible } else { 0 }..];
            Span::raw(
                visible
                    .chars()
                    .filter(|character| !character.is_control())
                    .collect::<String>(),
            )
        };
        frame.render_widget(Paragraph::new(content).style(style), area);
        if focused {
            frame.set_cursor_position((area.x + position, area.y));
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AuthKind {
    Sso,
    Console,
    Existing,
}

impl AuthKind {
    const OPTIONS: [Self; 3] = [Self::Sso, Self::Console, Self::Existing];

    fn label(self, language: Language) -> &'static str {
        match self {
            Self::Sso => "SSO",
            Self::Console => "Console",
            Self::Existing => language.text("기존 키", "Existing keys"),
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
enum SessionMode {
    Existing(String),
    New,
    Legacy,
}

impl SessionMode {
    fn options(store: &ProfileStore) -> impl Iterator<Item = Self> {
        store
            .sessions
            .iter()
            .map(|session| Self::Existing(session.name.clone()))
            .chain([Self::New, Self::Legacy])
    }

    fn choice_key(&self) -> String {
        match self {
            Self::Existing(name) => format!("existing:{name}"),
            Self::New => "new".into(),
            Self::Legacy => "legacy".into(),
        }
    }

    fn label(&self, language: Language) -> &str {
        match self {
            Self::Existing(name) => name,
            Self::New => language.text("새 SSO 세션", "New SSO session"),
            Self::Legacy => language.text("레거시 SSO 설정", "Legacy SSO config"),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Name,
    Auth,
    Region,
    Session,
    Account,
    Role,
    SessionName,
    SsoRegion,
    StartUrl,
}

impl Field {
    fn label(self, language: Language) -> &'static str {
        match self {
            Self::Name => language.text("프로필 이름", "Profile name"),
            Self::Auth => language.text("인증 유형", "Authentication"),
            Self::Region => language.text("기본 리전", "Default region"),
            Self::Session => language.text("SSO 세션", "SSO session"),
            Self::Account => language.text("AWS 계정 ID", "AWS account ID"),
            Self::Role => language.text("권한 세트", "Permission set"),
            Self::SessionName => language.text("새 세션 이름", "New session"),
            Self::SsoRegion => language.text("SSO 리전", "SSO region"),
            Self::StartUrl => "Start URL",
        }
    }

    fn placeholder(self, language: Language) -> &'static str {
        match self {
            Self::Region | Self::SsoRegion => "ap-northeast-2",
            Self::Account => language.text("12자리 AWS 계정 ID", "12-digit AWS account ID"),
            Self::StartUrl => "https://example.awsapps.com/start",
            _ => "",
        }
    }
}

struct Editor {
    language: Language,
    original_name: Option<String>,
    name: TextInput,
    locked_name: bool,
    auth: AuthKind,
    locked_auth: bool,
    region: TextInput,
    session: SessionMode,
    account: TextInput,
    role: TextInput,
    session_name: TextInput,
    sso_region: TextInput,
    start_url: TextInput,
    focus: Field,
    dropdown: Dropdown,
}

impl Editor {
    fn new(
        profile: Option<&Profile>,
        store: &ProfileStore,
        active_profile: &str,
        language: Language,
    ) -> Self {
        let first_session = store.sessions.first().map_or(SessionMode::New, |session| {
            SessionMode::Existing(session.name.clone())
        });
        let mut editor = Self {
            language,
            original_name: profile.map(|profile| profile.name.clone()),
            name: profile.map_or("", |profile| profile.name.as_str()).into(),
            locked_name: false,
            auth: AuthKind::Sso,
            locked_auth: false,
            region: profile
                .and_then(|profile| profile.region.as_deref())
                .unwrap_or_default()
                .into(),
            session: first_session,
            account: profile
                .and_then(|profile| profile.account_id.as_deref())
                .unwrap_or_default()
                .into(),
            role: TextInput::default(),
            session_name: TextInput::default(),
            sso_region: TextInput::default(),
            start_url: TextInput::default(),
            focus: Field::Name,
            dropdown: Dropdown::default(),
        };
        if let Some(profile) = profile {
            editor.locked_auth = profile.has_credentials || profile.has_inline_credentials;
            editor.locked_name = editor.locked_auth
                || !profile.dependents.is_empty()
                || profile.name == active_profile;
            if editor.locked_name {
                editor.focus = Field::Region;
            }
            editor.auth = match &profile.auth {
                Auth::Sso(sso) => {
                    editor.session = sso.session.as_ref().map_or(SessionMode::Legacy, |name| {
                        SessionMode::Existing(name.clone())
                    });
                    editor.role = sso.role_name.as_deref().unwrap_or_default().into();
                    editor.sso_region = sso.sso_region.as_deref().unwrap_or_default().into();
                    editor.start_url = sso.start_url.as_deref().unwrap_or_default().into();
                    AuthKind::Sso
                }
                Auth::Console => AuthKind::Console,
                Auth::Existing => AuthKind::Existing,
            };
        }
        editor
    }

    fn fields(&self) -> Vec<Field> {
        let mut fields = vec![Field::Name, Field::Auth, Field::Region];
        if self.auth == AuthKind::Sso {
            fields.extend([Field::Session, Field::Account, Field::Role]);
            if !matches!(self.session, SessionMode::Existing(_)) {
                if self.session == SessionMode::New {
                    fields.push(Field::SessionName);
                }
                fields.extend([Field::SsoRegion, Field::StartUrl]);
            }
        }
        fields
    }

    fn locked(&self, field: Field) -> bool {
        (field == Field::Name && self.locked_name) || (field == Field::Auth && self.locked_auth)
    }

    fn change_focus(&mut self, forward: bool) {
        self.dropdown.dismiss();
        let fields: Vec<Field> = self
            .fields()
            .into_iter()
            .filter(|field| !self.locked(*field))
            .collect();
        let index = fields.iter().position(|field| *field == self.focus);
        self.focus = fields[rotate(index, fields.len(), forward)];
    }

    fn change_choice(&mut self, forward: bool, store: &ProfileStore) {
        self.dropdown.dismiss();
        match self.focus {
            Field::Auth if !self.locked_auth => {
                let options = AuthKind::OPTIONS;
                let index = options.iter().position(|auth| *auth == self.auth);
                self.auth = options[rotate(index, options.len(), forward)];
            }
            Field::Session => {
                let options: Vec<_> = SessionMode::options(store).collect();
                let index = options.iter().position(|session| *session == self.session);
                self.session = options[rotate(index, options.len(), forward)].clone();
            }
            _ => {}
        }
    }

    fn candidates(
        &self,
        store: &ProfileStore,
        checks: &HashMap<String, CheckResult>,
    ) -> Vec<Candidate> {
        if self.locked(self.focus) {
            return Vec::new();
        }
        match self.focus {
            Field::Auth => AuthKind::OPTIONS
                .into_iter()
                .map(|auth| Candidate::plain(auth.label(self.language)))
                .collect(),
            Field::Session => SessionMode::options(store)
                .map(|session| Candidate::new(session.choice_key(), session.label(self.language)))
                .collect(),
            Field::Region | Field::SsoRegion => dropdown::regions(),
            Field::Account => store
                .profiles
                .iter()
                .flat_map(|profile| {
                    [
                        profile.account_id.as_deref(),
                        verified_account(checks, &profile.name),
                    ]
                })
                .flatten()
                .filter(|value| {
                    value.len() == 12 && value.bytes().all(|byte| byte.is_ascii_digit())
                })
                .collect::<BTreeSet<_>>()
                .into_iter()
                .map(Candidate::plain)
                .collect(),
            Field::Role => self.role_candidates(store),
            Field::StartUrl => store
                .sessions
                .iter()
                .filter_map(|session| session.start_url.as_deref())
                .chain(
                    store
                        .profiles
                        .iter()
                        .filter_map(|profile| match &profile.auth {
                            Auth::Sso(sso) => sso.start_url.as_deref(),
                            _ => None,
                        }),
                )
                .filter(|value| !value.is_empty())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .map(Candidate::plain)
                .collect(),
            Field::Name | Field::SessionName => Vec::new(),
        }
    }

    fn role_candidates(&self, store: &ProfileStore) -> Vec<Candidate> {
        let account = self.account.value.trim();
        let (session_name, start_url, region) = match &self.session {
            SessionMode::Existing(name) => {
                let session = store.sessions.iter().find(|session| session.name == *name);
                (
                    Some(name.as_str()),
                    session.and_then(|entry| entry.start_url.as_deref()),
                    session.and_then(|entry| entry.region.as_deref()),
                )
            }
            _ => (
                None,
                Some(self.start_url.value.trim()).filter(|value| !value.is_empty()),
                Some(self.sso_region.value.trim()).filter(|value| !value.is_empty()),
            ),
        };
        store
            .profiles
            .iter()
            .filter(|profile| account.is_empty() || profile.account_id.as_deref() == Some(account))
            .filter_map(|profile| {
                let Auth::Sso(sso) = &profile.auth else {
                    return None;
                };
                let same_session = session_name.is_some() && session_name == sso.session.as_deref();
                let compatible_region = region.is_none() || region == sso.sso_region.as_deref();
                let compatible_portal = start_url
                    .map_or(session_name.is_none() && !account.is_empty(), |url| {
                        sso.start_url.as_deref() == Some(url)
                    });
                (same_session || (compatible_region && compatible_portal))
                    .then_some(sso.role_name.as_deref())
                    .flatten()
            })
            .filter(|role| !role.is_empty())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(Candidate::plain)
            .collect()
    }

    fn apply_candidate(&mut self, value: &str, store: &ProfileStore) {
        match self.focus {
            Field::Auth => {
                if let Some(auth) = AuthKind::OPTIONS
                    .into_iter()
                    .find(|auth| auth.label(self.language) == value)
                {
                    self.auth = auth;
                }
            }
            Field::Session => {
                if let Some(session) =
                    SessionMode::options(store).find(|session| session.choice_key() == value)
                {
                    self.session = session;
                }
            }
            field => {
                if let Some(input) = self.text_input_mut(field) {
                    *input = value.into();
                }
            }
        }
    }

    fn handle(
        &mut self,
        key: KeyEvent,
        store: &ProfileStore,
        checks: &HashMap<String, CheckResult>,
    ) -> Option<Action> {
        if key
            .modifiers
            .intersects(KeyModifiers::ALT | KeyModifiers::SUPER)
        {
            return None;
        }
        if key.modifiers.is_empty()
            && matches!(key.code, KeyCode::Up | KeyCode::Down)
            && !self.dropdown.is_open()
        {
            let candidates = self.candidates(store, checks);
            match self.focus {
                Field::Auth => self
                    .dropdown
                    .open(candidates, Some(self.auth.label(self.language))),
                Field::Session => self
                    .dropdown
                    .open(candidates, Some(&self.session.choice_key())),
                field => {
                    let text = self
                        .text_input(field)
                        .map(|input| input.value.clone())
                        .unwrap_or_default();
                    self.dropdown.open_matching(candidates, &text);
                }
            }
        }
        match self.dropdown.handle(key, false) {
            DropdownInput::Picked(value) => {
                self.apply_candidate(&value, store);
                return None;
            }
            DropdownInput::Handled => return None,
            DropdownInput::Ignored => {}
        }
        if key.code == KeyCode::Enter && key.kind == KeyEventKind::Press {
            self.dropdown.dismiss();
            return Some(self.save());
        }
        match key.code {
            KeyCode::Tab => self.change_focus(!key.modifiers.contains(KeyModifiers::SHIFT)),
            KeyCode::BackTab | KeyCode::Up => self.change_focus(false),
            KeyCode::Down => self.change_focus(true),
            KeyCode::Left | KeyCode::Right
                if matches!(self.focus, Field::Auth | Field::Session) =>
            {
                self.change_choice(key.code == KeyCode::Right, store);
            }
            _ if !self.locked(self.focus) => {
                if let Some(input) = self.text_input_mut(self.focus) {
                    let previous = input.value.clone();
                    input.handle(key);
                    if input.value != previous {
                        let text = input.value.clone();
                        self.dropdown.suggest(self.candidates(store, checks), &text);
                    }
                }
            }
            _ => {}
        }
        None
    }

    fn save(&self) -> Action {
        let region = self.region.value.trim();
        let auth = match self.auth {
            AuthKind::Sso => {
                let start_url = self.start_url.value.trim();
                let region = self.sso_region.value.trim();
                let session = match &self.session {
                    SessionMode::Existing(name) => SessionChoice::Existing(name.clone()),
                    SessionMode::New => SessionChoice::New {
                        name: self.session_name.value.trim().to_owned(),
                        start_url: start_url.to_owned(),
                        region: region.to_owned(),
                    },
                    SessionMode::Legacy => SessionChoice::Legacy {
                        start_url: start_url.to_owned(),
                        region: region.to_owned(),
                    },
                };
                EditAuth::Sso {
                    account_id: self.account.value.trim().to_owned(),
                    role_name: self.role.value.trim().to_owned(),
                    session,
                }
            }
            AuthKind::Console => EditAuth::Console,
            AuthKind::Existing => EditAuth::Existing,
        };
        Action::Save {
            original_name: self.original_name.clone(),
            input: ProfileInput {
                name: self.name.value.trim().to_owned(),
                region: (!region.is_empty()).then(|| region.to_owned()),
                auth,
            },
        }
    }

    fn text_input(&self, field: Field) -> Option<&TextInput> {
        match field {
            Field::Name => Some(&self.name),
            Field::Region => Some(&self.region),
            Field::Account => Some(&self.account),
            Field::Role => Some(&self.role),
            Field::SessionName => Some(&self.session_name),
            Field::SsoRegion => Some(&self.sso_region),
            Field::StartUrl => Some(&self.start_url),
            _ => None,
        }
    }

    fn text_input_mut(&mut self, field: Field) -> Option<&mut TextInput> {
        match field {
            Field::Name => Some(&mut self.name),
            Field::Region => Some(&mut self.region),
            Field::Account => Some(&mut self.account),
            Field::Role => Some(&mut self.role),
            Field::SessionName => Some(&mut self.session_name),
            Field::SsoRegion => Some(&mut self.sso_region),
            Field::StartUrl => Some(&mut self.start_url),
            _ => None,
        }
    }

    fn draw(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        store: &ProfileStore,
        checks: &HashMap<String, CheckResult>,
    ) {
        let language = self.language;
        let title = if self.original_name.is_some() {
            language.text("프로필 편집", "Edit profile")
        } else {
            language.text("프로필 추가", "Add profile")
        };
        let content = modal_body(frame, area, title);
        let has_selection = self.dropdown.has_selection();
        let hints = [
            (
                "Tab",
                if has_selection {
                    language.text("완성", "Complete")
                } else {
                    language.text("이동", "Move")
                },
            ),
            ("↑↓", language.text("후보 선택", "Suggestions")),
            ("←→", language.text("선택", "Choose")),
            (
                "Enter",
                if has_selection {
                    language.text("적용", "Apply")
                } else {
                    language.text("저장", "Save")
                },
            ),
            (
                "Esc",
                if self.dropdown.is_open() {
                    language.text("닫기", "Close")
                } else {
                    language.text("취소", "Cancel")
                },
            ),
        ];
        let key_lines = key_lines(&hints, content.width);
        let action_height = (key_lines.len() as u16).min((content.height / 4).max(1));
        let [fields_area, keys] =
            Layout::vertical([Constraint::Fill(1), Constraint::Length(action_height)])
                .areas(content);
        frame.render_widget(Paragraph::new(key_lines).style(Style::new().bg(BAR)), keys);

        let fields = self.fields();
        let focus = fields
            .iter()
            .position(|field| *field == self.focus)
            .unwrap_or(0);
        let rows = usize::from(fields_area.height);
        let first = focus.saturating_sub(rows.saturating_sub(1));
        let has_candidates = self.dropdown.is_open() || !self.candidates(store, checks).is_empty();
        let mut popup = None;
        for (index, &field) in fields.iter().skip(first).take(rows).enumerate() {
            let row = Rect::new(
                fields_area.x,
                fields_area.y + index as u16,
                fields_area.width,
                1,
            );
            let suggest = has_candidates && self.focus == field;
            let value = self.draw_field(frame, row, store, field, suggest);
            if suggest {
                popup = Some(value);
            }
        }
        if first == 0
            && rows > fields.len()
            && self.auth == AuthKind::Sso
            && let SessionMode::Existing(name) = &self.session
        {
            let note = store
                .sessions
                .iter()
                .find(|session| session.name == *name)
                .map_or_else(
                    || {
                        format!(
                            "{} {name}",
                            language
                                .text("공유 세션을 찾을 수 없습니다.", "Shared session not found.")
                        )
                    },
                    |session| {
                        format!(
                            "{} · {}",
                            session.region.as_deref().unwrap_or("—"),
                            session.start_url.as_deref().unwrap_or("—")
                        )
                    },
                );
            let y = fields_area.y + fields.len() as u16;
            let note_area = Rect::new(
                fields_area.x,
                y,
                fields_area.width,
                fields_area.bottom() - y,
            );
            draw_feedback(frame, note_area, &note, MUTED);
        }
        if let Some(value) = popup {
            self.dropdown.draw(frame, value, fields_area);
        }
    }

    fn draw_field(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        store: &ProfileStore,
        field: Field,
        suggest: bool,
    ) -> Rect {
        let language = self.language;
        let label_width = if area.width >= 30 {
            16
        } else {
            (area.width / 2 + 2).min(15)
        };
        let [label, value] =
            Layout::horizontal([Constraint::Length(label_width), Constraint::Fill(1)]).areas(area);
        let focused = self.focus == field;
        let locked = self.locked(field);
        let label_style = if focused {
            accent()
        } else {
            Style::new().fg(MUTED)
        };
        let marker = if focused { "› " } else { "  " };
        frame.render_widget(
            Paragraph::new(Span::styled(
                format!("{marker}{}", field.label(self.language)),
                label_style,
            )),
            label,
        );
        let input_area = if suggest {
            self.dropdown.indicator(frame, value)
        } else {
            value
        };
        if let Some(input) = self.text_input(field) {
            input.draw(frame, input_area, focused, field.placeholder(self.language));
            return value;
        }
        let text = match field {
            Field::Auth => self.auth.label(self.language),
            Field::Session => self.session.label(language),
            _ => "",
        };
        let line = if focused {
            Line::from(format!("‹ {text} ›"))
        } else if locked {
            Line::from(format!("{text} · {}", language.text("고정", "locked")))
        } else {
            Line::from(text)
        };
        let missing_session = field == Field::Session
            && matches!(&self.session, SessionMode::Existing(name) if !store.sessions.iter().any(|session| session.name == *name));
        let style = match (focused, missing_session) {
            (true, true) => button_selected(WARNING),
            (true, false) => button_selected(TEXT),
            (false, true) => Style::new().fg(WARNING),
            _ => Style::new(),
        };
        frame.render_widget(Paragraph::new(line).style(style), input_area);
        value
    }
}

fn rotate(index: Option<usize>, len: usize, forward: bool) -> usize {
    match (index, forward) {
        (Some(index), true) => (index + 1) % len,
        (Some(index), false) => (index + len - 1) % len,
        (None, true) => 0,
        (None, false) => len - 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::ConfigPaths;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use std::fs;
    use tempfile::TempDir;

    const CONFIG: &str = "\
[profile alpha]
region = ap-northeast-2
sso_session = team
sso_account_id = 123456789012
sso_role_name = Developer
[sso-session team]
sso_start_url = https://team.awsapps.com/start
sso_region = ap-northeast-2
[profile browser]
login_session = example
[profile legacy]
sso_start_url = https://legacy.awsapps.com/start
sso_region = us-west-2
sso_account_id = 210987654321
sso_role_name = ReadOnly
[profile keys]
region = us-west-2
[profile protected]
region = eu-west-1
[profile dependent]
source_profile = protected
[profile inline]
aws_access_key_id = fixture-only
";

    fn fixture(config: &str) -> (TempDir, ProfileStore) {
        let directory = tempfile::tempdir().unwrap();
        let paths = ConfigPaths {
            config: directory.path().join("config"),
            credentials: directory.path().join("credentials"),
        };
        fs::write(&paths.config, config).unwrap();
        fs::write(
            &paths.credentials,
            "[keys]\naws_access_key_id = fixture-only\n",
        )
        .unwrap();
        let store = ProfileStore::load(paths).unwrap();
        (directory, store)
    }

    fn key(ui: &mut Ui, store: &ProfileStore, code: KeyCode) -> Option<Action> {
        ui.handle_key(KeyEvent::new(code, KeyModifiers::NONE), store)
    }

    fn type_text(ui: &mut Ui, store: &ProfileStore, text: &str) {
        for character in text.chars() {
            assert!(key(ui, store, KeyCode::Char(character)).is_none());
        }
    }

    fn screenshot(ui: &mut Ui, store: &ProfileStore, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| ui.draw(frame, store, &HashSet::new()))
            .unwrap();
        terminal.backend().to_string()
    }

    fn ec2_instance(id: &str, name: &str, ssm: ec2::SsmStatus) -> ec2::Instance {
        ec2::Instance {
            id: id.to_owned(),
            name: name.to_owned(),
            state: "running".to_owned(),
            private_ip: Some("10.0.0.23".to_owned()),
            public_dns: None,
            ssm,
        }
    }

    fn ec2_inventory(instances: Vec<ec2::Instance>) -> ec2::Inventory {
        ec2::Inventory {
            account: "123456789012".to_owned(),
            instances,
            ssm_unavailable: false,
        }
    }

    fn open_ec2(ui: &mut Ui, store: &ProfileStore) -> ec2::Scope {
        assert!(key(ui, store, KeyCode::Char('i')).is_none());
        let Some(Action::LoadInstances {
            scope,
            remember: true,
        }) = key(ui, store, KeyCode::Enter)
        else {
            panic!("inventory request expected");
        };
        scope
    }

    fn repeat_enter(ui: &mut Ui, store: &ProfileStore) -> Option<Action> {
        ui.handle_key(
            KeyEvent::new_with_kind(KeyCode::Enter, KeyModifiers::NONE, KeyEventKind::Repeat),
            store,
        )
    }

    #[test]
    fn ec2_search_refresh_and_shell_keep_the_selected_instance() {
        let (_directory, store) = fixture(CONFIG);
        let mut ui = Ui::new("alpha".into(), Language::English);
        let scope = open_ec2(&mut ui, &store);
        assert_eq!(scope.profile, "alpha");
        assert_eq!(scope.region, "ap-northeast-2");
        assert!(!ui.is_browsing());
        let api = ec2_instance(
            "i-0123456789abcdef0",
            "API\u{001b}\u{202e}",
            ec2::SsmStatus::Unmanaged,
        );
        let tools = ec2_instance("i-9123456789abcdef0", "배치", ec2::SsmStatus::Online);
        ui.apply_inventory(
            scope.clone(),
            Ok(ec2_inventory(vec![api.clone(), tools.clone()])),
        );
        let list = screenshot(&mut ui, &store, 110, 20);
        assert!(list.contains("API"));
        assert!(list.contains("Unmanaged"));
        assert!(!list.contains('\u{001b}') && !list.contains('\u{202e}'));
        key(&mut ui, &store, KeyCode::Down);
        assert!(
            matches!(key(&mut ui, &store, KeyCode::Char('r')), Some(Action::LoadInstances { scope: requested, remember: false }) if requested == scope)
        );
        assert!(key(&mut ui, &store, KeyCode::Enter).is_none());
        ui.apply_inventory(
            scope.clone(),
            Ok(ec2_inventory(vec![tools.clone(), api.clone()])),
        );
        assert!(repeat_enter(&mut ui, &store).is_none());
        assert!(key(&mut ui, &store, KeyCode::Enter).is_none());
        assert!(screenshot(&mut ui, &store, 36, 12).contains("Shell connection"));
        assert!(repeat_enter(&mut ui, &store).is_none());
        assert!(
            matches!(key(&mut ui, &store, KeyCode::Enter), Some(Action::RunShell(request))
            if request.target.id == tools.id && request.target.scope == scope && matches!(request.mode, connect::ShellMode::Ssm))
        );

        key(&mut ui, &store, KeyCode::Char('/'));
        type_text(&mut ui, &store, "배치");
        key(&mut ui, &store, KeyCode::Enter);
        let filtered = screenshot(&mut ui, &store, 110, 20);
        assert!(filtered.contains("1/2"));
        assert!(!filtered.contains("API"));
        key(&mut ui, &store, KeyCode::Char('/'));
        key(&mut ui, &store, KeyCode::Esc);
        key(&mut ui, &store, KeyCode::Char('/'));
        type_text(&mut ui, &store, "I-012345");
        key(&mut ui, &store, KeyCode::Enter);
        key(&mut ui, &store, KeyCode::Enter);
        assert!(key(&mut ui, &store, KeyCode::Enter).is_none());
        assert!(screenshot(&mut ui, &store, 40, 13).contains("SSH destination"));
        type_text(&mut ui, &store, "alice@bastion");
        assert!(
            matches!(key(&mut ui, &store, KeyCode::Enter), Some(Action::RunShell(request))
            if request.target.id == api.id && matches!(&request.mode, connect::ShellMode::Ssh { destination } if destination == "alice@bastion"))
        );
    }

    #[test]
    fn ec2_region_prompt_ignores_invalid_input_and_stale_results() {
        let (_directory, store) = fixture(CONFIG);
        let mut ui = Ui::new("browser".into(), Language::Korean);
        assert!(key(&mut ui, &store, KeyCode::Char('i')).is_none());
        assert!(screenshot(&mut ui, &store, 37, 12).contains("EC2 리전"));
        assert!(key(&mut ui, &store, KeyCode::Enter).is_none());
        assert!(screenshot(&mut ui, &store, 37, 12).contains("올바른 AWS 리전을"));
        type_text(&mut ui, &store, "eu-west-1");
        assert!(repeat_enter(&mut ui, &store).is_none());
        let Some(Action::LoadInstances {
            scope: first,
            remember: true,
        }) = key(&mut ui, &store, KeyCode::Enter)
        else {
            panic!("inventory request expected");
        };
        key(&mut ui, &store, KeyCode::Char('g'));
        ui.handle_key(
            KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
            &store,
        );
        type_text(&mut ui, &store, "eu-west-2");
        let Some(Action::LoadInstances {
            scope: second,
            remember: true,
        }) = key(&mut ui, &store, KeyCode::Enter)
        else {
            panic!("inventory request expected");
        };
        let stale = ec2_instance("i-0123456789abcdef0", "stale", ec2::SsmStatus::Online);
        ui.apply_inventory(first, Ok(ec2_inventory(vec![stale.clone()])));
        let view = screenshot(&mut ui, &store, 60, 16);
        assert!(view.contains("eu-west-2"));
        assert!(!view.contains("stale"));
        key(&mut ui, &store, KeyCode::Esc);
        ui.apply_inventory(second, Ok(ec2_inventory(vec![stale])));
        assert!(ui.inventory_scope().is_none());
        assert!(ui.is_browsing());
    }

    #[test]
    fn ec2_region_picker_prefills_profile_and_keeps_overrides_in_the_view() {
        let (_directory, store) = fixture(CONFIG);
        let mut ui = Ui::new("alpha".into(), Language::English);
        assert!(key(&mut ui, &store, KeyCode::Char('i')).is_none());
        let region_picker = screenshot(&mut ui, &store, 52, 13);
        assert!(region_picker.contains("EC2 region"));
        assert!(region_picker.contains("ap-northeast-2"));
        assert!(ui.inventory_scope().is_none());
        assert!(repeat_enter(&mut ui, &store).is_none());
        assert!(matches!(
            key(&mut ui, &store, KeyCode::Enter),
            Some(Action::LoadInstances { scope, remember: true }) if scope.profile == "alpha" && scope.region == "ap-northeast-2"
        ));

        key(&mut ui, &store, KeyCode::Char('g'));
        ui.handle_key(
            KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
            &store,
        );
        type_text(&mut ui, &store, "us-iso-west-1");
        assert!(matches!(
            key(&mut ui, &store, KeyCode::Enter),
            Some(Action::LoadInstances { scope, remember: true }) if scope.profile == "alpha" && scope.region == "us-iso-west-1"
        ));
        key(&mut ui, &store, KeyCode::Char('g'));
        assert!(screenshot(&mut ui, &store, 52, 13).contains("us-iso-west-1"));
        assert!(key(&mut ui, &store, KeyCode::Esc).is_none());
        assert_eq!(ui.inventory_scope().unwrap().region, "us-iso-west-1");

        key(&mut ui, &store, KeyCode::Esc);
        assert_eq!(open_ec2(&mut ui, &store).region, "ap-northeast-2");
    }

    #[test]
    fn ec2_configured_region_precedes_recent_region_and_recent_is_selectable() {
        let (_directory, store) = fixture(CONFIG);
        let recent = HashMap::from([
            ("alpha".into(), "eu-west-2".into()),
            ("browser".into(), "us-west-1".into()),
        ]);
        let mut ui = Ui::new("alpha".into(), Language::English);
        ui.restore_ec2_regions(recent.clone());
        assert!(key(&mut ui, &store, KeyCode::Char('i')).is_none());
        let collapsed = screenshot(&mut ui, &store, 90, 22);
        assert!(collapsed.contains("ap-northeast-2"));
        assert!(!collapsed.contains("eu-west-2"));
        assert!(key(&mut ui, &store, KeyCode::Down).is_none());
        assert!(screenshot(&mut ui, &store, 90, 22).contains("eu-west-2 · Last selected"));
        assert!(key(&mut ui, &store, KeyCode::Esc).is_none());
        assert!(matches!(
            key(&mut ui, &store, KeyCode::Enter),
            Some(Action::LoadInstances { scope, remember: true }) if scope.region == "ap-northeast-2"
        ));

        let mut reopened = Ui::new("alpha".into(), Language::English);
        reopened.restore_ec2_regions(recent.clone());
        key(&mut reopened, &store, KeyCode::Char('i'));
        key(&mut reopened, &store, KeyCode::Down);
        assert!(key(&mut reopened, &store, KeyCode::Tab).is_none());
        assert!(reopened.inventory_scope().is_none());
        assert!(matches!(
            key(&mut reopened, &store, KeyCode::Enter),
            Some(Action::LoadInstances { scope, remember: true }) if scope.region == "eu-west-2"
        ));

        let mut configured_without_region = Ui::new("browser".into(), Language::English);
        configured_without_region.restore_ec2_regions(recent);
        assert_eq!(
            open_ec2(&mut configured_without_region, &store).region,
            "us-west-1"
        );
    }

    #[test]
    fn ec2_region_picker_filters_and_completes_by_keyboard() {
        let (_directory, store) = fixture(CONFIG);
        let mut ui = Ui::new("browser".into(), Language::English);
        key(&mut ui, &store, KeyCode::Char('i'));
        assert!(key(&mut ui, &store, KeyCode::Tab).is_none());
        assert!(key(&mut ui, &store, KeyCode::Enter).is_none());
        type_text(&mut ui, &store, "EU-WEST-");
        let matches = screenshot(&mut ui, &store, 56, 16);
        assert!(matches.contains("eu-west-1") && matches.contains("eu-west-2"));
        assert!(!matches.contains("us-east-1"));
        assert!(!matches.contains("Enter a valid AWS region."));
        assert!(key(&mut ui, &store, KeyCode::Enter).is_none());
        key(&mut ui, &store, KeyCode::Down);
        key(&mut ui, &store, KeyCode::Down);
        assert!(screenshot(&mut ui, &store, 56, 16).contains("› eu-west-2"));
        assert!(key(&mut ui, &store, KeyCode::Tab).is_none());
        let completed = screenshot(&mut ui, &store, 56, 16);
        assert!(completed.contains("eu-west-2"));
        assert!(!completed.contains("eu-west-1"));
        assert!(matches!(
            key(&mut ui, &store, KeyCode::Enter),
            Some(Action::LoadInstances { scope, remember: true }) if scope.profile == "browser" && scope.region == "eu-west-2"
        ));

        key(&mut ui, &store, KeyCode::Char('g'));
        ui.handle_key(
            KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
            &store,
        );
        type_text(&mut ui, &store, "ap-northeast-");
        key(&mut ui, &store, KeyCode::Down);
        assert!(matches!(
            key(&mut ui, &store, KeyCode::Enter),
            Some(Action::LoadInstances { scope, remember: true }) if scope.region == "ap-northeast-1"
        ));
    }

    #[test]
    fn remote_forward_requires_ports_a_host_and_a_route_review() {
        let (_directory, store) = fixture(CONFIG);
        let mut ui = Ui::new("alpha".into(), Language::English);
        let scope = open_ec2(&mut ui, &store);
        let target = ec2_instance("i-0123456789abcdef0", "dev-api-01", ec2::SsmStatus::Unknown);
        ui.apply_inventory(scope, Ok(ec2_inventory(vec![target])));
        key(&mut ui, &store, KeyCode::Char('f'));
        key(&mut ui, &store, KeyCode::Right);
        key(&mut ui, &store, KeyCode::Tab);
        type_text(&mut ui, &store, "65536");
        assert!(key(&mut ui, &store, KeyCode::Enter).is_none());
        let error = screenshot(&mut ui, &store, 32, 12);
        assert!(error.contains("Enter a port number"));
        assert!(error.contains("65535."));
        ui.handle_key(
            KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
            &store,
        );
        type_text(&mut ui, &store, "15432");
        key(&mut ui, &store, KeyCode::Tab);
        type_text(&mut ui, &store, "db.internal.example:5432");
        key(&mut ui, &store, KeyCode::Tab);
        type_text(&mut ui, &store, "5432");
        assert!(key(&mut ui, &store, KeyCode::Enter).is_none());
        assert!(screenshot(&mut ui, &store, 32, 12).contains("hostname or IP address"));
        ui.handle_key(
            KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
            &store,
        );
        type_text(&mut ui, &store, "db.internal.example");
        assert!(key(&mut ui, &store, KeyCode::Enter).is_none());
        let route = screenshot(&mut ui, &store, 35, 14);
        assert!(route.contains("Review tunnel route"));
        assert!(route.contains("localhost:15432"));
        assert!(route.contains("dev-api-01"));
        assert!(route.contains("db.internal.example:5432"));
        assert!(repeat_enter(&mut ui, &store).is_none());
        assert!(
            matches!(key(&mut ui, &store, KeyCode::Enter), Some(Action::StartTunnel(request))
            if request.local_port == 15432 && request.remote_port == 5432
                && matches!(&request.mode, connect::TunnelMode::SsmRemote { host } if host == "db.internal.example"))
        );
        assert!(screenshot(&mut ui, &store, 70, 16).contains("EC2"));
    }

    #[test]
    fn tunnel_manager_targets_selection_across_profiles_and_quit_cancels_by_default() {
        let (_directory, store) = fixture(CONFIG);
        let mut ui = Ui::new("alpha".into(), Language::English);
        let tunnel = |id, port, profile: &str, state| connect::TunnelView {
            id,
            state,
            request: connect::TunnelRequest {
                target: ec2::Target {
                    scope: ec2::Scope {
                        profile: profile.to_owned(),
                        region: "ap-northeast-2".to_owned(),
                    },
                    account: "123456789012".to_owned(),
                    id: "i-0123456789abcdef0".to_owned(),
                    name: "bastion".to_owned(),
                },
                local_port: port,
                remote_port: 80,
                mode: connect::TunnelMode::SsmInstance,
            },
        };
        let first = tunnel(11, 18080, "alpha", connect::TunnelState::Open);
        let second = tunnel(12, 18081, "browser", connect::TunnelState::Connecting);
        ui.set_tunnels(&[first.clone(), second.clone()]);
        key(&mut ui, &store, KeyCode::Char('t'));
        assert!(!ui.is_browsing());
        let listing = screenshot(&mut ui, &store, 100, 20);
        assert!(listing.contains("Tunnels (2)"));
        assert!(listing.contains("localhost:18080"));
        assert!(listing.contains("localhost:18081"));
        key(&mut ui, &store, KeyCode::Down);
        ui.set_tunnels(&[second, first]);
        assert!(key(&mut ui, &store, KeyCode::Enter).is_none());
        assert!(screenshot(&mut ui, &store, 44, 12).contains("browser"));
        key(&mut ui, &store, KeyCode::Esc);
        assert!(matches!(
            key(&mut ui, &store, KeyCode::Char('x')),
            Some(Action::StopTunnel(12))
        ));
        key(&mut ui, &store, KeyCode::Esc);
        assert!(ui.is_browsing());
        assert!(key(&mut ui, &store, KeyCode::Char('q')).is_none());
        assert!(screenshot(&mut ui, &store, 32, 13).contains("2 active tunnels"));
        assert!(repeat_enter(&mut ui, &store).is_none());
        assert!(!ui.is_browsing());
        assert!(key(&mut ui, &store, KeyCode::Enter).is_none());
        assert!(ui.is_browsing());
        assert!(
            ui.handle_key(
                KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
                &store
            )
            .is_none()
        );
        key(&mut ui, &store, KeyCode::Right);
        assert!(matches!(
            key(&mut ui, &store, KeyCode::Enter),
            Some(Action::Quit)
        ));
    }

    #[test]
    fn english_shortcuts_are_paused_only_while_a_text_field_is_focused() {
        let (_directory, store) = fixture(CONFIG);
        let mut ui = Ui::new("alpha".into(), Language::English);
        assert!(!ui.text_focused());
        key(&mut ui, &store, KeyCode::Char('/'));
        assert!(ui.text_focused());
        key(&mut ui, &store, KeyCode::Esc);
        assert!(
            ui.text_focused(),
            "closing suggestions keeps the search field focused"
        );
        key(&mut ui, &store, KeyCode::Esc);
        assert!(!ui.text_focused());

        key(&mut ui, &store, KeyCode::Char('a'));
        assert!(ui.text_focused());
        key(&mut ui, &store, KeyCode::Tab);
        assert!(!ui.text_focused(), "authentication is a choice field");
        key(&mut ui, &store, KeyCode::Tab);
        assert!(ui.text_focused());
        key(&mut ui, &store, KeyCode::Esc);
        assert!(!ui.text_focused());

        key(&mut ui, &store, KeyCode::Char('i'));
        assert!(ui.text_focused());
        let Some(Action::LoadInstances { scope, .. }) = key(&mut ui, &store, KeyCode::Enter) else {
            panic!("inventory request expected");
        };
        ui.apply_inventory(
            scope,
            Ok(ec2_inventory(vec![ec2_instance(
                "i-0123456789abcdef0",
                "test-server",
                ec2::SsmStatus::Online,
            )])),
        );
        assert!(!ui.text_focused());
        key(&mut ui, &store, KeyCode::Char('/'));
        assert!(ui.text_focused());
        key(&mut ui, &store, KeyCode::Esc);
        assert!(!ui.text_focused());

        key(&mut ui, &store, KeyCode::Char('f'));
        assert!(!ui.text_focused(), "forwarding method is a choice field");
        key(&mut ui, &store, KeyCode::Tab);
        assert!(ui.text_focused(), "local port is a text field");
        key(&mut ui, &store, KeyCode::Esc);
        assert!(!ui.text_focused());
        key(&mut ui, &store, KeyCode::Char('t'));
        assert!(!ui.text_focused());
    }

    #[test]
    fn tunnel_history_reopens_only_after_route_confirmation() {
        let (_directory, store) = fixture(CONFIG);
        let mut ui = Ui::new("browser".into(), Language::English);
        let request = connect::TunnelRequest {
            target: ec2::Target {
                scope: ec2::Scope {
                    profile: "alpha".into(),
                    region: "ap-northeast-2".into(),
                },
                account: "123456789012".into(),
                id: "i-0123456789abcdef0".into(),
                name: "test-db".into(),
            },
            local_port: 15432,
            remote_port: 5432,
            mode: connect::TunnelMode::SsmRemote {
                host: "db.internal.example".into(),
            },
        };
        ui.set_tunnels(&[connect::TunnelView {
            id: 1,
            request: request.clone(),
            state: connect::TunnelState::History,
        }]);
        key(&mut ui, &store, KeyCode::Char('t'));
        let list = screenshot(&mut ui, &store, 100, 20);
        assert!(list.contains("Tunnels (0)") && list.contains("History"));
        assert!(key(&mut ui, &store, KeyCode::Char('x')).is_none());
        assert!(key(&mut ui, &store, KeyCode::Char('r')).is_none());
        let review = screenshot(&mut ui, &store, 100, 20);
        assert!(review.contains("Review tunnel route"));
        assert!(review.contains("alpha") && review.contains("db.internal.example:5432"));
        assert!(repeat_enter(&mut ui, &store).is_none());
        assert!(key(&mut ui, &store, KeyCode::Esc).is_none());
        assert!(screenshot(&mut ui, &store, 100, 20).contains("History"));
        assert!(key(&mut ui, &store, KeyCode::Char('r')).is_none());
        assert!(matches!(
            key(&mut ui, &store, KeyCode::Enter),
            Some(Action::StartTunnel(reopened)) if reopened.same_route(&request)
        ));
        assert!(screenshot(&mut ui, &store, 100, 20).contains("Tunnels (0)"));
    }

    #[test]
    fn refreshing_cached_results_and_final_results_have_consistent_colors() {
        let (_directory, store) = fixture(CONFIG);
        let mut ui = Ui::new("alpha".into(), Language::Korean);
        let mut terminal = Terminal::new(TestBackend::new(120, 24)).unwrap();
        ui.record_check(
            "alpha",
            CheckResult::new(CheckState::Verified {
                account: "123456789012".into(),
                arn: "arn:aws:iam::123456789012:user/fixture".into(),
            }),
        );
        terminal
            .draw(|frame| ui.draw(frame, &store, &HashSet::from(["alpha"])))
            .unwrap();
        let cells = &terminal.backend().buffer().content;
        assert_eq!(
            cells
                .iter()
                .filter(|cell| cell.symbol() == "갱" && cell.fg == IN_PROGRESS)
                .count(),
            2,
            "both the list and details must show refreshing over a cached success"
        );
        assert!(!terminal.backend().to_string().contains("확인됨"));
        terminal
            .draw(|frame| ui.draw(frame, &store, &HashSet::new()))
            .unwrap();
        let cells = &terminal.backend().buffer().content;
        assert_eq!(
            cells
                .iter()
                .filter(|cell| cell.symbol() == "확" && cell.fg == SUCCESS)
                .count(),
            2
        );

        for (state, symbol, color) in [
            (CheckState::Reauth, "재", WARNING),
            (CheckState::Error, "오", ERROR),
        ] {
            ui.record_check("alpha", CheckResult::new(state));
            terminal
                .draw(|frame| ui.draw(frame, &store, &HashSet::new()))
                .unwrap();
            let cells = &terminal.backend().buffer().content;
            assert_eq!(
                cells
                    .iter()
                    .filter(|cell| cell.symbol() == symbol && cell.fg == color)
                    .count(),
                2
            );
        }
    }

    #[test]
    fn an_expired_cached_result_is_not_presented_as_a_confirmed_success() {
        let (_directory, store) = fixture(CONFIG);
        let mut ui = Ui::new("alpha".into(), Language::Korean);
        ui.record_check(
            "alpha",
            CheckResult {
                state: CheckState::Verified {
                    account: "123456789012".into(),
                    arn: "arn:aws:iam::123456789012:user/fixture".into(),
                },
                checked_at: SystemTime::UNIX_EPOCH,
            },
        );
        let screen = screenshot(&mut ui, &store, 120, 24);
        assert_eq!(screen.matches("만료됨").count(), 2);
        assert!(!screen.contains("확인됨"));
    }

    #[test]
    fn account_ids_are_visible_in_the_list_and_searchable_from_sts_or_config() {
        let (_directory, store) = fixture(CONFIG);
        let alpha = store
            .profiles
            .iter()
            .find(|profile| profile.name == "alpha")
            .unwrap();
        let mut ui = Ui::new("alpha".into(), Language::Korean);
        assert_eq!(ui.account_id(alpha), Some("123456789012"));
        ui.record_check(
            "alpha",
            CheckResult::new(CheckState::Verified {
                account: "999888777666".into(),
                arn: "arn:aws:iam::999888777666:user/fixture".into(),
            }),
        );
        assert_eq!(ui.account_id(alpha), Some("999888777666"));
        for width in [120, 80, 36] {
            let mut terminal = Terminal::new(TestBackend::new(width, 24)).unwrap();
            terminal
                .draw(|frame| ui.draw(frame, &store, &HashSet::new()))
                .unwrap();
            let row: String = terminal.backend().buffer().content
                [usize::from(width) * 3..usize::from(width) * 4]
                .iter()
                .map(|cell| cell.symbol())
                .collect();
            assert!(
                row.contains("999888777666"),
                "account must appear in the list at width {width}"
            );
            assert!(terminal.backend().to_string().contains("확인됨"));
        }
        for query in ["999888", "123456"] {
            ui.filter.value = query.into();
            let matches = ui.filtered(&store);
            assert_eq!(matches.len(), 1);
            assert_eq!(matches[0].name, "alpha");
        }
        ui.record_check("alpha", CheckResult::new(CheckState::Reauth));
        assert_eq!(ui.account_id(alpha), Some("123456789012"));
    }

    #[test]
    fn profile_search_dropdown_completes_names_and_account_ids() {
        let (_directory, store) = fixture(
            "[profile \"team dév\"]\naws_account_id = 123456789012\n[profile \"team ops\"]\naws_account_id = 210987654321\n",
        );
        let mut ui = Ui::new("team ops".into(), Language::English);
        ui.record_check(
            "team ops",
            CheckResult::new(CheckState::Verified {
                account: "999888777666".into(),
                arn: "arn:aws:iam::999888777666:user/fixture".into(),
            }),
        );

        key(&mut ui, &store, KeyCode::Char('/'));
        type_text(&mut ui, &store, "TEAM");
        key(&mut ui, &store, KeyCode::Down);
        let screen = screenshot(&mut ui, &store, 68, 15);
        assert!(screen.contains("› team dév · 123456789012"), "{screen}");
        let screen = screenshot(&mut ui, &store, 37, 10);
        assert!(screen.contains("› team dév"), "{screen}");
        assert!(key(&mut ui, &store, KeyCode::Enter).is_none());
        assert!(ui.is_browsing());
        assert_eq!(ui.filter.value, "team dév");
        assert_eq!(ui.selected_profile(), Some("team dév"));

        key(&mut ui, &store, KeyCode::Char('/'));
        ui.handle_key(
            KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
            &store,
        );
        type_text(&mut ui, &store, "9988");
        key(&mut ui, &store, KeyCode::Esc);
        assert!(!ui.is_browsing());
        assert!(!ui.search_dropdown.is_open());
        assert_eq!(ui.filter.value, "9988");
        key(&mut ui, &store, KeyCode::Down);
        key(&mut ui, &store, KeyCode::Down);
        let screen = screenshot(&mut ui, &store, 68, 15);
        assert!(screen.contains("› 999888777666"), "{screen}");
        assert!(key(&mut ui, &store, KeyCode::Tab).is_none());
        assert!(ui.is_browsing());
        assert_eq!(ui.filter.value, "999888777666");
        assert_eq!(ui.selected_profile(), Some("team ops"));
    }

    #[test]
    fn unknown_accounts_use_a_placeholder_and_narrow_views_keep_the_details() {
        let (_directory, store) = fixture("[profile unknown]\nregion=ap-northeast-2\n");
        let mut ui = Ui::new("unknown".into(), Language::Korean);
        assert_eq!(ui.account_id(&store.profiles[0]), None);
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal
            .draw(|frame| ui.draw(frame, &store, &HashSet::new()))
            .unwrap();
        let row: String = terminal.backend().buffer().content[240..320]
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(row.contains('—'));
        ui.record_check(
            "unknown",
            CheckResult::new(CheckState::Verified {
                account: "111122223333".into(),
                arn: "arn:aws:iam::111122223333:user/fixture".into(),
            }),
        );
        let screen = screenshot(&mut ui, &store, 30, 24);
        assert!(screen.contains("111122223333"));
        assert!(screen.contains("확인됨"));
    }

    #[test]
    fn header_notice_expires_after_five_seconds_and_a_key_dismisses_it() {
        let (_directory, store) = fixture(CONFIG);
        let mut ui = Ui::new("keys".to_owned(), Language::Korean);
        let message = "AWS 자격 증명을 갱신하거나 다시 인증해 주세요.";
        let before = Instant::now();
        ui.report(message);
        let deadline = ui.notice.as_ref().unwrap().expires_at;
        assert!(deadline >= before + Duration::from_secs(5));
        assert!(!ui.expire_notice(deadline - Duration::from_nanos(1)));
        let screen = screenshot(&mut ui, &store, 100, 22);
        let mut rows = screen.lines();
        let header = rows.next().unwrap().split(" Hidden by").next().unwrap();
        assert!(
            header.trim_end_matches([' ', '"']).ends_with(message),
            "{header}"
        );
        assert!(!header.contains("현재 셸"));
        assert!(!rows.any(|row| row.contains(message)));
        assert!(ui.expire_notice(deadline));
        assert!(
            screenshot(&mut ui, &store, 100, 22)
                .lines()
                .next()
                .unwrap()
                .contains("현재 셸")
        );

        ui.report(message);
        ui.handle_key(
            KeyEvent::new_with_kind(
                KeyCode::Char('r'),
                KeyModifiers::NONE,
                KeyEventKind::Release,
            ),
            &store,
        );
        assert!(ui.notice.is_some());
        assert!(
            matches!(key(&mut ui, &store, KeyCode::Char('r')), Some(Action::Check(name)) if name == "keys")
        );
        assert!(ui.notice.is_none());
    }

    #[test]
    fn profile_scrollbar_tracks_the_viewport_and_hides_when_filter_results_fit() {
        let config = (0..40)
            .map(|index| format!("[profile profile-{index:02}]\n"))
            .collect::<String>();
        let (_directory, store) = fixture(&config);
        let mut ui = Ui::new("profile-00".to_owned(), Language::Korean);
        let mut terminal = Terminal::new(TestBackend::new(100, 13)).unwrap();
        let mut draw_left = |ui: &mut Ui| {
            terminal
                .draw(|frame| ui.draw(frame, &store, &HashSet::new()))
                .unwrap();
            let buffer = terminal.backend().buffer();
            let footer_start = (2..13).find(|&y| buffer[(0, y)].bg == BAR).unwrap();
            let symbols = (0..13)
                .map(|y| buffer[(0, y)].symbol().to_owned())
                .collect::<Vec<_>>();
            (symbols, footer_start)
        };

        let (top, _) = draw_left(&mut ui);
        assert_eq!(top.iter().position(|symbol| symbol == "│"), Some(3));
        assert!(top.iter().any(|symbol| symbol == "┊"));

        key(&mut ui, &store, KeyCode::End);
        let (bottom, footer_start) = draw_left(&mut ui);
        assert_eq!(
            bottom.iter().rposition(|symbol| symbol == "│"),
            Some(footer_start as usize - 1)
        );
        assert!(bottom.iter().position(|symbol| symbol == "│").unwrap() > 3);

        key(&mut ui, &store, KeyCode::Char('/'));
        type_text(&mut ui, &store, "profile-39");
        let (filtered, _) = draw_left(&mut ui);
        assert!(
            !filtered
                .iter()
                .any(|symbol| matches!(symbol.as_str(), "│" | "┊"))
        );
    }

    #[test]
    fn dispatches_by_selected_profile_and_preserves_search_during_authentication() {
        let (_directory, store) = fixture(CONFIG);
        let mut ui = Ui::new("alpha".to_owned(), Language::Korean);
        assert!(
            matches!(key(&mut ui, &store, KeyCode::Enter), Some(Action::Login(name)) if name == "alpha")
        );
        assert!(
            matches!(key(&mut ui, &store, KeyCode::Char('o')), Some(Action::OpenPortal(name)) if name == "alpha")
        );
        assert!(key(&mut ui, &store, KeyCode::Down).is_none());
        assert!(
            matches!(key(&mut ui, &store, KeyCode::Enter), Some(Action::Login(name)) if name == "browser")
        );
        assert!(key(&mut ui, &store, KeyCode::Char('o')).is_none());
        assert!(
            matches!(key(&mut ui, &store, KeyCode::Char('c')), Some(Action::OpenConsole(name)) if name == "browser")
        );

        key(&mut ui, &store, KeyCode::Char('/'));
        type_text(&mut ui, &store, "7654321");
        assert!(key(&mut ui, &store, KeyCode::Enter).is_none());
        assert!(
            matches!(key(&mut ui, &store, KeyCode::Enter), Some(Action::Login(name)) if name == "legacy")
        );
        ui.record_check("legacy", CheckResult::new(CheckState::Reauth));
        ui.report("인증을 다시 시작하세요.");
        let screen = screenshot(&mut ui, &store, 90, 24);
        for text in [
            "인증을 다시 시작하세요.",
            "legacy",
            "7654321",
            "1/7",
            "재인증",
        ] {
            assert!(screen.contains(text), "missing {text} from {screen}");
        }
        assert!(
            matches!(key(&mut ui, &store, KeyCode::Char('r')), Some(Action::Check(name)) if name == "legacy")
        );
        key(&mut ui, &store, KeyCode::Esc);
        key(&mut ui, &store, KeyCode::Up);
        assert!(
            matches!(key(&mut ui, &store, KeyCode::Enter), Some(Action::Check(name)) if name == "keys")
        );
    }

    #[test]
    fn editor_uses_existing_sessions_and_keeps_fields_after_a_save_error() {
        let (_directory, store) = fixture(CONFIG);
        let mut ui = Ui::new("alpha".to_owned(), Language::Korean);
        key(&mut ui, &store, KeyCode::Char('a'));
        type_text(&mut ui, &store, "new-profile");
        for _ in 0..4 {
            key(&mut ui, &store, KeyCode::Tab);
        }
        type_text(&mut ui, &store, "111122223333");
        key(&mut ui, &store, KeyCode::Tab);
        type_text(&mut ui, &store, "ReadOnly");
        assert!(matches!(
            key(&mut ui, &store, KeyCode::Enter),
            Some(Action::Save {
                original_name: None,
                input: ProfileInput {
                    name,
                    region: None,
                    auth: EditAuth::Sso { account_id, role_name, session: SessionChoice::Existing(session) },
                },
            }) if name == "new-profile" && account_id == "111122223333" && role_name == "ReadOnly" && session == "team"
        ));
        ui.report("저장에 실패했습니다.");
        let screen = screenshot(&mut ui, &store, 42, 16);
        for text in [
            "프로필 추가",
            "new-profile",
            "ReadOnly",
            "저장에 실패했습니다.",
        ] {
            assert!(screen.contains(text), "missing {text} from {screen}");
        }
        assert!(matches!(
            key(&mut ui, &store, KeyCode::Enter),
            Some(Action::Save { input: ProfileInput { name, .. }, .. }) if name == "new-profile"
        ));
        assert!(matches!(
            ui.handle_key(
                KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
                &store
            ),
            Some(Action::Quit)
        ));
    }

    #[test]
    fn editor_dropdown_selects_auth_region_account_and_compatible_permission_set() {
        let config = format!(
            "{CONFIG}\
[sso-session backup]\n\
sso_start_url = https://backup.awsapps.com/start\n\
sso_region = us-west-2\n\
[profile other-portal]\n\
sso_session = backup\n\
sso_account_id = 123456789012\n\
sso_role_name = External\n\
[profile other-account]\n\
sso_session = team\n\
sso_account_id = 123456789013\n\
sso_role_name = Auditor\n"
        );
        let (_directory, store) = fixture(&config);
        let mut ui = Ui::new("alpha".into(), Language::English);
        key(&mut ui, &store, KeyCode::Char('a'));
        type_text(&mut ui, &store, "added");
        key(&mut ui, &store, KeyCode::Tab);
        key(&mut ui, &store, KeyCode::Down);
        assert!(screenshot(&mut ui, &store, 58, 16).contains("› Console"));
        assert!(key(&mut ui, &store, KeyCode::Enter).is_none());
        assert!(!screenshot(&mut ui, &store, 58, 16).contains("SSO session"));
        key(&mut ui, &store, KeyCode::Left);

        key(&mut ui, &store, KeyCode::Tab);
        type_text(&mut ui, &store, "EU-WEST-");
        assert!(screenshot(&mut ui, &store, 58, 16).contains("eu-west-2"));
        key(&mut ui, &store, KeyCode::Tab);
        key(&mut ui, &store, KeyCode::BackTab);
        key(&mut ui, &store, KeyCode::Down);
        key(&mut ui, &store, KeyCode::Down);
        key(&mut ui, &store, KeyCode::Tab);
        key(&mut ui, &store, KeyCode::Tab);

        key(&mut ui, &store, KeyCode::Down);
        assert!(screenshot(&mut ui, &store, 58, 16).contains("› team"));
        assert!(key(&mut ui, &store, KeyCode::Enter).is_none());
        key(&mut ui, &store, KeyCode::Tab);
        type_text(&mut ui, &store, "12345678901");
        key(&mut ui, &store, KeyCode::Down);
        assert!(key(&mut ui, &store, KeyCode::Enter).is_none());
        key(&mut ui, &store, KeyCode::Tab);
        key(&mut ui, &store, KeyCode::Down);
        let screen = screenshot(&mut ui, &store, 58, 16);
        assert!(screen.contains("› Developer"), "{screen}");
        assert!(!screen.contains("Auditor") && !screen.contains("External"));
        key(&mut ui, &store, KeyCode::Esc);
        assert!(!ui.is_browsing());
        assert!(!screenshot(&mut ui, &store, 58, 16).contains("Developer"));
        key(&mut ui, &store, KeyCode::Down);
        assert!(key(&mut ui, &store, KeyCode::Enter).is_none());
        assert!(matches!(
            key(&mut ui, &store, KeyCode::Enter),
            Some(Action::Save {
                original_name: None,
                input: ProfileInput {
                    name,
                    region: Some(region),
                    auth: EditAuth::Sso { account_id, role_name, session: SessionChoice::Existing(session) },
                },
            }) if name == "added" && region == "eu-west-2" && account_id == "123456789012" && role_name == "Developer" && session == "team"
        ));
    }

    #[test]
    fn new_sso_session_completes_regions_and_saved_start_urls() {
        let (_directory, store) = fixture(CONFIG);
        let mut ui = Ui::new("alpha".into(), Language::English);
        key(&mut ui, &store, KeyCode::Char('a'));
        type_text(&mut ui, &store, "added");
        for _ in 0..3 {
            key(&mut ui, &store, KeyCode::Tab);
        }
        key(&mut ui, &store, KeyCode::Down);
        assert!(key(&mut ui, &store, KeyCode::Enter).is_none());
        key(&mut ui, &store, KeyCode::Tab);
        type_text(&mut ui, &store, "210");
        key(&mut ui, &store, KeyCode::Down);
        key(&mut ui, &store, KeyCode::Tab);
        key(&mut ui, &store, KeyCode::Tab);
        key(&mut ui, &store, KeyCode::Down);
        assert!(key(&mut ui, &store, KeyCode::Enter).is_none());
        key(&mut ui, &store, KeyCode::Tab);
        type_text(&mut ui, &store, "unique-session");
        key(&mut ui, &store, KeyCode::Tab);
        type_text(&mut ui, &store, "US-WEST-");
        key(&mut ui, &store, KeyCode::Down);
        key(&mut ui, &store, KeyCode::Down);
        assert!(key(&mut ui, &store, KeyCode::Enter).is_none());
        key(&mut ui, &store, KeyCode::Tab);
        type_text(&mut ui, &store, "https://leg");
        let screen = screenshot(&mut ui, &store, 68, 13);
        assert!(
            screen.contains("https://legacy.awsapps.com/start"),
            "{screen}"
        );
        key(&mut ui, &store, KeyCode::Down);
        assert!(key(&mut ui, &store, KeyCode::Enter).is_none());
        assert!(matches!(
            key(&mut ui, &store, KeyCode::Enter),
            Some(Action::Save {
                input: ProfileInput {
                    auth: EditAuth::Sso { account_id, role_name, session: SessionChoice::New { name, start_url, region } },
                    ..
                },
                ..
            }) if name == "unique-session" && region == "us-west-2" && start_url == "https://legacy.awsapps.com/start" && account_id == "210987654321" && role_name == "ReadOnly"
        ));
    }

    #[test]
    fn editor_supports_new_session_and_preserves_legacy_field_values() {
        let (_directory, store) = fixture(CONFIG);
        let mut ui = Ui::new("legacy".to_owned(), Language::Korean);
        key(&mut ui, &store, KeyCode::Char('e'));
        assert!(matches!(
            key(&mut ui, &store, KeyCode::Enter),
            Some(Action::Save {
                original_name: Some(original),
                input: ProfileInput {
                    auth: EditAuth::Sso { session: SessionChoice::Legacy { start_url, region }, .. },
                    ..
                }
            }) if original == "legacy" && start_url == "https://legacy.awsapps.com/start" && region == "us-west-2"
        ));
        key(&mut ui, &store, KeyCode::Esc);
        key(&mut ui, &store, KeyCode::Char('a'));
        type_text(&mut ui, &store, "new-profile");
        for _ in 0..3 {
            key(&mut ui, &store, KeyCode::Tab);
        }
        key(&mut ui, &store, KeyCode::Right);
        for _ in 0..3 {
            key(&mut ui, &store, KeyCode::Tab);
        }
        type_text(&mut ui, &store, "new-session");
        key(&mut ui, &store, KeyCode::Tab);
        type_text(&mut ui, &store, "eu-west-1");
        key(&mut ui, &store, KeyCode::Tab);
        type_text(&mut ui, &store, "https://new.awsapps.com/start");
        assert!(matches!(
            key(&mut ui, &store, KeyCode::Enter),
            Some(Action::Save {
                input: ProfileInput {
                    auth: EditAuth::Sso { session: SessionChoice::New { name, start_url, region }, .. },
                    ..
                },
                ..
            }) if name == "new-session" && region == "eu-west-1" && start_url == "https://new.awsapps.com/start"
        ));
    }

    #[test]
    fn two_stage_delete_requires_confirmation_and_clears_checks_and_profile() {
        let (_directory, mut store) = fixture(CONFIG);
        let credentials = fs::read(&store.paths.credentials).unwrap();
        let mut ui = Ui::new("keys".to_owned(), Language::Korean);
        ui.record_check(
            "keys",
            CheckResult::new(CheckState::Verified {
                account: "123456789012".to_owned(),
                arn: "arn:aws:iam::123456789012:user/example".to_owned(),
            }),
        );
        assert!(
            screenshot(&mut ui, &store, 100, 22).contains("arn:aws:iam::123456789012:user/example")
        );
        key(&mut ui, &store, KeyCode::Char('d'));
        let screen = screenshot(&mut ui, &store, 42, 14);
        for text in [
            "[profile keys]",
            "이 프로필을 사용 중",
            "자격 증명",
            "보존됩니다",
            "Tab 전환",
        ] {
            assert!(screen.contains(text), "missing {text} from {screen}");
        }
        let screen = screenshot(&mut ui, &store, 100, 20);
        assert!(
            screen.contains("삭제 후 d로 키를 삭제할 수 있습니다."),
            "{screen}"
        );
        assert!(key(&mut ui, &store, KeyCode::Enter).is_none());
        assert!(matches!(ui.mode, Mode::Browse));
        key(&mut ui, &store, KeyCode::Char('d'));
        key(&mut ui, &store, KeyCode::Tab);
        let Some(Action::Remove(name)) = key(&mut ui, &store, KeyCode::Enter) else {
            panic!("delete action expected");
        };
        store.remove(&name).unwrap();
        store = ProfileStore::load(store.paths.clone()).unwrap();
        ui.finish_edit(None);
        assert_eq!(fs::read(&store.paths.credentials).unwrap(), credentials);
        let screen = screenshot(&mut ui, &store, 100, 18);
        assert!(screen.contains("키만 보존"), "{screen}");
        assert!(screen.contains("키 삭제"), "{screen}");
        assert!(!screen.contains("arn:aws:iam"), "{screen}");
        assert!(
            matches!(key(&mut ui, &store, KeyCode::Enter), Some(Action::Check(name)) if name == "keys")
        );
        assert!(key(&mut ui, &store, KeyCode::Char('d')).is_none());
        assert!(matches!(ui.mode, Mode::Remove { confirm: false, .. }));
        let screen = screenshot(&mut ui, &store, 100, 20);
        for text in ["로컬 키 삭제", "[keys]", "백업 없이 삭제", "credentials"] {
            assert!(screen.contains(text), "missing {text} from {screen}");
        }
        assert!(!screen.contains("[profile keys]"), "{screen}");
        assert!(
            screen.contains(&store.paths.credentials.display().to_string()),
            "{screen}"
        );
        assert!(key(&mut ui, &store, KeyCode::Enter).is_none());
        assert!(matches!(ui.mode, Mode::Browse));
        assert_eq!(fs::read(&store.paths.credentials).unwrap(), credentials);
        ui.record_check("keys", CheckResult::new(CheckState::Reauth));
        key(&mut ui, &store, KeyCode::Char('d'));
        key(&mut ui, &store, KeyCode::Tab);
        let Some(Action::Remove(name)) = key(&mut ui, &store, KeyCode::Enter) else {
            panic!("credentials delete action expected");
        };
        store.remove(&name).unwrap();
        store = ProfileStore::load(store.paths.clone()).unwrap();
        ui.finish_edit(None);
        let _ = screenshot(&mut ui, &store, 100, 18);
        assert!(!store.profiles.iter().any(|profile| profile.name == "keys"));
        assert!(!ui.checks.contains_key("keys"));
        assert_ne!(ui.selected_profile(), Some("keys"));
        assert!(
            fs::read_to_string(&store.paths.credentials)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn credentials_only_deletion_discloses_and_respects_dependencies() {
        let (_directory, store) = fixture("[profile dependent]\nsource_profile = keys\n");
        let credentials = fs::read(&store.paths.credentials).unwrap();
        let mut ui = Ui::new("keys".to_owned(), Language::Korean);
        key(&mut ui, &store, KeyCode::Char('d'));
        assert!(matches!(ui.mode, Mode::Remove { confirm: false, .. }));
        let screen = screenshot(&mut ui, &store, 100, 20);
        for text in ["로컬 키 삭제", "[keys]", "dependent", "종속 프로필이 있어"] {
            assert!(screen.contains(text), "missing {text} from {screen}");
        }
        key(&mut ui, &store, KeyCode::Tab);
        assert!(matches!(ui.mode, Mode::Remove { confirm: false, .. }));
        assert!(key(&mut ui, &store, KeyCode::Enter).is_none());
        assert!(matches!(ui.mode, Mode::Browse));
        assert_eq!(fs::read(&store.paths.credentials).unwrap(), credentials);
    }

    #[test]
    fn deletion_discloses_and_respects_dependencies_and_inline_keys() {
        let (_directory, store) = fixture(CONFIG);
        for (profile, reason) in [
            ("protected", "dependent"),
            ("inline", "설정 안에 자격 증명이"),
        ] {
            let mut ui = Ui::new(profile.to_owned(), Language::Korean);
            key(&mut ui, &store, KeyCode::Char('d'));
            assert!(matches!(ui.mode, Mode::Remove { .. }));
            let screen = screenshot(&mut ui, &store, 100, 20);
            assert!(screen.contains(reason), "{screen}");
            key(&mut ui, &store, KeyCode::Tab);
            assert!(key(&mut ui, &store, KeyCode::Enter).is_none());
            assert!(matches!(ui.mode, Mode::Browse));
        }
    }

    #[test]
    fn tiny_terminal_scrolls_selection_into_view_and_ignores_non_ascii_input() {
        let config = (0..40)
            .map(|index| format!("[profile profile-{index:02}]\n"))
            .collect::<String>();
        let (_directory, store) = fixture(&config);
        let mut ui = Ui::new("not-configured".to_owned(), Language::Korean);
        key(&mut ui, &store, KeyCode::End);
        let screen = screenshot(&mut ui, &store, 36, 9);
        assert!(screen.contains("profile-39"), "{screen}");
        assert!(
            matches!(key(&mut ui, &store, KeyCode::Enter), Some(Action::Check(name)) if name == "profile-39")
        );
        key(&mut ui, &store, KeyCode::Char('/'));
        type_text(&mut ui, &store, "pro한글file");
        assert_eq!(ui.filter.value, "profile");
        type_text(&mut ui, &store, "x");
        assert!(screenshot(&mut ui, &store, 36, 9).contains("0/41"));
        key(&mut ui, &store, KeyCode::Backspace);
        assert_eq!(ui.filter.value, "profile");
        let _ = screenshot(&mut ui, &store, 4, 1);
    }

    fn assert_english(screen: &str) {
        assert!(
            !screen
                .chars()
                .any(|character| ('\u{ac00}'..='\u{d7a3}').contains(&character)),
            "unexpected Korean UI text: {screen}"
        );
    }

    #[test]
    fn english_statuses_fit_the_list_and_details_with_their_original_colors() {
        let (_directory, store) = fixture(CONFIG);
        let mut ui = Ui::new("alpha".into(), Language::English);
        let now = SystemTime::now();
        let cases = [
            (None, false, "Unchecked", MUTED),
            (
                Some(CheckResult::new(CheckState::Verified {
                    account: "123456789012".into(),
                    arn: "arn:aws:iam::123456789012:user/fixture".into(),
                })),
                true,
                "Refreshing",
                IN_PROGRESS,
            ),
            (
                Some(CheckResult::new(CheckState::Verified {
                    account: "123456789012".into(),
                    arn: "arn:aws:iam::123456789012:user/fixture".into(),
                })),
                false,
                "Verified",
                SUCCESS,
            ),
            (
                Some(CheckResult::new(CheckState::Reauth)),
                false,
                "Reauthenticate",
                WARNING,
            ),
            (
                Some(CheckResult::new(CheckState::Error)),
                false,
                "Error",
                ERROR,
            ),
            (
                Some(CheckResult {
                    state: CheckState::Reauth,
                    checked_at: now - Duration::from_secs(61),
                }),
                false,
                "Expired",
                MUTED,
            ),
        ];
        for (result, checking, label, color) in cases {
            ui.checks.clear();
            if let Some(result) = result {
                ui.record_check("alpha", result);
            }
            assert_eq!(
                ui.check_display("alpha", checking, SystemTime::now()),
                (label, color)
            );
            for width in [42, 70, 100, 140] {
                let mut terminal = Terminal::new(TestBackend::new(width, 24)).unwrap();
                let checking = if checking {
                    HashSet::from(["alpha"])
                } else {
                    HashSet::new()
                };
                terminal
                    .draw(|frame| ui.draw(frame, &store, &checking))
                    .unwrap();
                let screen = terminal.backend().to_string();
                let row = screen
                    .lines()
                    .find(|line| line.contains("alpha") && line.contains(label));
                assert!(
                    row.is_some(),
                    "missing full list status {label} at {width}: {screen}"
                );
                assert!(
                    screen.matches(label).count() >= 2,
                    "missing detail status at {width}: {screen}"
                );
                assert_english(&screen);
            }
        }
        let mut ui = Ui::new("keys".into(), Language::English);
        let screen = screenshot(&mut ui, &store, 160, 24);
        assert!(
            screen
                .lines()
                .any(|line| line.contains("keys") && line.contains("Existing keys")),
            "{screen}"
        );
        for (seconds, expected) in [
            (0, "Just now"),
            (60, "1m ago"),
            (3600, "1h ago"),
            (86400, "1d ago"),
        ] {
            assert_eq!(elapsed_label(seconds, Language::English), expected);
        }
    }

    #[test]
    fn english_editor_search_and_empty_views_have_no_korean_app_text() {
        let (_directory, store) = fixture(CONFIG);
        let mut ui = Ui::new("alpha".into(), Language::English);
        key(&mut ui, &store, KeyCode::Char('a'));
        for width in [42, 80, 100] {
            let screen = screenshot(&mut ui, &store, width, 20);
            for text in [
                "Add profile",
                "Profile name",
                "Authentication",
                "SSO session",
                "Permission set",
                "Save",
                "Cancel",
            ] {
                assert!(screen.contains(text), "missing {text} at {width}: {screen}");
            }
            assert_english(&screen);
        }
        let Mode::Edit(editor) = &mut ui.mode else {
            panic!("editor expected")
        };
        assert_eq!(editor.language, Language::English);
        editor.session = SessionMode::New;
        let screen = screenshot(&mut ui, &store, 100, 20);
        for text in [
            "New SSO session",
            "New session",
            "SSO region",
            "12-digit AWS account ID",
            "Start URL",
        ] {
            assert!(screen.contains(text), "missing {text}: {screen}");
        }
        assert_english(&screen);
        let Some(Action::Save {
            original_name: None,
            ..
        }) = key(&mut ui, &store, KeyCode::Enter)
        else {
            panic!("save action expected")
        };
        key(&mut ui, &store, KeyCode::Esc);
        key(&mut ui, &store, KeyCode::Char('/'));
        type_text(&mut ui, &store, "missing-profile");
        let screen = screenshot(&mut ui, &store, 42, 12);
        assert!(screen.contains("No matching profiles."), "{screen}");
        assert_english(&screen);
        let (_directory, mut empty) = fixture("");
        // The fixture adds credentials-only keys; remove them from the in-memory view.
        empty.profiles.clear();
        let screen = screenshot(
            &mut Ui::new("default".into(), Language::English),
            &empty,
            42,
            12,
        );
        assert!(screen.contains("Press a to add a profile."), "{screen}");
        assert_english(&screen);
    }

    #[test]
    fn english_deletion_keeps_cancel_default_and_explains_both_local_sections() {
        let (_directory, mut store) = fixture(CONFIG);
        let credentials = fs::read(&store.paths.credentials).unwrap();
        let mut ui = Ui::new("keys".into(), Language::English);
        key(&mut ui, &store, KeyCode::Char('d'));
        assert!(matches!(ui.mode, Mode::Remove { confirm: false, .. }));
        let mut terminal = Terminal::new(TestBackend::new(80, 20)).unwrap();
        terminal
            .draw(|frame| ui.draw(frame, &store, &HashSet::new()))
            .unwrap();
        assert!(
            terminal.backend().buffer().content.windows(8).any(|cells| {
                cells.iter().map(|cell| cell.symbol()).collect::<String>() == " Cancel "
                    && cells.iter().all(|cell| cell.bg == SELECTED)
            }),
            "Cancel should be the selected button"
        );
        for width in [42, 80, 100] {
            let screen = screenshot(&mut ui, &store, width, 20);
            for text in [
                "Delete profile config",
                "[profile keys]",
                "Cancel",
                "Only this local section.",
            ] {
                assert!(screen.contains(text), "missing {text} at {width}: {screen}");
            }
            assert!(
                screen.contains("Keys in shared credentials") && screen.contains("are kept."),
                "{screen}"
            );
            assert_english(&screen);
        }
        assert!(key(&mut ui, &store, KeyCode::Enter).is_none());
        assert_eq!(fs::read(&store.paths.credentials).unwrap(), credentials);
        key(&mut ui, &store, KeyCode::Char('d'));
        key(&mut ui, &store, KeyCode::Tab);
        let Some(Action::Remove(name)) = key(&mut ui, &store, KeyCode::Enter) else {
            panic!("config delete expected")
        };
        assert_eq!(name, "keys");
        store.remove(&name).unwrap();
        store = ProfileStore::load(store.paths.clone()).unwrap();
        ui.finish_edit(None);
        assert_eq!(fs::read(&store.paths.credentials).unwrap(), credentials);
        let screen = screenshot(&mut ui, &store, 100, 20);
        assert!(screen.contains("Keys only"), "{screen}");
        key(&mut ui, &store, KeyCode::Char('d'));
        for width in [42, 80, 100] {
            let screen = screenshot(&mut ui, &store, width, 14);
            for text in [
                "Delete local keys",
                "[keys]",
                "No backup.",
                "Cancel",
                "Delete keys",
            ] {
                assert!(screen.contains(text), "missing {text} at {width}: {screen}");
            }
            assert!(!screen.contains("[profile keys]"), "{screen}");
            assert_english(&screen);
        }
        assert!(key(&mut ui, &store, KeyCode::Enter).is_none());
        assert_eq!(fs::read(&store.paths.credentials).unwrap(), credentials);
        key(&mut ui, &store, KeyCode::Char('d'));
        key(&mut ui, &store, KeyCode::Tab);
        let Some(Action::Remove(name)) = key(&mut ui, &store, KeyCode::Enter) else {
            panic!("credentials delete expected")
        };
        assert_eq!(name, "keys");
        store.remove(&name).unwrap();
        store = ProfileStore::load(store.paths.clone()).unwrap();
        ui.finish_edit(None);
        assert!(!store.profiles.iter().any(|profile| profile.name == "keys"));
        assert!(fs::read(&store.paths.credentials).unwrap().is_empty());
    }

    #[test]
    fn editing_an_existing_non_ascii_value_preserves_character_boundaries() {
        let mut input = TextInput::from("기존-dev");
        input.handle(KeyEvent::new(KeyCode::Home, KeyModifiers::NONE));
        input.handle(KeyEvent::new(KeyCode::Delete, KeyModifiers::NONE));
        input.handle(KeyEvent::new(KeyCode::Char('한'), KeyModifiers::NONE));
        assert_eq!(input.value, "존-dev");
    }
}
