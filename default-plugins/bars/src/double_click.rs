use std::collections::BTreeMap;

use zellij_tile::prelude::actions::Action;
use zellij_tile::prelude::*;

const CONFIG_DOUBLE_CLICK_TAB: &str = "double_click_tab";
const CONFIG_DOUBLE_CLICK_EMPTY: &str = "double_click_empty";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DoubleClickTabAction {
    #[default]
    Rename,
    Nothing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DoubleClickEmptyAction {
    #[default]
    NewTab,
    Nothing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DoubleClickConfig {
    pub tab: DoubleClickTabAction,
    pub empty: DoubleClickEmptyAction,
}

impl DoubleClickConfig {
    pub fn from_configuration(configuration: &BTreeMap<String, String>) -> Self {
        let tab = match configuration.get(CONFIG_DOUBLE_CLICK_TAB).map(|s| s.trim()) {
            Some("none") => DoubleClickTabAction::Nothing,
            _ => DoubleClickTabAction::Rename,
        };
        let empty = match configuration
            .get(CONFIG_DOUBLE_CLICK_EMPTY)
            .map(|s| s.trim())
        {
            Some("none") => DoubleClickEmptyAction::Nothing,
            _ => DoubleClickEmptyAction::NewTab,
        };
        DoubleClickConfig { tab, empty }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClickTarget {
    Tab(usize),
    Empty,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DoubleClickOutcome {
    RenameTab(usize),
    NewTab,
    Nothing,
}

pub fn classify_click(
    clicked_part: Option<(Option<usize>, &str)>,
    in_reserved_range: bool,
) -> ClickTarget {
    if in_reserved_range {
        return ClickTarget::Other;
    }
    match clicked_part {
        None => ClickTarget::Empty,
        Some((Some(tab_index), _)) => ClickTarget::Tab(tab_index),
        Some((None, text)) if is_blank(text) => ClickTarget::Empty,
        Some((None, _)) => ClickTarget::Other,
    }
}

pub fn double_click_outcome(
    config: &DoubleClickConfig,
    last_left_click: Option<ClickTarget>,
    target: ClickTarget,
) -> DoubleClickOutcome {
    if last_left_click != Some(target) {
        return DoubleClickOutcome::Nothing;
    }
    match target {
        ClickTarget::Tab(tab_index) if config.tab == DoubleClickTabAction::Rename => {
            DoubleClickOutcome::RenameTab(tab_index)
        },
        ClickTarget::Empty if config.empty == DoubleClickEmptyAction::NewTab => {
            DoubleClickOutcome::NewTab
        },
        _ => DoubleClickOutcome::Nothing,
    }
}

pub fn apply_double_click_outcome(
    outcome: DoubleClickOutcome,
    tabs: &[TabInfo],
    active_tab_idx: usize,
) {
    match outcome {
        DoubleClickOutcome::RenameTab(tab_index) => {
            let Some(tab) = tabs.iter().find(|tab| tab.position == tab_index) else {
                return;
            };
            let tab_position = tab_index + 1;
            if tab_position != active_tab_idx {
                switch_tab_to(tab_position as u32);
            }
            if let Err(error) = run_action(
                Action::StartRenameTabByTabId {
                    id: tab.tab_id as u64,
                },
                BTreeMap::new(),
            ) {
                eprintln!("{error}");
            }
        },
        DoubleClickOutcome::NewTab => {
            open_new_tab();
        },
        DoubleClickOutcome::Nothing => {},
    }
}

pub fn open_new_tab() {
    if let Err(error) = run_action(
        Action::NewTab {
            tiled_layout: None,
            floating_layouts: vec![],
            swap_tiled_layouts: None,
            swap_floating_layouts: None,
            tab_name: None,
            should_change_focus_to_new_tab: true,
            cwd: None,
            initial_panes: None,
            first_pane_unblock_condition: None,
        },
        BTreeMap::new(),
    ) {
        eprintln!("{error}");
    }
}

fn is_blank(text: &str) -> bool {
    crate::painting::visible_text(text)
        .chars()
        .all(char::is_whitespace)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(tab: &str, empty: &str) -> DoubleClickConfig {
        let mut configuration = BTreeMap::new();
        configuration.insert(CONFIG_DOUBLE_CLICK_TAB.to_owned(), tab.to_owned());
        configuration.insert(CONFIG_DOUBLE_CLICK_EMPTY.to_owned(), empty.to_owned());
        DoubleClickConfig::from_configuration(&configuration)
    }

    #[test]
    fn defaults_are_rename_and_new_tab() {
        let config = DoubleClickConfig::from_configuration(&BTreeMap::new());
        assert_eq!(config.tab, DoubleClickTabAction::Rename);
        assert_eq!(config.empty, DoubleClickEmptyAction::NewTab);
    }

    #[test]
    fn none_values_disable_both_actions() {
        let config = config("none", "none");
        assert_eq!(config.tab, DoubleClickTabAction::Nothing);
        assert_eq!(config.empty, DoubleClickEmptyAction::Nothing);
    }

    #[test]
    fn explicit_values_enable_both_actions() {
        let config = config("rename", "new_tab");
        assert_eq!(config.tab, DoubleClickTabAction::Rename);
        assert_eq!(config.empty, DoubleClickEmptyAction::NewTab);
    }

    #[test]
    fn double_click_on_tab_renames_it() {
        let outcome = double_click_outcome(
            &DoubleClickConfig::default(),
            Some(ClickTarget::Tab(2)),
            ClickTarget::Tab(2),
        );
        assert_eq!(outcome, DoubleClickOutcome::RenameTab(2));
    }

    #[test]
    fn double_click_on_tab_does_nothing_when_disabled() {
        let outcome = double_click_outcome(
            &config("none", "new_tab"),
            Some(ClickTarget::Tab(2)),
            ClickTarget::Tab(2),
        );
        assert_eq!(outcome, DoubleClickOutcome::Nothing);
    }

    #[test]
    fn double_click_on_empty_space_opens_new_tab() {
        let outcome = double_click_outcome(
            &DoubleClickConfig::default(),
            Some(ClickTarget::Empty),
            ClickTarget::Empty,
        );
        assert_eq!(outcome, DoubleClickOutcome::NewTab);
    }

    #[test]
    fn double_click_on_empty_space_does_nothing_when_disabled() {
        let outcome = double_click_outcome(
            &config("rename", "none"),
            Some(ClickTarget::Empty),
            ClickTarget::Empty,
        );
        assert_eq!(outcome, DoubleClickOutcome::Nothing);
    }

    #[test]
    fn double_click_on_different_target_than_last_click_is_ignored() {
        let config = DoubleClickConfig::default();
        assert_eq!(
            double_click_outcome(&config, Some(ClickTarget::Tab(1)), ClickTarget::Tab(2)),
            DoubleClickOutcome::Nothing
        );
        assert_eq!(
            double_click_outcome(&config, Some(ClickTarget::Tab(1)), ClickTarget::Empty),
            DoubleClickOutcome::Nothing
        );
        assert_eq!(
            double_click_outcome(&config, None, ClickTarget::Tab(1)),
            DoubleClickOutcome::Nothing
        );
    }

    #[test]
    fn double_click_on_other_elements_does_nothing() {
        let outcome = double_click_outcome(
            &DoubleClickConfig::default(),
            Some(ClickTarget::Other),
            ClickTarget::Other,
        );
        assert_eq!(outcome, DoubleClickOutcome::Nothing);
    }

    #[test]
    fn classify_click_targets() {
        assert_eq!(classify_click(None, false), ClickTarget::Empty);
        assert_eq!(
            classify_click(Some((Some(3), "tab")), false),
            ClickTarget::Tab(3)
        );
        assert_eq!(
            classify_click(Some((None, "\u{1b}[48;5;0m   \u{1b}[0m")), false),
            ClickTarget::Empty
        );
        assert_eq!(
            classify_click(Some((None, "Zellij")), false),
            ClickTarget::Other
        );
        assert_eq!(
            classify_click(Some((Some(3), "tab")), true),
            ClickTarget::Other
        );
        assert_eq!(classify_click(None, true), ClickTarget::Other);
    }

    #[test]
    fn padding_drawn_as_components_is_empty_space() {
        let padding = crate::painting::opaque_spacer(3);
        assert_eq!(
            classify_click(Some((None, &padding)), false),
            ClickTarget::Empty
        );
        let label = crate::painting::PaintStyle::new()
            .bold()
            .paint(" Zellij ")
            .to_string();
        assert_eq!(
            classify_click(Some((None, &label)), false),
            ClickTarget::Other
        );
    }
}
