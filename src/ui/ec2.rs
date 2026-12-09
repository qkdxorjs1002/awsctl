use super::{
    ACCENT, Action, BAR, BORDER, ERROR, IN_PROGRESS, MUTED, SELECTED, SUCCESS, TEXT, TextInput,
    WARNING, accent, button_selected, key_lines, modal_body, rotate,
};
use crate::connect::{
    ShellMode, ShellRequest, TunnelMode, TunnelRequest, TunnelState, TunnelView, is_forward_host,
    is_ssh_destination,
};
use crate::ec2::{Error, Instance, Inventory, Scope, SsmStatus, Target, valid_region};
use crate::locale::Language;
use crate::profile::Profile;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Cell, HighlightSpacing, Paragraph, Row, Table, TableState};

#[derive(Default)]
pub(super) struct Workspace {
    page: Page,
    instances: Option<Instances>,
    tunnels: Vec<TunnelView>,
    tunnel_table: TableState,
    selected_tunnel: Option<u64>,
    scroll: u16,
}

#[derive(Default)]
enum Page {
    #[default]
    Profiles,
    Instances,
    Region(RegionForm),
    Connect(Box<ConnectionForm>),
    Review {
        form: Box<ConnectionForm>,
        request: TunnelRequest,
    },
    Tunnels,
    TunnelDetails(u64),
}

struct Instances {
    scope: Scope,
    inventory: Option<Inventory>,
    loading: bool,
    error: Option<Error>,
    filter: TextInput,
    searching: bool,
    selected: Option<String>,
    table: TableState,
}

struct RegionForm {
    profile: String,
    region: TextInput,
    invalid: bool,
}

impl Workspace {
    pub(super) fn is_open(&self) -> bool {
        !matches!(self.page, Page::Profiles)
    }

    pub(super) fn scope(&self) -> Option<&Scope> {
        self.instances.as_ref().map(|instances| &instances.scope)
    }

    pub(super) fn open(&mut self, profile: &Profile) -> Option<Action> {
        match profile
            .region
            .as_deref()
            .filter(|region| valid_region(region))
        {
            Some(region) => Some(self.open_region(profile.name.clone(), region.to_owned())),
            None => {
                self.page = Page::Region(RegionForm {
                    profile: profile.name.clone(),
                    region: TextInput::default(),
                    invalid: false,
                });
                None
            }
        }
    }

    fn open_region(&mut self, profile: String, region: String) -> Action {
        let scope = Scope { profile, region };
        let instances = self
            .instances
            .get_or_insert_with(|| Instances::new(scope.clone()));
        if instances.scope != scope {
            *instances = Instances::new(scope);
        }
        self.page = Page::Instances;
        instances.refresh()
    }

    pub(super) fn apply_inventory(&mut self, scope: &Scope, result: Result<Inventory, Error>) {
        if let Some(instances) = self
            .instances
            .as_mut()
            .filter(|view| view.loading && view.scope == *scope)
        {
            instances.loading = false;
            match result {
                Ok(inventory) => {
                    instances.inventory = Some(inventory);
                    instances.error = None;
                }
                Err(error) => instances.error = Some(error),
            }
        }
    }

    pub(super) fn open_tunnels(&mut self) {
        self.page = Page::Tunnels;
    }

    pub(super) fn active_tunnels(&self) -> usize {
        self.tunnels
            .iter()
            .filter(|tunnel| tunnel_is_active(&tunnel.state))
            .count()
    }

    pub(super) fn tunnel_label(&self, language: Language) -> String {
        format!(
            "{} ({})",
            language.text("터널", "Tunnels"),
            self.active_tunnels()
        )
    }

    pub(super) fn set_tunnels(&mut self, tunnels: &[TunnelView]) {
        self.tunnels = tunnels.to_vec();
        let index = self
            .selected_tunnel
            .and_then(|id| self.tunnels.iter().position(|tunnel| tunnel.id == id))
            .or_else(|| self.tunnels.first().map(|_| 0));
        self.select_tunnel(index);
    }

    fn select_tunnel(&mut self, index: Option<usize>) {
        self.tunnel_table.select(index);
        self.selected_tunnel = index.map(|index| self.tunnels[index].id);
    }

    pub(super) fn handle_key(&mut self, key: KeyEvent, language: Language) -> Option<Action> {
        let press = key.kind == KeyEventKind::Press;
        if is_plain(key) && press && key.code == KeyCode::Char('q') {
            let browsing_instances = matches!(self.page, Page::Instances)
                && self.instances.as_ref().is_some_and(|view| !view.searching);
            if browsing_instances || matches!(self.page, Page::Tunnels | Page::TunnelDetails(_)) {
                return Some(Action::Quit);
            }
        }

        match &mut self.page {
            Page::Profiles => None,
            Page::Instances => self.handle_instances(key),
            Page::Region(form) => {
                match key.code {
                    KeyCode::Esc if is_plain(key) && press => self.return_to_workspace(),
                    KeyCode::Enter if is_plain(key) && press => {
                        let value = form.region.value.trim();
                        if valid_region(value) {
                            let profile = form.profile.clone();
                            let region = value.to_owned();
                            return Some(self.open_region(profile, region));
                        }
                        form.invalid = true;
                    }
                    _ => form.region.handle(key),
                }
                None
            }
            Page::Connect(form) => {
                if is_plain(key) && press {
                    match key.code {
                        KeyCode::Esc => {
                            self.page = Page::Instances;
                            return None;
                        }
                        KeyCode::Enter => match form.submit(language) {
                            Ok(Action::StartTunnel(request)) => {
                                let Page::Connect(form) = std::mem::take(&mut self.page) else {
                                    unreachable!("connection form is open")
                                };
                                self.scroll = 0;
                                self.page = Page::Review { form, request };
                                return None;
                            }
                            Ok(action) => {
                                self.page = Page::Instances;
                                return Some(action);
                            }
                            Err(error) => {
                                form.error = error;
                                return None;
                            }
                        },
                        _ => {}
                    }
                }
                form.handle(key);
                None
            }
            Page::Review { .. } => {
                if is_plain(key) && press {
                    match key.code {
                        KeyCode::Esc | KeyCode::Enter => {
                            let Page::Review { form, request } = std::mem::take(&mut self.page)
                            else {
                                unreachable!("route review is open")
                            };
                            if key.code == KeyCode::Esc {
                                self.page = Page::Connect(form);
                            } else {
                                self.page = Page::Instances;
                                return Some(Action::StartTunnel(request));
                            }
                        }
                        _ => {}
                    }
                }
                scroll(&mut self.scroll, key);
                None
            }
            Page::Tunnels => self.handle_tunnels(key),
            Page::TunnelDetails(_) => {
                if is_plain(key) && press && key.code == KeyCode::Esc {
                    self.page = Page::Tunnels;
                } else {
                    scroll(&mut self.scroll, key);
                }
                None
            }
        }
    }

    fn return_to_workspace(&mut self) {
        self.page = if self.instances.is_some() {
            Page::Instances
        } else {
            Page::Profiles
        };
    }

    fn handle_instances(&mut self, key: KeyEvent) -> Option<Action> {
        let instances = self.instances.as_mut().expect("instance page has a scope");
        let press = key.kind == KeyEventKind::Press;
        if instances.searching {
            match key.code {
                KeyCode::Esc if is_plain(key) && press => {
                    instances.filter = TextInput::default();
                    instances.searching = false;
                }
                KeyCode::Enter | KeyCode::Down | KeyCode::Tab if is_plain(key) && press => {
                    instances.searching = false;
                }
                _ => instances.handle_search(key),
            }
            return None;
        }
        if !is_plain(key) {
            return None;
        }
        if instances.move_selection(key.code) || !press {
            return None;
        }
        match key.code {
            KeyCode::Esc => {
                self.instances = None;
                self.page = Page::Profiles;
            }
            KeyCode::Char('/') => instances.searching = true,
            KeyCode::Char('t') => self.open_tunnels(),
            KeyCode::Char('r') if !instances.loading => return Some(instances.refresh()),
            KeyCode::Char('g') => {
                self.page = Page::Region(RegionForm {
                    profile: instances.scope.profile.clone(),
                    region: TextInput::from(instances.scope.region.as_str()),
                    invalid: false,
                });
            }
            KeyCode::Enter | KeyCode::Char('f') => {
                if let Some((target, ssm)) = instances.target() {
                    self.page = Page::Connect(Box::new(ConnectionForm::new(
                        target,
                        ssm,
                        key.code == KeyCode::Char('f'),
                    )));
                }
            }
            _ => {}
        }
        None
    }

    fn handle_tunnels(&mut self, key: KeyEvent) -> Option<Action> {
        if !is_plain(key) {
            return None;
        }
        if let Some(index) = next_row(key.code, self.tunnel_table.selected(), self.tunnels.len()) {
            self.select_tunnel(Some(index));
            return None;
        }
        if key.kind != KeyEventKind::Press {
            return None;
        }
        let selected = self
            .tunnel_table
            .selected()
            .and_then(|index| self.tunnels.get(index));
        match key.code {
            KeyCode::Esc => self.return_to_workspace(),
            KeyCode::Enter => {
                if let Some(tunnel) = selected {
                    self.scroll = 0;
                    self.page = Page::TunnelDetails(tunnel.id);
                }
            }
            KeyCode::Char('x') => {
                if let Some(tunnel) = selected.filter(|tunnel| {
                    matches!(tunnel.state, TunnelState::Connecting | TunnelState::Open)
                }) {
                    return Some(Action::StopTunnel(tunnel.id));
                }
            }
            _ => {}
        }
        None
    }

    pub(super) fn draw(
        &mut self,
        frame: &mut Frame<'_>,
        area: Rect,
        language: Language,
        notice: Option<&str>,
    ) {
        let area = if let Some(notice) = notice {
            let lines = wrapped_lines(notice, area.width);
            let [status, body] = Layout::vertical([
                Constraint::Length((lines.len() as u16).min(area.height / 3)),
                Constraint::Fill(1),
            ])
            .areas(area);
            frame.render_widget(
                Paragraph::new(lines).style(Style::new().fg(WARNING)),
                status,
            );
            body
        } else {
            area
        };
        match &mut self.page {
            Page::Profiles => {}
            Page::Instances => {
                let tunnels = self.tunnel_label(language);
                self.instances
                    .as_mut()
                    .expect("instance page has a scope")
                    .draw(frame, area, language, &tunnels);
            }
            Page::Region(form) => form.draw(frame, area, language),
            Page::Connect(form) => form.draw(frame, area, language),
            Page::Review { request, .. } => {
                let body = modal_body(
                    frame,
                    area,
                    language.text("터널 경로 확인", "Review tunnel route"),
                );
                let body = footer(
                    frame,
                    body,
                    &[
                        ("Enter", language.text("시작", "Start tunnel")),
                        ("Esc", language.text("편집", "Edit")),
                        ("↑↓", language.text("스크롤", "Scroll")),
                    ],
                );
                draw_scrolling(
                    frame,
                    body,
                    &tunnel_description(request, language),
                    &mut self.scroll,
                );
            }
            Page::Tunnels => self.draw_tunnels(frame, area, language),
            Page::TunnelDetails(id) => {
                let body = modal_body(frame, area, language.text("터널 상세", "Tunnel details"));
                let body = footer(
                    frame,
                    body,
                    &[
                        ("Esc", language.text("터널 목록", "Tunnels")),
                        ("↑↓", language.text("스크롤", "Scroll")),
                    ],
                );
                if let Some(tunnel) = self.tunnels.iter().find(|tunnel| tunnel.id == *id) {
                    let (status, _) = tunnel_status(&tunnel.state, language);
                    let description = format!(
                        "#{}  {status}\n{}{}",
                        tunnel.id,
                        tunnel_description(&tunnel.request, language),
                        match &tunnel.state {
                            TunnelState::Failed(error) => format!("\n{}", error.message(language)),
                            _ => String::new(),
                        },
                    );
                    draw_scrolling(frame, body, &description, &mut self.scroll);
                }
            }
        }
    }

    pub(super) fn draw_quit(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        language: Language,
        confirm: bool,
    ) {
        let area = modal_body(frame, area, language.text("awsctl 종료", "Quit awsctl"));
        let area = footer(
            frame,
            area,
            &[
                ("←→", language.text("선택", "Choose")),
                ("Enter", language.text("확인", "Confirm")),
                ("Esc", language.text("취소", "Cancel")),
            ],
        );
        let [body, buttons] =
            Layout::vertical([Constraint::Fill(1), Constraint::Length(1)]).areas(area);
        let count = self.active_tunnels();
        let message = match language {
            Language::Korean => format!("종료하면 활성 터널 {count}개가 모두 닫힙니다."),
            Language::English => format!("Close all {count} active tunnels and quit?"),
        };
        draw_wrapped(frame, body, &message, WARNING);
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(
                    language.text(" 취소 ", " Cancel "),
                    if !confirm {
                        button_selected(TEXT)
                    } else {
                        Style::new()
                    },
                ),
                Span::raw("  "),
                Span::styled(
                    language.text(" 종료 ", " Quit "),
                    if confirm {
                        button_selected(WARNING)
                    } else {
                        Style::new()
                    },
                ),
            ])),
            buttons,
        );
    }
}

impl Instances {
    fn new(scope: Scope) -> Self {
        Self {
            scope,
            inventory: None,
            loading: false,
            error: None,
            filter: TextInput::default(),
            searching: false,
            selected: None,
            table: TableState::default(),
        }
    }

    fn refresh(&mut self) -> Action {
        self.loading = true;
        self.error = None;
        Action::LoadInstances(self.scope.clone())
    }

    fn visible(&self) -> Vec<usize> {
        let query = self.filter.value.trim().to_lowercase();
        self.inventory.as_ref().map_or_else(Vec::new, |inventory| {
            inventory
                .instances
                .iter()
                .enumerate()
                .filter_map(|(index, instance)| {
                    (query.is_empty()
                        || clean(&instance.name).to_lowercase().contains(&query)
                        || instance.id.to_ascii_lowercase().contains(&query))
                    .then_some(index)
                })
                .collect()
        })
    }

    fn update_selection(&mut self, visible: &[usize]) {
        let Some(inventory) = &self.inventory else {
            return;
        };
        let position = self
            .selected
            .as_deref()
            .and_then(|selected| {
                visible
                    .iter()
                    .position(|&index| inventory.instances[index].id == selected)
            })
            .or_else(|| visible.first().map(|_| 0));
        self.table.select(position);
        if let Some(position) = position {
            self.selected = Some(inventory.instances[visible[position]].id.clone());
        }
    }

    fn move_selection(&mut self, key: KeyCode) -> bool {
        if !matches!(
            key,
            KeyCode::Up | KeyCode::Down | KeyCode::Home | KeyCode::End
        ) {
            return false;
        }
        let visible = self.visible();
        self.update_selection(&visible);
        if let Some(index) = next_row(key, self.table.selected(), visible.len())
            && let Some(inventory) = &self.inventory
        {
            self.table.select(Some(index));
            self.selected = Some(inventory.instances[visible[index]].id.clone());
        }
        true
    }

    fn handle_search(&mut self, key: KeyEvent) {
        if let KeyCode::Char(character) = key.code
            && is_plain(key)
            && !character.is_ascii()
            && displayable(character)
        {
            self.filter.value.insert(self.filter.cursor, character);
            self.filter.cursor += character.len_utf8();
        } else {
            self.filter.handle(key);
        }
    }

    fn target(&mut self) -> Option<(Target, SsmStatus)> {
        if self.loading || self.error.is_some() {
            return None;
        }
        let visible = self.visible();
        self.update_selection(&visible);
        let inventory = self.inventory.as_ref()?;
        let instance = &inventory.instances[*visible.get(self.table.selected()?)?];
        Some((
            Target {
                scope: self.scope.clone(),
                account: inventory.account.clone(),
                id: instance.id.clone(),
                name: instance.name.clone(),
            },
            instance.ssm,
        ))
    }

    fn draw(&mut self, frame: &mut Frame<'_>, area: Rect, language: Language, tunnels: &str) {
        let area = footer(
            frame,
            area,
            &[
                ("↑↓", language.text("이동", "Move")),
                ("Enter", language.text("셸 접속", "Shell")),
                ("f", language.text("포트 포워딩", "Forward port")),
                ("t", tunnels),
                ("g", language.text("리전", "Region")),
                ("r", language.text("갱신", "Refresh")),
                ("Esc", language.text("프로필 목록", "Profiles")),
            ],
        );
        let inventory = self.inventory.as_ref();
        let account = inventory.map(|inventory| inventory.account.as_str());
        let context = format!("EC2  ·  {}", scope_label(&self.scope, account));
        let area = heading(frame, area, &context);
        let visible = self.visible();
        self.update_selection(&visible);
        let count = format!(
            " {}/{} ",
            visible.len(),
            self.inventory.as_ref().map_or(0, |i| i.instances.len())
        );
        let [search, area] =
            Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(area);
        let [label, input, count_area] = Layout::horizontal([
            Constraint::Length(3),
            Constraint::Fill(1),
            Constraint::Length(count.len() as u16),
        ])
        .areas(search);
        frame.render_widget(Paragraph::new(Span::styled(" / ", accent())), label);
        self.filter.draw(
            frame,
            input,
            self.searching,
            language.text(
                "이름 또는 인스턴스 ID 검색",
                "Search by name or instance ID",
            ),
        );
        frame.render_widget(
            Paragraph::new(count).style(Style::new().fg(MUTED)),
            count_area,
        );

        let note = if self.loading {
            Some((
                language.text("인스턴스 조회 중…", "Loading instances…"),
                IN_PROGRESS,
            ))
        } else if let Some(error) = &self.error {
            Some((error.message(language), ERROR))
        } else if self
            .inventory
            .as_ref()
            .is_some_and(|inventory| inventory.ssm_unavailable)
        {
            Some((
                language.text(
                    "SSM 상태를 조회할 수 없습니다.",
                    "SSM status is unavailable.",
                ),
                WARNING,
            ))
        } else {
            None
        };
        let area = if let Some((text, color)) = note {
            let lines = wrapped_lines(text, area.width);
            let max_height = if self.loading {
                1
            } else {
                (area.height / 2).max(1)
            };
            let [message, rest] = Layout::vertical([
                Constraint::Length((lines.len() as u16).min(max_height)),
                Constraint::Fill(1),
            ])
            .areas(area);
            frame.render_widget(Paragraph::new(lines).style(Style::new().fg(color)), message);
            rest
        } else {
            area
        };

        let Some(inventory) = &self.inventory else {
            return;
        };
        if visible.is_empty() {
            let message = if inventory.instances.is_empty() {
                language.text(
                    "이 리전에 인스턴스가 없습니다.",
                    "No instances in this region.",
                )
            } else {
                language.text("일치하는 인스턴스가 없습니다.", "No matching instances.")
            };
            draw_wrapped(frame, area, message, MUTED);
            return;
        }

        let [list, details] = panes(area);
        let show_id = list.width >= 42;
        let show_status = list.width >= 19;
        let mut headings = vec![language.text("이름", "Name")];
        let mut widths = vec![Constraint::Fill(1)];
        if show_id {
            headings.push(language.text("인스턴스 ID", "Instance ID"));
            widths.push(Constraint::Length(19));
        }
        if show_status {
            headings.push("SSM");
            widths.push(Constraint::Length(9));
        }
        let rows = visible.iter().map(|&index| {
            let instance = &inventory.instances[index];
            let mut cells = vec![Cell::from(instance_label(&instance.name, &instance.id))];
            if show_id {
                cells.push(Cell::from(clean(&instance.id)));
            }
            if show_status {
                let (status, color) = ssm_status(&instance.ssm, language);
                cells.push(Cell::from(Span::styled(status, Style::new().fg(color))));
            }
            Row::new(cells)
        });
        draw_table(frame, list, rows, widths, headings, &mut self.table);
        if let Some(index) = self.table.selected().and_then(|index| visible.get(index)) {
            let details = inset_details(frame, details, list);
            draw_instance_details(frame, details, &inventory.instances[*index], language);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Method {
    Ssm,
    SsmRemote,
    Ssh,
}

impl Method {
    fn label(self, tunnel: bool, language: Language) -> &'static str {
        match self {
            Self::Ssm if tunnel => language.text("SSM · 인스턴스 포트", "SSM · Instance port"),
            Self::Ssm => "SSM",
            Self::SsmRemote => language.text("SSM · 원격 호스트", "SSM · Remote host"),
            Self::Ssh => "SSH",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Method,
    Destination,
    LocalPort,
    Host,
    RemotePort,
}

impl Field {
    fn label(self, language: Language) -> &'static str {
        match self {
            Self::Method => language.text("방식", "Method"),
            Self::Destination => language.text("SSH 접속 주소", "SSH destination"),
            Self::LocalPort => language.text("로컬 포트", "Local port"),
            Self::Host => language.text("원격 호스트", "Remote host"),
            Self::RemotePort => language.text("원격 포트", "Remote port"),
        }
    }

    fn placeholder(self) -> &'static str {
        match self {
            Self::Method => "",
            Self::Destination => "ec2-user@host",
            Self::LocalPort | Self::RemotePort => "1–65535",
            Self::Host => "db.internal.example",
        }
    }
}

struct ConnectionForm {
    target: Target,
    ssm: SsmStatus,
    tunnel: bool,
    method: Method,
    focus: usize,
    destination: TextInput,
    local_port: TextInput,
    host: TextInput,
    remote_port: TextInput,
    error: &'static str,
}

impl ConnectionForm {
    fn new(target: Target, ssm: SsmStatus, tunnel: bool) -> Self {
        let method = if ssm_reachable(&ssm) {
            Method::Ssm
        } else {
            Method::Ssh
        };
        Self {
            target,
            ssm,
            tunnel,
            method,
            focus: 0,
            destination: TextInput::default(),
            local_port: TextInput::default(),
            host: TextInput::default(),
            remote_port: TextInput::default(),
            error: "",
        }
    }

    fn fields(&self) -> &'static [Field] {
        use Field::{Destination, Host, LocalPort, Method as Choice, RemotePort};
        match (self.tunnel, self.method) {
            (false, Method::Ssh) => &[Choice, Destination],
            (false, _) => &[Choice],
            (true, Method::Ssm) => &[Choice, LocalPort, RemotePort],
            (true, Method::SsmRemote) => &[Choice, LocalPort, Host, RemotePort],
            (true, Method::Ssh) => &[Choice, Destination, LocalPort, Host, RemotePort],
        }
    }

    fn input(&mut self, field: Field) -> Option<&mut TextInput> {
        match field {
            Field::Method => None,
            Field::Destination => Some(&mut self.destination),
            Field::LocalPort => Some(&mut self.local_port),
            Field::Host => Some(&mut self.host),
            Field::RemotePort => Some(&mut self.remote_port),
        }
    }

    fn handle(&mut self, key: KeyEvent) {
        let field = self.fields()[self.focus];
        match key.code {
            KeyCode::Tab | KeyCode::BackTab | KeyCode::Up | KeyCode::Down if is_plain(key) => {
                let forward = matches!(key.code, KeyCode::Tab | KeyCode::Down)
                    && !key.modifiers.contains(KeyModifiers::SHIFT);
                self.focus = rotate(Some(self.focus), self.fields().len(), forward);
            }
            KeyCode::Left | KeyCode::Right if field == Field::Method && is_plain(key) => {
                let methods: &[Method] = if self.tunnel {
                    &[Method::Ssm, Method::SsmRemote, Method::Ssh]
                } else {
                    &[Method::Ssm, Method::Ssh]
                };
                let index = methods.iter().position(|&method| method == self.method);
                self.method = methods[rotate(index, methods.len(), key.code == KeyCode::Right)];
                self.error = "";
            }
            _ => {
                if let Some(input) = self.input(field) {
                    input.handle(key);
                }
            }
        }
    }

    fn invalid(&mut self, field: Field, message: &'static str) -> &'static str {
        self.focus = self
            .fields()
            .iter()
            .position(|&item| item == field)
            .unwrap_or(0);
        message
    }

    fn submit(&mut self, language: Language) -> Result<Action, &'static str> {
        if self.method != Method::Ssh && !ssm_reachable(&self.ssm) {
            return Err(self.invalid(
                Field::Method,
                language.text(
                    "SSM 연결이 가능한 인스턴스를 선택하거나 SSH를 사용하세요.",
                    "Choose an instance available to SSM or use SSH.",
                ),
            ));
        }
        let destination = self.destination.value.trim().to_owned();
        if self.method == Method::Ssh && !is_ssh_destination(&destination) {
            return Err(self.invalid(
                Field::Destination,
                language.text(
                    "올바른 SSH 호스트 또는 사용자@호스트를 입력하세요.",
                    "Enter a valid SSH host or user@host.",
                ),
            ));
        }
        if !self.tunnel {
            let mode = match self.method {
                Method::Ssh => ShellMode::Ssh { destination },
                _ => ShellMode::Ssm,
            };
            return Ok(Action::RunShell(ShellRequest {
                target: self.target.clone(),
                mode,
            }));
        }

        let port_error = language.text(
            "1~65535 사이의 포트 번호를 입력하세요.",
            "Enter a port number from 1 to 65535.",
        );
        let local_port = parse_port(&self.local_port.value)
            .ok_or_else(|| self.invalid(Field::LocalPort, port_error))?;
        let remote_port = parse_port(&self.remote_port.value)
            .ok_or_else(|| self.invalid(Field::RemotePort, port_error))?;
        let host = self.host.value.trim().to_owned();
        if self.method != Method::Ssm && !is_forward_host(&host) {
            return Err(self.invalid(
                Field::Host,
                language.text(
                    "포트 없이 연결할 호스트 이름이나 IP 주소를 입력하세요.",
                    "Enter a hostname or IP address without a port.",
                ),
            ));
        }
        let mode = match self.method {
            Method::Ssm => TunnelMode::SsmInstance,
            Method::SsmRemote => TunnelMode::SsmRemote { host },
            Method::Ssh => TunnelMode::Ssh { destination, host },
        };
        Ok(Action::StartTunnel(TunnelRequest {
            target: self.target.clone(),
            local_port,
            remote_port,
            mode,
        }))
    }

    fn draw(&self, frame: &mut Frame<'_>, area: Rect, language: Language) {
        let area = modal_body(
            frame,
            area,
            if self.tunnel {
                language.text("포트 포워딩", "Port forwarding")
            } else {
                language.text("셸 접속", "Shell connection")
            },
        );
        let area = footer(
            frame,
            area,
            &[
                (
                    "Enter",
                    if self.tunnel {
                        language.text("경로 확인", "Review route")
                    } else {
                        language.text("접속", "Connect")
                    },
                ),
                ("Esc", language.text("취소", "Cancel")),
                ("Tab", language.text("필드 이동", "Next field")),
                ("←→", language.text("방식 선택", "Change method")),
            ],
        );
        let area = if area.height >= 6 {
            let context = format!(
                "{}  ·  {}",
                instance_label(&self.target.name, &self.target.id),
                scope_label(&self.target.scope, Some(&self.target.account))
            );
            heading(frame, area, &context)
        } else {
            area
        };
        let hint = if !self.error.is_empty() {
            self.error
        } else if self.method == Method::Ssh && self.tunnel {
            language.text(
                "직접 연결할 수 있고 신뢰하는 SSH 호스트를 사용하세요.",
                "Use a trusted SSH host you can reach directly.",
            )
        } else if !self.tunnel {
            language.text(
                "이 터미널에서 연결합니다. exit로 돌아옵니다.",
                "Connect in this terminal and return with exit.",
            )
        } else {
            ""
        };
        let hint_lines = if hint.is_empty() {
            vec![]
        } else {
            wrapped_lines(hint, area.width)
        };
        let [fields, feedback] = Layout::vertical([
            Constraint::Fill(1),
            Constraint::Length((hint_lines.len() as u16).min(area.height.saturating_sub(1).min(3))),
        ])
        .areas(area);
        frame.render_widget(
            Paragraph::new(hint_lines).style(Style::new().fg(if self.error.is_empty() {
                MUTED
            } else {
                ERROR
            })),
            feedback,
        );

        let row_height = if fields.width < 29 && fields.height >= 2 {
            2
        } else {
            1
        };
        let rows = usize::from(fields.height / row_height);
        let first = (self.focus + 1).saturating_sub(rows);
        let fields_list = self.fields();
        for (index, &field) in fields_list.iter().enumerate().skip(first).take(rows) {
            let row = Rect::new(
                fields.x,
                fields.y + (index - first) as u16 * row_height,
                fields.width,
                row_height,
            );
            let (label, input) = field_areas(row);
            frame.render_widget(
                Paragraph::new(field.label(language)).style(Style::new().fg(MUTED)),
                label,
            );
            let focused = self.focus == index;
            let text = match field {
                Field::Method => {
                    let selected = self.method.label(self.tunnel, language);
                    let text = if focused {
                        format!("‹ {selected} ›")
                    } else {
                        selected.to_owned()
                    };
                    let style = if focused {
                        button_selected(TEXT)
                    } else {
                        Style::new()
                    };
                    frame.render_widget(Paragraph::new(text).style(style), input);
                    continue;
                }
                Field::Destination => &self.destination,
                Field::LocalPort => &self.local_port,
                Field::Host => &self.host,
                Field::RemotePort => &self.remote_port,
            };
            text.draw(frame, input, focused, field.placeholder());
        }
    }
}

impl RegionForm {
    fn draw(&self, frame: &mut Frame<'_>, area: Rect, language: Language) {
        let area = modal_body(frame, area, language.text("EC2 리전", "EC2 region"));
        let area = footer(
            frame,
            area,
            &[
                ("Enter", language.text("인스턴스 조회", "Load instances")),
                ("Esc", language.text("취소", "Cancel")),
            ],
        );
        let area = if area.height >= 4 {
            heading(frame, area, &self.profile)
        } else {
            area
        };
        let [row, feedback] = Layout::vertical([
            Constraint::Length(if area.width < 29 && area.height >= 2 {
                2
            } else {
                1
            }),
            Constraint::Fill(1),
        ])
        .areas(area);
        let (label, input) = field_areas(row);
        frame.render_widget(
            Paragraph::new(language.text("리전", "Region")).style(Style::new().fg(MUTED)),
            label,
        );
        self.region.draw(frame, input, true, "ap-northeast-2");
        if self.invalid {
            draw_wrapped(
                frame,
                feedback,
                language.text("올바른 AWS 리전을 입력하세요.", "Enter a valid AWS region."),
                ERROR,
            );
        }
    }
}

impl Workspace {
    fn draw_tunnels(&mut self, frame: &mut Frame<'_>, area: Rect, language: Language) {
        let area = footer(
            frame,
            area,
            &[
                ("↑↓", language.text("이동", "Move")),
                ("Enter", language.text("상세", "Details")),
                ("x", language.text("선택 터널 종료", "Stop selected tunnel")),
                ("Esc", language.text("뒤로", "Back")),
            ],
        );
        let area = heading(frame, area, &format!(" {}", self.tunnel_label(language)));
        if self.tunnels.is_empty() {
            draw_wrapped(
                frame,
                area,
                language.text("터널이 없습니다.", "No tunnels yet."),
                MUTED,
            );
            return;
        }
        let [list, details] = panes(area);
        let show_target = list.width >= 49;
        let show_status = list.width >= 21;
        let mut headings = vec![language.text("로컬 주소", "Local address")];
        let mut widths = vec![if show_target {
            Constraint::Length(20)
        } else {
            Constraint::Fill(1)
        }];
        if show_target {
            headings.push(language.text("경유지 · 목적지", "Via · Destination"));
            widths.push(Constraint::Fill(1));
        }
        if show_status {
            headings.push(language.text("상태", "Status"));
            widths.push(Constraint::Length(10));
        }
        let rows = self.tunnels.iter().map(|tunnel| {
            let (status, color) = tunnel_status(&tunnel.state, language);
            let mut cells = vec![Cell::from(local_endpoint(&tunnel.request))];
            if show_target {
                let (via, endpoint) = tunnel_route(&tunnel.request);
                cells.push(Cell::from(match endpoint {
                    Some(host) => format!("{via} → {host}"),
                    None => via,
                }));
            }
            if show_status {
                cells.push(Cell::from(Span::styled(status, Style::new().fg(color))));
            }
            Row::new(cells)
        });
        draw_table(frame, list, rows, widths, headings, &mut self.tunnel_table);
        if let Some(tunnel) = self
            .tunnel_table
            .selected()
            .and_then(|index| self.tunnels.get(index))
        {
            let (status, color) = tunnel_status(&tunnel.state, language);
            let note = match &tunnel.state {
                TunnelState::Open => language.text(
                    "로컬 포트를 사용할 수 있습니다.",
                    "The local port is ready.",
                ),
                TunnelState::Failed(error) => error.message(language),
                _ => "",
            };
            let details = inset_details(frame, details, list);
            let [state, rest] =
                Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(details);
            frame.render_widget(Paragraph::new(status).style(Style::new().fg(color)), state);
            let introduction = format!(
                "{}  ·  {}\n{note}",
                tunnel_method(&tunnel.request.mode).label(true, language),
                scope_label(
                    &tunnel.request.target.scope,
                    Some(&tunnel.request.target.account)
                ),
            );
            draw_wrapped(frame, rest, &introduction, MUTED);
        }
    }
}

fn local_endpoint(request: &TunnelRequest) -> String {
    let host = if matches!(&request.mode, TunnelMode::Ssh { .. }) {
        "127.0.0.1"
    } else {
        "localhost"
    };
    host_port(host, request.local_port)
}

fn host_port(host: &str, port: u16) -> String {
    let host = clean(host);
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

fn tunnel_route(request: &TunnelRequest) -> (String, Option<String>) {
    let instance = instance_label(&request.target.name, &request.target.id);
    match &request.mode {
        TunnelMode::SsmInstance => (format!("{instance}:{}", request.remote_port), None),
        TunnelMode::SsmRemote { host } => (instance, Some(host_port(host, request.remote_port))),
        TunnelMode::Ssh { destination, host } => (
            clean(destination),
            Some(host_port(host, request.remote_port)),
        ),
    }
}

fn tunnel_description(request: &TunnelRequest, language: Language) -> String {
    let (via, endpoint) = tunnel_route(request);
    let method = tunnel_method(&request.mode).label(true, language);
    let instance = instance_label(&request.target.name, &request.target.id);
    let id = clean(&request.target.id);
    let scope = scope_label(&request.target.scope, Some(&request.target.account));
    let route = format!("{} → {via}", local_endpoint(request));
    let route = match endpoint {
        Some(host) => format!("{route} → {host}"),
        None => route,
    };
    format!("{route}\n\n{method}\n{instance}  ·  {id}\n{scope}")
}

fn tunnel_method(mode: &TunnelMode) -> Method {
    match mode {
        TunnelMode::SsmInstance => Method::Ssm,
        TunnelMode::SsmRemote { .. } => Method::SsmRemote,
        TunnelMode::Ssh { .. } => Method::Ssh,
    }
}

fn tunnel_is_active(state: &TunnelState) -> bool {
    matches!(
        state,
        TunnelState::Connecting | TunnelState::Open | TunnelState::Stopping
    )
}

fn tunnel_status(state: &TunnelState, language: Language) -> (&'static str, Color) {
    match state {
        TunnelState::Connecting => (language.text("연결 중", "Connecting"), IN_PROGRESS),
        TunnelState::Open => (language.text("열림", "Open"), SUCCESS),
        TunnelState::Stopping => (language.text("종료 중", "Stopping"), WARNING),
        TunnelState::Closed => (language.text("닫힘", "Closed"), MUTED),
        TunnelState::Failed(_) => (language.text("실패", "Failed"), ERROR),
    }
}

fn ssm_reachable(ssm: &SsmStatus) -> bool {
    matches!(ssm, SsmStatus::Online | SsmStatus::Unknown)
}

fn ssm_status(status: &SsmStatus, language: Language) -> (&'static str, Color) {
    match status {
        SsmStatus::Online => (language.text("온라인", "Online"), SUCCESS),
        SsmStatus::Offline => (language.text("오프라인", "Offline"), WARNING),
        SsmStatus::Unmanaged => (language.text("미등록", "Unmanaged"), MUTED),
        SsmStatus::Unknown => (language.text("미확인", "Unknown"), MUTED),
    }
}

fn draw_instance_details(
    frame: &mut Frame<'_>,
    area: Rect,
    instance: &Instance,
    language: Language,
) {
    if area.is_empty() {
        return;
    }
    let (status, status_color) = ssm_status(&instance.ssm, language);
    let state = match instance.state.as_str() {
        "pending" => language.text("대기 중", "Pending"),
        "running" => language.text("실행 중", "Running"),
        "shutting-down" => language.text("종료 중", "Shutting down"),
        "terminated" => language.text("종료됨", "Terminated"),
        "stopping" => language.text("중지 중", "Stopping"),
        "stopped" => language.text("중지됨", "Stopped"),
        _ => language.text("미확인", "Unknown"),
    };
    let private_ip = instance.private_ip.as_deref().unwrap_or("—");
    let public_dns = instance.public_dns.as_deref().unwrap_or("—");
    let lines = [
        (instance_label(&instance.name, &instance.id), ACCENT),
        (clean(&instance.id), TEXT),
        (
            format!("EC2  {state}"),
            if instance.state == "running" {
                SUCCESS
            } else {
                TEXT
            },
        ),
        (format!("SSM  {status}"), status_color),
        (
            format!(
                "{}  {}",
                language.text("프라이빗 IP", "Private IP"),
                clean(private_ip)
            ),
            TEXT,
        ),
        (
            format!(
                "{}  {}",
                language.text("퍼블릭 DNS", "Public DNS"),
                clean(public_dns)
            ),
            TEXT,
        ),
    ];
    let lines: Vec<_> = lines
        .into_iter()
        .flat_map(|(line, color)| {
            wrapped_lines(&line, area.width)
                .into_iter()
                .map(move |line| line.style(Style::new().fg(color)))
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), area);
}

fn draw_table<'a>(
    frame: &mut Frame<'_>,
    area: Rect,
    rows: impl IntoIterator<Item = Row<'a>>,
    widths: Vec<Constraint>,
    headings: Vec<&'static str>,
    state: &mut TableState,
) {
    if area.is_empty() {
        return;
    }
    let mut table = Table::new(rows, widths)
        .row_highlight_style(Style::new().bg(SELECTED))
        .highlight_symbol(Line::from(Span::styled("› ", accent())))
        .highlight_spacing(HighlightSpacing::Always);
    if area.height >= 2 {
        table = table.header(Row::new(headings).style(Style::new().fg(MUTED)));
    }
    frame.render_stateful_widget(table, area, state);
}

fn field_areas(area: Rect) -> (Rect, Rect) {
    let [label, input] = if area.height >= 2 {
        Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(area)
    } else {
        Layout::horizontal([
            Constraint::Length((area.width / 2).min(17)),
            Constraint::Fill(1),
        ])
        .areas(area)
    };
    (label, input)
}

fn panes(area: Rect) -> [Rect; 2] {
    if area.width >= 84 {
        Layout::horizontal([Constraint::Percentage(58), Constraint::Fill(1)]).areas(area)
    } else if area.height >= 6 {
        Layout::vertical([
            Constraint::Fill(1),
            Constraint::Length((area.height - 3).min(7)),
        ])
        .areas(area)
    } else {
        [area, Rect::default()]
    }
}

fn inset_details(frame: &mut Frame<'_>, area: Rect, list: Rect) -> Rect {
    if area.is_empty() || area.y != list.y {
        return area;
    }
    let block = Block::new()
        .borders(ratatui::widgets::Borders::LEFT)
        .border_style(Style::new().fg(BORDER));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    inner
}

fn heading(frame: &mut Frame<'_>, area: Rect, text: &str) -> Rect {
    let lines = wrapped_lines(text, area.width);
    let [title, body] = Layout::vertical([
        Constraint::Length((lines.len() as u16).min(if area.height >= 7 { 2 } else { 1 })),
        Constraint::Fill(1),
    ])
    .areas(area);
    frame.render_widget(Paragraph::new(lines).style(accent().bg(BAR)), title);
    body
}

fn footer(frame: &mut Frame<'_>, area: Rect, keys: &[(&str, &str)]) -> Rect {
    let lines = key_lines(keys, area.width);
    let height = if area.height > 1 {
        (area.height / 3).max(1).min(lines.len() as u16)
    } else {
        0
    };
    let [body, footer] =
        Layout::vertical([Constraint::Fill(1), Constraint::Length(height)]).areas(area);
    frame.render_widget(Paragraph::new(lines).style(Style::new().bg(BAR)), footer);
    body
}

fn draw_wrapped(frame: &mut Frame<'_>, area: Rect, message: &str, color: Color) {
    frame.render_widget(
        Paragraph::new(wrapped_lines(message, area.width)).style(Style::new().fg(color)),
        area,
    );
}

fn wrapped_lines(text: &str, width: u16) -> Vec<Line<'static>> {
    let width = usize::from(width);
    if width == 0 {
        return Vec::new();
    }
    let mut lines = Vec::new();
    for source in text.split('\n') {
        let source = clean(source);
        let mut line = String::new();
        let mut used = 0;
        for word in source.split_whitespace() {
            let word_width = Span::raw(word).width();
            if used > 0 && used + 1 + word_width > width {
                lines.push(Line::from(std::mem::take(&mut line)));
                used = 0;
            }
            if used > 0 {
                line.push(' ');
                used += 1;
            }
            if word_width <= width {
                line.push_str(word);
                used += word_width;
            } else {
                for character in word.chars() {
                    let character_width = Span::raw(character.to_string()).width();
                    if used > 0 && used + character_width > width {
                        lines.push(Line::from(std::mem::take(&mut line)));
                        used = 0;
                    }
                    line.push(character);
                    used += character_width;
                }
            }
        }
        lines.push(Line::from(line));
    }
    lines
}

fn scroll(offset: &mut u16, key: KeyEvent) {
    if !is_plain(key) {
        return;
    }
    match key.code {
        KeyCode::Up => *offset = offset.saturating_sub(1),
        KeyCode::Down => *offset = offset.saturating_add(1),
        KeyCode::Home => *offset = 0,
        KeyCode::End => *offset = u16::MAX,
        _ => {}
    }
}

fn draw_scrolling(frame: &mut Frame<'_>, area: Rect, text: &str, offset: &mut u16) {
    let lines = wrapped_lines(text, area.width);
    *offset = (*offset).min((lines.len() as u16).saturating_sub(area.height));
    frame.render_widget(Paragraph::new(lines).scroll((*offset, 0)), area);
}

fn parse_port(value: &str) -> Option<u16> {
    let value = value.trim();
    if !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value.parse::<u16>().ok().filter(|&port| port > 0)
}

pub(super) fn is_plain(key: KeyEvent) -> bool {
    key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT
}

fn next_row(key: KeyCode, selected: Option<usize>, len: usize) -> Option<usize> {
    let last = len.checked_sub(1)?;
    let current = selected.unwrap_or(0);
    match key {
        KeyCode::Up => Some(current.saturating_sub(1)),
        KeyCode::Down => Some((current + 1).min(last)),
        KeyCode::Home => Some(0),
        KeyCode::End => Some(last),
        _ => None,
    }
}

fn instance_label(name: &str, id: &str) -> String {
    let name = clean(name);
    if name.trim().is_empty() {
        clean(id)
    } else {
        name
    }
}

fn scope_label(scope: &Scope, account: Option<&str>) -> String {
    let profile = clean(&scope.profile);
    let region = clean(&scope.region);
    if let Some(account) = account {
        format!("{profile}  ·  {}  ·  {region}", clean(account))
    } else {
        format!("{profile}  ·  {region}")
    }
}

fn clean(text: &str) -> String {
    text.chars()
        .filter(|&character| displayable(character))
        .collect()
}

fn displayable(character: char) -> bool {
    !character.is_control()
        && !matches!(character, '\u{061c}' | '\u{200b}' | '\u{200e}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
}
