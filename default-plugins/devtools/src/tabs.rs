//! The tabs, and the Plugins tab's views.

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Overview,
    Plugins,
    Memory,
    Threads,
}

impl Tab {
    pub const ALL: [Tab; 4] = [Tab::Overview, Tab::Plugins, Tab::Memory, Tab::Threads];

    pub fn title(self) -> &'static str {
        match self {
            Tab::Overview => "Overview",
            Tab::Plugins => "Plugins",
            Tab::Memory => "Memory",
            Tab::Threads => "Threads & Clients",
        }
    }

    fn short_title(self) -> &'static str {
        match self {
            Tab::Overview => "Overview",
            Tab::Plugins => "Plugins",
            Tab::Memory => "Mem",
            Tab::Threads => "Threads",
        }
    }

    /// `1`, `2`… select the tabs in order.
    pub fn from_digit(c: char) -> Option<Tab> {
        let n = c.to_digit(10)? as usize;
        Tab::ALL.get(n.checked_sub(1)?).copied()
    }

    pub fn next(self) -> Tab {
        step(&Tab::ALL, self, 1)
    }

    pub fn prev(self) -> Tab {
        step(&Tab::ALL, self, -1)
    }
}

/// The item `delta` places from `current` in `items`, wrapping around. The
/// first item if `current` isn't there.
pub fn step<T: Copy + PartialEq>(items: &[T], current: T, delta: isize) -> T {
    let Some(index) = items.iter().position(|item| *item == current) else {
        return items.first().copied().unwrap_or(current);
    };
    let len = items.len() as isize;
    items[(index as isize + delta).rem_euclid(len) as usize]
}

/// The Plugins tab's views.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum PluginsPage {
    #[default]
    Memory,
    Errors,
    Trace,
    Summary,
}

impl PluginsPage {
    pub const ALL: [PluginsPage; 4] = [
        PluginsPage::Memory,
        PluginsPage::Errors,
        PluginsPage::Trace,
        PluginsPage::Summary,
    ];

    /// Each title starts with the view's key.
    pub fn title(self) -> &'static str {
        match self {
            PluginsPage::Memory => "Memory",
            PluginsPage::Errors => "Errors",
            PluginsPage::Trace => "Trace",
            PluginsPage::Summary => "Summary",
        }
    }

    pub fn from_key(c: char) -> Option<PluginsPage> {
        PluginsPage::ALL
            .into_iter()
            .find(|page| page.title().starts_with(c.to_ascii_uppercase()))
    }
}

/// A view's name: `Plugins › Errors`, or the tab's title.
pub fn view_title(tab: Tab, page: Option<PluginsPage>) -> String {
    match page {
        Some(page) => format!("{} › {}", tab.title(), page.title()),
        None => tab.title().to_string(),
    }
}

/// Ribbon labels that fit in `cols`: full titles, then short ones, then
/// numbers only.
pub fn tab_labels(cols: usize, tabs: &[Tab]) -> Vec<String> {
    let candidates: [fn(usize, Tab) -> String; 3] = [
        |n, tab| format!("{n} {}", tab.title()),
        |n, tab| format!("{n} {}", tab.short_title()),
        |n, _| n.to_string(),
    ];
    let mut labels = Vec::new();
    for make in candidates {
        labels = tabs
            .iter()
            .enumerate()
            .map(|(i, tab)| make(i + 1, *tab))
            .collect();
        if ribbons_width(&labels) <= cols {
            break;
        }
    }
    labels
}

/// A ribbon takes its text plus 4 columns of decoration.
pub fn ribbon_width(label: &str) -> usize {
    label.chars().count() + 4
}

fn ribbons_width(labels: &[String]) -> usize {
    labels.iter().map(|l| ribbon_width(l)).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digits_select_tabs() {
        assert_eq!(Tab::from_digit('1'), Some(Tab::Overview));
        assert_eq!(Tab::from_digit('4'), Some(Tab::Threads));
        assert_eq!(Tab::from_digit('5'), None);
        assert_eq!(Tab::from_digit('0'), None);
        assert_eq!(Tab::from_digit('x'), None);
    }

    #[test]
    fn next_and_prev_wrap_around() {
        assert_eq!(Tab::Overview.prev(), Tab::Threads);
        assert_eq!(Tab::Threads.next(), Tab::Overview);
        assert_eq!(Tab::Overview.next(), Tab::Plugins);
        for tab in Tab::ALL {
            assert_eq!(tab.next().prev(), tab);
        }
    }

    #[test]
    fn plugins_views_go_by_their_keys() {
        assert_eq!(PluginsPage::from_key('e'), Some(PluginsPage::Errors));
        assert_eq!(PluginsPage::from_key('s'), Some(PluginsPage::Summary));
        assert_eq!(PluginsPage::from_key('x'), None);
        assert_eq!(
            step(&PluginsPage::ALL, PluginsPage::Memory, -1),
            PluginsPage::Summary
        );
    }

    #[test]
    fn views_are_named_by_tab_and_page() {
        assert_eq!(
            view_title(Tab::Plugins, Some(PluginsPage::Errors)),
            "Plugins › Errors"
        );
        assert_eq!(view_title(Tab::Threads, None), "Threads & Clients");
    }

    #[test]
    fn labels_shrink_to_fit() {
        let wide = tab_labels(200, &Tab::ALL);
        assert_eq!(wide[3], "4 Threads & Clients");
        let narrow = tab_labels(50, &Tab::ALL);
        assert!(ribbons_width(&narrow) <= 50);
        assert_eq!(narrow[2], "3 Mem");
        let tiny = tab_labels(10, &Tab::ALL);
        assert_eq!(tiny[0], "1");
    }
}
