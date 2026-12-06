use super::fixtures::Scene;
use crate::output::take_captured;
use crate::State;
use std::collections::BTreeMap;
use zellij_server::styled_snapshot::{plugin_grid, render_plugin_output};
use zellij_tile::prelude::*;

pub const SLOT: SlotId = 1;
pub const CLIENT: ClientId = 1;

pub struct Bar {
    state: State,
    scene: Scene,
}

impl Bar {
    pub fn new(configuration: &[(&str, &str)], scene: Scene) -> Bar {
        let mut state = State::default();
        let configuration: BTreeMap<String, String> = configuration
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        state.slot_added(Slot {
            id: SLOT,
            kind: SlotKind::Pane,
            configuration,
        });
        state.client_connected(CLIENT);
        let mut bar = Bar { state, scene };
        bar.apply_scene();
        take_captured();
        bar
    }

    pub fn tab_bar(scene: Scene) -> Bar {
        Bar::new(&[("role", "tab-bar")], scene)
    }

    pub fn status_bar(scene: Scene) -> Bar {
        Bar::new(&[("role", "status-bar")], scene)
    }

    pub fn classic_status_bar(scene: Scene) -> Bar {
        Bar::new(&[("role", "status-bar"), ("classic", "true")], scene)
    }

    pub fn compact_bar(scene: Scene) -> Bar {
        Bar::new(&[("role", "compact-bar")], scene)
    }

    pub fn compact_bar_with_tooltip_key(scene: Scene) -> Bar {
        Bar::new(&[("role", "compact-bar"), ("tooltip", "Ctrl y")], scene)
    }

    pub fn compact_tooltip(scene: Scene) -> Bar {
        Bar::new(&[("role", "compact-bar"), ("is_tooltip", "true")], scene)
    }

    pub fn mode_hints(scene: Scene) -> Bar {
        Bar::new(&[("role", "mode-hints")], scene)
    }

    fn apply_scene(&mut self) {
        let mode_info = self.scene.mode_info();
        let tabs = self.scene.tabs.clone();
        self.send(Event::ModeUpdate(mode_info));
        self.send(Event::TabUpdate(tabs));
    }

    pub fn tip(&mut self, tip_name: &str) {
        self.state.status_bar.set_tip_name(tip_name);
    }

    pub fn send(&mut self, event: Event) -> RenderResponse {
        self.state.update(
            event,
            EventContext {
                slot_id: None,
                client_id: Some(CLIENT),
            },
        )
    }

    pub fn broadcast(&mut self, event: Event) -> RenderResponse {
        self.state.update(
            event,
            EventContext {
                slot_id: None,
                client_id: None,
            },
        )
    }

    pub fn mouse(&mut self, mouse: Mouse) -> RenderResponse {
        self.state.update(
            Event::Mouse(mouse),
            EventContext {
                slot_id: Some(SLOT),
                client_id: Some(CLIENT),
            },
        )
    }

    pub fn pipe(&mut self, name: &str, payload: Option<&str>) -> RenderResponse {
        self.state.pipe(
            PipeMessage {
                source: PipeSource::Plugin(0),
                name: name.to_owned(),
                payload: payload.map(|payload| payload.to_owned()),
                args: BTreeMap::new(),
                is_private: true,
            },
            EventContext {
                slot_id: None,
                client_id: Some(CLIENT),
            },
        )
    }

    pub fn add_slot(&mut self, slot_id: SlotId, configuration: &[(&str, &str)]) {
        let configuration: BTreeMap<String, String> = configuration
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        self.state.slot_added(Slot {
            id: slot_id,
            kind: SlotKind::Pane,
            configuration,
        });
        take_captured();
    }

    pub fn width_sweep(&mut self, rows: usize, widths: impl IntoIterator<Item = usize>) -> String {
        let mut report = Report::new();
        let mut previous: Option<String> = None;
        for cols in widths {
            let raw = self.raw(rows, cols);
            if previous.as_ref() == Some(&raw) {
                continue;
            }
            report.add(&format!("width {}", cols), self.screen(rows, cols));
            previous = Some(raw);
        }
        report.finish()
    }

    pub fn hover_sweep(&mut self, rows: usize, cols: usize) -> String {
        self.hover_sweep_rows(rows, cols, &[0])
    }

    pub fn hover_sweep_rows(&mut self, rows: usize, cols: usize, lines: &[isize]) -> String {
        let mut report = Report::new();
        let resting = self.raw(rows, cols);
        let mut seen: Vec<String> = vec![resting];
        for line in lines {
            for col in 0..cols {
                self.mouse(Mouse::Hover(*line, col));
                let raw = self.raw(rows, cols);
                if seen.contains(&raw) {
                    continue;
                }
                report.add(
                    &format!("hovering line {} column {}", line, col),
                    self.screen(rows, cols),
                );
                seen.push(raw);
            }
        }
        self.mouse(Mouse::Hover(0, cols + 1000));
        report.finish()
    }

    pub fn text_rows(&mut self, rows: usize, cols: usize) -> Vec<String> {
        let raw = self.raw(rows, cols);
        let grid = plugin_grid(
            &raw,
            rows,
            cols,
            self.scene.style(),
            self.scene.simplified_ui,
        );
        grid.as_character_lines()
            .iter()
            .map(|line| {
                let mut text = String::new();
                for cell in line {
                    cell.push_text_to(&mut text);
                }
                text
            })
            .collect()
    }

    pub fn column_of(&mut self, rows: usize, cols: usize, needle: &str) -> usize {
        for row in self.text_rows(rows, cols) {
            if let Some(byte_index) = row.find(needle) {
                return zellij_tile::graphemes::display_width(&row[..byte_index]);
            }
        }
        panic!("{:?} is not on screen", needle);
    }

    pub fn column_map(&self) -> String {
        match self.state.slots.get(&SLOT) {
            Some(crate::Role::TabBar) => self.state.tab_bar.column_map(SLOT, CLIENT),
            Some(crate::Role::StatusBar) => self.state.status_bar.column_map(SLOT, CLIENT),
            Some(crate::Role::CompactBar) => self.state.compact_bar.column_map(SLOT, CLIENT),
            _ => String::new(),
        }
    }

    pub fn screen_and_columns(&mut self, rows: usize, cols: usize) -> String {
        let screen = self.screen(rows, cols);
        format!("{}{}", screen, self.column_map())
    }

    pub fn raw(&mut self, rows: usize, cols: usize) -> String {
        take_captured();
        self.state.render(rows, cols, SLOT, CLIENT);
        take_captured()
    }

    pub fn screen(&mut self, rows: usize, cols: usize) -> String {
        let raw = self.raw(rows, cols);
        super::fixtures::name_theme_colors(&render_plugin_output(
            &raw,
            rows,
            cols,
            self.scene.style(),
            self.scene.simplified_ui,
        ))
    }
}

pub struct Report {
    output: String,
}

impl Report {
    pub fn new() -> Report {
        Report {
            output: String::new(),
        }
    }

    pub fn add(&mut self, title: &str, screen: String) {
        self.output.push_str(&format!("== {}\n{}\n", title, screen));
    }

    pub fn finish(self) -> String {
        self.output
    }
}
