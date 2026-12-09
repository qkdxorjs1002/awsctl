use crossterm::event::{KeyCode, KeyEvent, KeyEventKind};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::widgets::{Block, Clear, HighlightSpacing, List, ListState, Paragraph};

use super::{ACCENT, BAR, BORDER, MUTED, SELECTED, TEXT};

// AWS EC2 endpoints and AWS China Regions. This catalog supplies suggestions only.
// https://docs.aws.amazon.com/general/latest/gr/ec2-service.html
// https://docs.amazonaws.cn/ec2/latest/devguide/ec2-endpoints.html
pub(super) const REGIONS: &[&str] = &[
    "af-south-1",
    "ap-east-1",
    "ap-east-2",
    "ap-northeast-1",
    "ap-northeast-2",
    "ap-northeast-3",
    "ap-south-1",
    "ap-south-2",
    "ap-southeast-1",
    "ap-southeast-2",
    "ap-southeast-3",
    "ap-southeast-4",
    "ap-southeast-5",
    "ap-southeast-6",
    "ap-southeast-7",
    "ca-central-1",
    "ca-west-1",
    "cn-north-1",
    "cn-northwest-1",
    "eu-central-1",
    "eu-central-2",
    "eu-north-1",
    "eu-south-1",
    "eu-south-2",
    "eu-west-1",
    "eu-west-2",
    "eu-west-3",
    "il-central-1",
    "me-central-1",
    "me-south-1",
    "mx-central-1",
    "sa-east-1",
    "us-east-1",
    "us-east-2",
    "us-gov-east-1",
    "us-gov-west-1",
    "us-west-1",
    "us-west-2",
];

const MAX_CHOICES: u16 = 6;

#[derive(Clone)]
pub(super) struct Candidate {
    value: String,
    label: String,
}

impl Candidate {
    pub(super) fn new(value: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            value: value.into(),
            label: label.into(),
        }
    }

    pub(super) fn plain(value: impl Into<String>) -> Self {
        let value = value.into();
        Self::new(value.clone(), value)
    }
}

#[derive(Default)]
pub(super) struct Dropdown {
    items: Vec<Candidate>,
    selected: Option<usize>,
}

pub(super) enum DropdownInput {
    Ignored,
    Handled,
    Picked(String),
}

impl Dropdown {
    pub(super) fn is_open(&self) -> bool {
        !self.items.is_empty()
    }

    pub(super) fn has_selection(&self) -> bool {
        self.selected.is_some()
    }

    pub(super) fn dismiss(&mut self) -> bool {
        self.selected = None;
        !std::mem::take(&mut self.items).is_empty()
    }

    pub(super) fn open(&mut self, items: Vec<Candidate>, preferred: Option<&str>) {
        self.selected =
            preferred.and_then(|value| items.iter().position(|item| item.value == value));
        self.items = items;
    }

    pub(super) fn open_matching(&mut self, mut items: Vec<Candidate>, text: &str) {
        let text = text.trim();
        if !items
            .iter()
            .any(|item| item.value.eq_ignore_ascii_case(text))
        {
            retain_prefix(&mut items, text);
        }
        self.open(items, Some(text));
    }

    pub(super) fn suggest(&mut self, mut items: Vec<Candidate>, text: &str) {
        let text = text.trim();
        if text.is_empty()
            || items
                .iter()
                .any(|item| item.value.eq_ignore_ascii_case(text))
        {
            self.dismiss();
        } else {
            retain_prefix(&mut items, text);
            self.open(items, None);
        }
    }

    pub(super) fn handle(&mut self, key: KeyEvent, complete_first_with_tab: bool) -> DropdownInput {
        if !self.is_open() || !key.modifiers.is_empty() || key.kind == KeyEventKind::Release {
            return DropdownInput::Ignored;
        }
        match key.code {
            KeyCode::Down => {
                self.selected = Some(
                    self.selected
                        .map_or(0, |i| (i + 1).min(self.items.len() - 1)),
                );
                DropdownInput::Handled
            }
            KeyCode::Up => {
                self.selected = Some(self.selected.map_or(0, |i| i.saturating_sub(1)));
                DropdownInput::Handled
            }
            KeyCode::Esc if key.kind == KeyEventKind::Press => {
                self.dismiss();
                DropdownInput::Handled
            }
            KeyCode::Tab | KeyCode::Enter if key.kind == KeyEventKind::Press => {
                let selection = self
                    .selected
                    .or((key.code == KeyCode::Tab && complete_first_with_tab).then_some(0));
                let Some(value) = selection.map(|index| self.items[index].value.clone()) else {
                    if key.code == KeyCode::Tab {
                        self.dismiss();
                    }
                    return DropdownInput::Ignored;
                };
                self.dismiss();
                DropdownInput::Picked(value)
            }
            _ => DropdownInput::Ignored,
        }
    }

    pub(super) fn indicator(&self, frame: &mut Frame<'_>, mut field: Rect) -> Rect {
        if field.width >= 3 && !field.is_empty() {
            field.width -= 2;
            let arrow = Rect::new(field.right(), field.y, 2, 1);
            frame.render_widget(
                Paragraph::new(if self.is_open() { " ▴" } else { " ▾" })
                    .style(Style::new().fg(ACCENT).bg(SELECTED)),
                arrow,
            );
        }
        field
    }

    pub(super) fn draw(&self, frame: &mut Frame<'_>, field: Rect, bounds: Rect) {
        if !self.is_open() || field.width < 4 {
            return;
        }
        let Some(area) = self.popup_area(field, bounds) else {
            return;
        };
        frame.render_widget(Clear, area);
        let mut state = ListState::default().with_selected(self.selected);
        let items = self.items.iter().map(|item| {
            item.label
                .chars()
                .filter(|ch| !ch.is_control())
                .collect::<String>()
        });
        let list = List::new(items)
            .block(Block::bordered().border_style(Style::new().fg(BORDER)))
            .style(Style::new().fg(MUTED).bg(BAR))
            .highlight_style(Style::new().fg(TEXT).bg(SELECTED))
            .highlight_symbol("› ")
            .highlight_spacing(HighlightSpacing::Always);
        frame.render_stateful_widget(list, area, &mut state);
    }

    fn popup_area(&self, field: Rect, bounds: Rect) -> Option<Rect> {
        let below = bounds.bottom().saturating_sub(field.bottom());
        let above = field.top().saturating_sub(bounds.top());
        let wanted = self.items.len().min(usize::from(MAX_CHOICES)) as u16 + 2;
        let (y, height) = if below >= wanted || below >= above {
            (field.bottom(), below.min(wanted))
        } else {
            let height = above.min(wanted);
            (field.top() - height, height)
        };
        (height >= 3).then(|| Rect::new(field.x, y, field.width, height))
    }
}

pub(super) fn regions() -> Vec<Candidate> {
    REGIONS.iter().copied().map(Candidate::plain).collect()
}

fn retain_prefix(items: &mut Vec<Candidate>, text: &str) {
    let prefix = text.to_ascii_lowercase();
    items.retain(|item| item.value.to_ascii_lowercase().starts_with(&prefix));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyModifiers;

    #[test]
    fn completes_only_after_selecting_or_tabbing() {
        let mut menu = Dropdown::default();
        menu.suggest(regions(), "eu-west-");
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        assert!(matches!(
            menu.handle(key(KeyCode::Enter), false),
            DropdownInput::Ignored
        ));
        assert!(matches!(
            menu.handle(key(KeyCode::Down), false),
            DropdownInput::Handled
        ));
        assert!(matches!(
            menu.handle(key(KeyCode::Down), false),
            DropdownInput::Handled
        ));
        assert!(
            matches!(menu.handle(key(KeyCode::Enter), false), DropdownInput::Picked(value) if value == "eu-west-2")
        );
        assert!(!menu.is_open());

        menu.open_matching(regions(), "ap-northeast-2");
        assert!(matches!(
            menu.handle(key(KeyCode::Esc), false),
            DropdownInput::Handled
        ));
        assert!(!menu.is_open());
    }

    #[test]
    fn anchors_below_and_flips_when_space_is_tight() {
        let mut menu = Dropdown::default();
        menu.open(regions(), None);
        let body = Rect::new(2, 2, 36, 12);
        assert_eq!(
            menu.popup_area(Rect::new(8, 4, 20, 1), body),
            Some(Rect::new(8, 5, 20, 8))
        );
        assert_eq!(
            menu.popup_area(Rect::new(8, 12, 20, 1), body),
            Some(Rect::new(8, 4, 20, 8))
        );
    }
}
