use std::fmt::{Display, Error, Formatter};
use std::time::Instant;

use crate::ui::painting::Paint;
use zellij_utils::{data::Styling, errors::prelude::*};

#[derive(Debug, Clone, Default)]
pub struct LoadingIndication {
    pub ended: bool,
    error: Option<String>,
    animation_offset: usize,
    plugin_name: String,
    terminal_emulator_colors: Option<Styling>,
    override_previous_error: bool,
    started_at: Option<Instant>,
}

impl LoadingIndication {
    pub fn new(plugin_name: String) -> Self {
        let started_at = Some(Instant::now());
        LoadingIndication {
            plugin_name,
            animation_offset: 0,
            started_at,
            ..Default::default()
        }
    }
    pub fn set_name(&mut self, plugin_name: String) {
        self.plugin_name = plugin_name;
    }
    pub fn with_colors(mut self, terminal_emulator_colors: Styling) -> Self {
        self.terminal_emulator_colors = Some(terminal_emulator_colors);
        self
    }
    pub fn merge(&mut self, other: LoadingIndication) {
        let current_animation_offset = self.animation_offset;
        let current_terminal_emulator_colors = self.terminal_emulator_colors.take();
        let mut current_error = self.error.take();
        let override_previous_error = other.override_previous_error;
        drop(std::mem::replace(self, other));
        self.animation_offset = current_animation_offset;
        self.terminal_emulator_colors = current_terminal_emulator_colors;
        if let Some(current_error) = current_error.take() {
            // we do this so that only the first error (usually the root cause) will be shown
            // when plugins support scrolling, we might want to do an append here
            if !override_previous_error {
                self.error = Some(current_error);
            }
        }
    }
    pub fn progress_animation_offset(&mut self) {
        if self.animation_offset == 3 {
            self.animation_offset = 0;
        } else {
            self.animation_offset += 1;
        }
    }
    pub fn indicate_loading_error(&mut self, error_text: String) {
        self.error = Some(error_text);
    }
    pub fn is_error(&self) -> bool {
        self.error.is_some()
    }
    pub fn override_previous_error(&mut self) {
        self.override_previous_error = true;
    }
}

impl Display for LoadingIndication {
    fn fmt(&self, f: &mut Formatter) -> Result<(), Error> {
        let cyan = match self.terminal_emulator_colors {
            Some(terminal_emulator_colors) => Paint::new()
                .fg(terminal_emulator_colors.exit_code_success.emphasis_0)
                .bold(),
            None => Paint::new(),
        };
        let red = match self.terminal_emulator_colors {
            Some(terminal_emulator_colors) => Paint::new()
                .fg(terminal_emulator_colors.exit_code_error.base)
                .bold(),
            None => Paint::new(),
        };
        let plugin_name = &self.plugin_name;
        let add_dots = |stringified: &mut String| {
            for _ in 0..self.animation_offset {
                stringified.push('.');
            }
            stringified.push(' ');
        };
        let mut stringified = String::new();

        if let Some(error_text) = &self.error {
            stringified.push_str(&format!(
                "\n\r{} {}",
                red.bold().paint("ERROR: "),
                error_text.replace('\n', "\n\r")
            ));
            // we add this additional line explicitly to make it easier to realize when something
            // is wrong in very small plugins (eg. the tab-bar and status-bar)
            stringified.push_str(&format!(
                "\n\r{}",
                red.bold()
                    .paint("ERROR IN PLUGIN - check logs for more info")
            ));
        } else {
            let loading_text = "Loading";
            stringified.push_str(&format!("{} {}", loading_text, cyan.paint(plugin_name)));
            add_dots(&mut stringified);
        }
        if self
            .started_at
            .map(|s| s.elapsed() > std::time::Duration::from_millis(400))
            .unwrap_or(true)
            || self.error.is_some()
        {
            write!(f, "{}", stringified)
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
impl LoadingIndication {
    pub fn show_immediately(&mut self) {
        self.started_at = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::styled_snapshot::{eight_bit_styling, render_plugin_output};
    use zellij_utils::data::Style;

    fn shown(indication: &LoadingIndication) -> String {
        render_plugin_output(&indication.to_string(), 4, 50, Style::default(), false)
    }

    fn indication(colors: Option<Styling>) -> LoadingIndication {
        let mut indication = LoadingIndication::new("my-plugin".to_owned());
        indication.show_immediately();
        match colors {
            Some(colors) => indication.with_colors(colors),
            None => indication,
        }
    }

    #[test]
    fn nothing_is_shown_while_a_plugin_has_just_started_loading() {
        let indication = LoadingIndication::new("my-plugin".to_owned());
        assert_eq!(indication.to_string(), "");
    }

    #[test]
    fn an_error_is_shown_even_while_a_plugin_has_just_started_loading() {
        let mut indication = LoadingIndication::new("my-plugin".to_owned());
        indication.indicate_loading_error("broken".to_owned());
        assert!(indication.to_string().contains("broken"));
    }

    #[test]
    fn loading_text_for_every_animation_step() {
        let mut output = String::new();
        for colors in [
            None,
            Some(Styling::default()),
            Some(eight_bit_styling(Styling::default())),
        ] {
            let mut indication = indication(colors);
            for step in 0..5 {
                output.push_str(&format!("== colors: {}, step {}\n", colors.is_some(), step));
                output.push_str(&shown(&indication));
                indication.progress_animation_offset();
            }
        }
        insta::assert_snapshot!(output);
    }

    #[test]
    fn error_text_with_and_without_colors() {
        let mut output = String::new();
        for colors in [
            None,
            Some(Styling::default()),
            Some(eight_bit_styling(Styling::default())),
        ] {
            let mut indication = indication(colors);
            indication.indicate_loading_error("first line\nsecond line".to_owned());
            output.push_str(&format!("== colors: {}\n", colors.is_some()));
            output.push_str(&shown(&indication));
        }
        insta::assert_snapshot!(output);
    }

    #[test]
    fn only_the_first_error_is_kept_unless_told_otherwise() {
        let mut indication = indication(Some(Styling::default()));
        indication.indicate_loading_error("root cause".to_owned());
        let mut later = LoadingIndication::new("my-plugin".to_owned());
        later.indicate_loading_error("later".to_owned());
        indication.merge(later);
        assert!(indication.to_string().contains("root cause"));
        let mut overriding = LoadingIndication::new("my-plugin".to_owned());
        overriding.indicate_loading_error("newer".to_owned());
        overriding.override_previous_error();
        indication.merge(overriding);
        assert!(indication.to_string().contains("newer"));
    }
}
