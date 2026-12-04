use std::ops::Range;
use unicode_width::UnicodeWidthStr;
use zellij_tile::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TabMarker {
    pub symbol: &'static str,
    pub status: Option<AttentionStatus>,
    pub muted: bool,
}

impl TabMarker {
    pub fn for_tab(tab: &TabInfo, simplified_ui: bool) -> Option<TabMarker> {
        if tab.attention.muted {
            return Some(TabMarker {
                symbol: if simplified_ui { "-" } else { "⊘" },
                status: None,
                muted: true,
            });
        }
        let status = if tab.attention.status.is_counted() {
            tab.attention.status
        } else if tab.has_bell_notification || tab.is_flashing_bell {
            AttentionStatus::NeedsYou
        } else {
            return None;
        };
        Some(TabMarker {
            symbol: status.marker(simplified_ui),
            status: Some(status),
            muted: false,
        })
    }

    pub fn width(&self) -> usize {
        self.symbol.width() + 1
    }

    fn is_urgent(&self) -> bool {
        matches!(
            self.status,
            Some(AttentionStatus::NeedsYou) | Some(AttentionStatus::Failed)
        )
    }

    pub fn decorate(&self, text: Text, range: Range<usize>) -> Text {
        if self.muted {
            text.unbold_range(range.clone()).dim_keep_color_range(range)
        } else if self.is_urgent() {
            text
        } else {
            text.unbold_range(range)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(status: AttentionStatus, muted: bool, bell: bool) -> TabInfo {
        TabInfo {
            attention: TabAttention {
                status,
                muted,
                ..Default::default()
            },
            has_bell_notification: bell,
            ..Default::default()
        }
    }

    #[test]
    fn the_top_counted_status_is_shown() {
        let marker = TabMarker::for_tab(&tab(AttentionStatus::Failed, false, false), false);
        assert_eq!(marker.map(|m| m.symbol), Some("✗"));
        let marker = TabMarker::for_tab(&tab(AttentionStatus::Working, false, false), true);
        assert_eq!(marker.map(|m| m.symbol), Some(">"));
    }

    #[test]
    fn quiet_and_new_output_never_show_on_tabs() {
        assert_eq!(
            TabMarker::for_tab(&tab(AttentionStatus::NewOutput, false, false), false),
            None
        );
        assert_eq!(
            TabMarker::for_tab(&tab(AttentionStatus::Quiet, false, false), false),
            None
        );
        assert_eq!(
            TabMarker::for_tab(&tab(AttentionStatus::Idle, false, false), false),
            None
        );
    }

    #[test]
    fn muted_tabs_show_a_dim_mark() {
        let marker =
            TabMarker::for_tab(&tab(AttentionStatus::NeedsYou, true, false), false).unwrap();
        assert!(marker.muted);
        assert_eq!(marker.symbol, "⊘");
        let marker = TabMarker::for_tab(&tab(AttentionStatus::Idle, true, false), true).unwrap();
        assert_eq!(marker.symbol, "-");
    }

    #[test]
    fn marks_keep_the_tab_text_colour_and_only_urgent_ones_are_bold() {
        let cases = [
            (AttentionStatus::NeedsYou, false, Text::from("● ")),
            (AttentionStatus::Failed, false, Text::from("✗ ")),
            (
                AttentionStatus::Done,
                false,
                Text::from("✓ ").unbold_range(0..2),
            ),
            (
                AttentionStatus::NeedsYou,
                true,
                Text::from("⊘ ")
                    .unbold_range(0..2)
                    .dim_keep_color_range(0..2),
            ),
        ];
        for (status, muted, expected) in cases {
            let marker = TabMarker::for_tab(&tab(status, muted, false), false).unwrap();
            let decorated = marker.decorate(Text::from(format!("{} ", marker.symbol)), 0..2);
            assert_eq!(decorated.serialize(), expected.serialize(), "{:?}", status);
        }
    }

    #[test]
    fn a_bell_without_status_still_shows_needs_you() {
        let marker = TabMarker::for_tab(&tab(AttentionStatus::Idle, false, true), false);
        assert_eq!(marker.map(|m| m.symbol), Some("●"));
    }
}
